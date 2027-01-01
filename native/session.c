/*
 * The FreeRDP side of a PlainRDP session helper process.
 *
 * One helper process runs one RDP session, so a crash in FreeRDP only ends
 * that session. This file drives libfreerdp: it connects, runs the event
 * loop, renders with FreeRDP's GDI into a BGRX framebuffer, and reports
 * frames, pointer shapes, prompts and clipboard text, pictures and files to the Rust side
 * through the callbacks in PrCallbacks. Input from the app arrives on the
 * Rust side, which calls pr_poll's callback on this thread to feed it in.
 */

#include <math.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <freerdp/freerdp.h>
#include <freerdp/client.h>
#include <freerdp/client/cmdline.h>
#include <freerdp/client/channels.h>
#include <freerdp/client/cliprdr.h>
#include <freerdp/client/client_cliprdr_file.h>
#include <freerdp/client/disp.h>
#include <freerdp/channels/channels.h>
#include <freerdp/channels/disp.h>
#include <freerdp/codec/color.h>
#include <freerdp/error.h>
#include <freerdp/event.h>
#include <freerdp/gdi/gdi.h>
#include <freerdp/graphics.h>
#include <freerdp/input.h>
#include <freerdp/utils/cliprdr_utils.h>

#include <winpr/clipboard.h>
#include <winpr/input.h>
#include <winpr/string.h>
#include <winpr/synch.h>
#include <winpr/sysinfo.h>
#include <winpr/user.h>

typedef struct
{
	void* user;
	/* The framebuffer changed inside (x, y, w, h). */
	void (*frame)(void* user, const uint8_t* data, uint32_t width, uint32_t height,
	              uint32_t stride, int32_t x, int32_t y, int32_t w, int32_t h);
	/* A pointer shape, as premultiplied BGRA. */
	void (*pointer_new)(void* user, uint64_t id, const uint8_t* bgra, uint32_t w, uint32_t h,
	                    uint32_t hot_x, uint32_t hot_y);
	void (*pointer_free)(void* user, uint64_t id);
	/* 0 hides the pointer, 1 is the system default, other ids come from pointer_new. */
	void (*pointer_set)(void* user, uint64_t id);
	/* Returns 1 to accept and remember, 2 to accept this once, 0 to refuse. */
	uint32_t (*verify_cert)(void* user, const char* host, uint16_t port, const char* common_name,
	                        const char* subject, const char* issuer, const char* fingerprint,
	                        int changed, const char* old_fingerprint, uint32_t flags);
	/* Fills the out buffers and returns 1, or returns 0 to cancel. */
	int (*authenticate)(void* user, int reason, const char* username, const char* domain,
	                    char* user_out, size_t user_len, char* pass_out, size_t pass_len,
	                    char* domain_out, size_t domain_len);
	/* Called on the session thread after pr_wake. */
	void (*poll)(void* user);
	/* Something was copied in the remote session: text as UTF-8 with LF line
	 * ends, and/or a picture as PNG. Either may be NULL. Called on the
	 * clipboard channel's thread. */
	void (*remote_clipboard)(void* user, const char* utf8, const uint8_t* png, size_t png_len);
	void (*connected)(void* user);
	/* Files were copied in the remote session: a text/uri-list of where they
	 * can be read here (FreeRDP's FUSE folder). Called on the clipboard
	 * channel's thread. */
	void (*remote_files)(void* user, const char* uri_list);
} PrCallbacks;

/* A display that the desktop is on, in pixels. The primary one is at 0, 0, so
 * others can be at negative places. scale is in percent. */
typedef struct
{
	int32_t x, y;
	uint32_t width, height, scale;
	int32_t primary;
} PrDisplay;

#define PR_MAX_DISPLAYS 16

typedef struct
{
	rdpClientContext common;
	PrCallbacks cb;
	HANDLE wake;
	BOOL stop;

	DispClientContext* disp;
	/* Set on the channel's thread, read on the session loop's. */
	atomic_bool disp_ready;
	atomic_bool disp_caps_new;
	UINT32 disp_max_monitors, disp_area_a, disp_area_b;
	/* The layout the app wants; only the session loop's thread uses these. */
	BOOL resize_pending;
	PrDisplay displays[PR_MAX_DISPLAYS];
	size_t display_count;
	UINT64 layout_sent_ms;

	CliprdrClientContext* clip;
	BOOL clip_ready;
	/* What the local clipboard holds. Set on the session loop's thread, read on
	 * the clipboard channel's, so both hold clip_lock. */
	CRITICAL_SECTION clip_lock;
	BOOL clip_lock_ready;
	char* local_text; /* UTF-8, CRLF line ends */
	char* local_files; /* text/uri-list */
	BYTE* local_png;
	size_t local_png_len;
	BYTE* local_dib; /* local_png as CF_DIB, made when first asked for */
	size_t local_dib_len;
	/* Files: FreeRDP serves local files to the server and shows the
	 * server's in a FUSE folder; WinPR's clipboard converts between file
	 * lists and URIs. Channel thread only, once made. */
	CliprdrFileContext* files;
	wClipboard* system;
	UINT32 format_files; /* FileGroupDescriptorW, as announced */
	UINT32 format_uri_list;
	/* A remote copy being fetched, one format at a time (channel thread only). */
	UINT32 fetch_ids[3];
	int fetch_kinds[3];
	size_t fetch_count, fetch_next;
	BOOL fetch_waiting; /* a request is out */
	BOOL fetch_stale;   /* ...and its answer belongs to an older copy */
	BOOL fetch_new;     /* some of it isn't just what we offered, echoed back */
	char* remote_text;
	BYTE* remote_png;
	size_t remote_png_len;
	char* remote_files;

	UINT64 next_pointer_id;
} PrContext;

typedef struct
{
	rdpPointer pointer;
	UINT64 id;
} PrPointer;

static PrContext* pr_ctx(rdpContext* context)
{
	return (PrContext*)context;
}

/* ------------------------------------------------------------------------ */
/* Painting */

static BOOL pr_begin_paint(rdpContext* context)
{
	rdpGdi* gdi = context->gdi;
	if (gdi && gdi->primary && gdi->primary->hdc && gdi->primary->hdc->hwnd)
		gdi->primary->hdc->hwnd->invalid->null = TRUE;
	return TRUE;
}

static void pr_send_frame(PrContext* pc, INT32 x, INT32 y, INT32 w, INT32 h)
{
	rdpGdi* gdi = pc->common.context.gdi;
	if (!gdi || !gdi->primary_buffer || !pc->cb.frame)
		return;
	pc->cb.frame(pc->cb.user, gdi->primary_buffer, (uint32_t)gdi->width, (uint32_t)gdi->height,
	             gdi->stride, x, y, w, h);
}

static BOOL pr_end_paint(rdpContext* context)
{
	rdpGdi* gdi = context->gdi;
	if (!gdi || !gdi->primary || !gdi->primary->hdc || !gdi->primary->hdc->hwnd)
		return TRUE;
	HGDI_WND hwnd = gdi->primary->hdc->hwnd;
	if (hwnd->invalid->null)
		return TRUE;
	pr_send_frame(pr_ctx(context), hwnd->invalid->x, hwnd->invalid->y, hwnd->invalid->w,
	              hwnd->invalid->h);
	hwnd->invalid->null = TRUE;
	hwnd->ninvalid = 0;
	return TRUE;
}

static BOOL pr_desktop_resize(rdpContext* context)
{
	rdpSettings* settings = context->settings;
	UINT32 w = freerdp_settings_get_uint32(settings, FreeRDP_DesktopWidth);
	UINT32 h = freerdp_settings_get_uint32(settings, FreeRDP_DesktopHeight);
	if (!gdi_resize(context->gdi, w, h))
		return FALSE;
	pr_send_frame(pr_ctx(context), 0, 0, (INT32)w, (INT32)h);
	return TRUE;
}

/* ------------------------------------------------------------------------ */
/* Pointer */

static BOOL pr_pointer_new(rdpContext* context, rdpPointer* pointer)
{
	PrContext* pc = pr_ctx(context);
	PrPointer* pp = (PrPointer*)pointer;
	pp->id = ++pc->next_pointer_id + 1; /* 0 and 1 are reserved */

	UINT32 w = pointer->width, h = pointer->height;
	if (w == 0 || h == 0 || !pc->cb.pointer_new)
		return TRUE;

	BYTE* bgra = calloc((size_t)w * h, 4);
	if (!bgra)
		return FALSE;
	if (!freerdp_image_copy_from_pointer_data(bgra, PIXEL_FORMAT_BGRA32, w * 4, 0, 0, w, h,
	                                          pointer->xorMaskData, pointer->lengthXorMask,
	                                          pointer->andMaskData, pointer->lengthAndMask,
	                                          pointer->xorBpp, &context->gdi->palette))
	{
		free(bgra);
		return FALSE;
	}
	/* GDK takes premultiplied alpha. */
	for (size_t i = 0; i < (size_t)w * h; i++)
	{
		BYTE* p = &bgra[i * 4];
		UINT32 a = p[3];
		p[0] = (BYTE)(p[0] * a / 255);
		p[1] = (BYTE)(p[1] * a / 255);
		p[2] = (BYTE)(p[2] * a / 255);
	}
	pc->cb.pointer_new(pc->cb.user, pp->id, bgra, w, h, pointer->xPos, pointer->yPos);
	free(bgra);
	return TRUE;
}

static void pr_pointer_free(rdpContext* context, rdpPointer* pointer)
{
	PrContext* pc = pr_ctx(context);
	if (pc->cb.pointer_free)
		pc->cb.pointer_free(pc->cb.user, ((PrPointer*)pointer)->id);
}

static BOOL pr_pointer_set(rdpContext* context, rdpPointer* pointer)
{
	PrContext* pc = pr_ctx(context);
	PrPointer* pp = (PrPointer*)pointer;
	UINT64 id = (pointer->width == 0 || pointer->height == 0) ? 0 : pp->id;
	if (pc->cb.pointer_set)
		pc->cb.pointer_set(pc->cb.user, id);
	return TRUE;
}

static BOOL pr_pointer_set_null(rdpContext* context)
{
	PrContext* pc = pr_ctx(context);
	if (pc->cb.pointer_set)
		pc->cb.pointer_set(pc->cb.user, 0);
	return TRUE;
}

static BOOL pr_pointer_set_default(rdpContext* context)
{
	PrContext* pc = pr_ctx(context);
	if (pc->cb.pointer_set)
		pc->cb.pointer_set(pc->cb.user, 1);
	return TRUE;
}

static BOOL pr_pointer_set_position(rdpContext* context, UINT32 x, UINT32 y)
{
	WINPR_UNUSED(context);
	WINPR_UNUSED(x);
	WINPR_UNUSED(y);
	return TRUE;
}

/* ------------------------------------------------------------------------ */
/* Display control (resizing the remote desktop to fit the tab) */

/* Servers drop a layout that comes too soon after the previous one (FreeRDP's
 * own clients wait 500 ms too). */
#define PR_LAYOUT_MIN_DELAY_MS 500

/* RDP knows only 100, 140 and 180. */
static UINT32 pr_device_scale(UINT32 scale)
{
	return scale > 100 ? 180 : 100;
}

/* Whether they can be sent: of sane sizes, and one primary at 0, 0. */
static BOOL pr_displays_ok(const PrDisplay* displays, size_t count)
{
	size_t primaries = 0;
	for (size_t i = 0; i < count && i < PR_MAX_DISPLAYS; i++)
	{
		const PrDisplay* d = &displays[i];
		if (d->width < 200 || d->height < 200 || d->width > 8192 || d->height > 8192 ||
		    abs(d->x) > 32767 || abs(d->y) > 32767 || (d->primary && (d->x != 0 || d->y != 0)))
			return FALSE;
		primaries += d->primary != 0;
	}
	return count <= PR_MAX_DISPLAYS && primaries == 1;
}

/* Sends the wanted layout if one is due. Runs only on the session loop's
 * thread. Returns how long to wait before calling again (INFINITE: nothing
 * is waiting). */
static DWORD pr_service_layout(PrContext* pc)
{
	if (atomic_exchange(&pc->disp_caps_new, false))
	{
		/* A new server instance: after a redirection (GNOME hands over from
		 * the login screen to the user's session) or a reconnect. It doesn't
		 * know the layout sent before, so send it again; and Windows ignores
		 * a layout sent right after the caps, so count them as a send. */
		fprintf(stderr, "plainrdp: display control ready (up to %u monitors, area %ux%u)\n",
		        pc->disp_max_monitors, pc->disp_area_a, pc->disp_area_b);
		pc->layout_sent_ms = GetTickCount64();
		if (pc->display_count)
			pc->resize_pending = TRUE;
	}
	if (!pc->disp || !atomic_load(&pc->disp_ready) || !pc->resize_pending)
		return INFINITE;

	const UINT64 now = GetTickCount64();
	const UINT64 due = pc->layout_sent_ms + PR_LAYOUT_MIN_DELAY_MS;
	if (now < due)
		return (DWORD)(due - now);

	PrDisplay displays[PR_MAX_DISPLAYS];
	size_t count = pc->display_count;
	memcpy(displays, pc->displays, sizeof(displays));
	pc->resize_pending = FALSE;
	const UINT32 max_monitors = pc->disp_max_monitors ? pc->disp_max_monitors : 1;
	if (count > max_monitors)
	{
		fprintf(stderr, "plainrdp: the computer can't use %zu displays\n", count);
		for (size_t i = 0; i < count; i++)
			if (displays[i].primary)
				displays[0] = displays[i];
		count = 1;
	}
	/* Keep within the area the server says it supports, or it ignores us. Several
	 * displays would no longer fit together. */
	const UINT64 max_area = (UINT64)pc->disp_area_a * pc->disp_area_b * max_monitors;
	const UINT64 area = (UINT64)displays[0].width * displays[0].height;
	if (count == 1 && max_area && area > max_area)
	{
		const double f = sqrt((double)max_area / (double)area);
		displays[0].width = (UINT32)(displays[0].width * f);
		displays[0].height = (UINT32)(displays[0].height * f);
	}

	DISPLAY_CONTROL_MONITOR_LAYOUT layout[PR_MAX_DISPLAYS] = { 0 };
	for (size_t i = 0; i < count; i++)
	{
		const PrDisplay* d = &displays[i];
		layout[i].Flags = d->primary ? DISPLAY_CONTROL_MONITOR_PRIMARY : 0;
		layout[i].Left = d->x;
		layout[i].Top = d->y;
		layout[i].Width = d->width & ~1u; /* must be even */
		layout[i].Height = d->height;
		layout[i].Orientation = ORIENTATION_LANDSCAPE;
		layout[i].DesktopScaleFactor = d->scale;
		layout[i].DeviceScaleFactor = pr_device_scale(d->scale);
	}
	pc->layout_sent_ms = now;
	const UINT rc = pc->disp->SendMonitorLayout(pc->disp, (UINT32)count, layout);
	for (size_t i = 0; i < count; i++)
		fprintf(stderr, "plainrdp: monitor layout %ux%u%+d%+d at %u%%: %s\n", layout[i].Width, layout[i].Height,
		    layout[i].Left, layout[i].Top, layout[i].DesktopScaleFactor,
		    rc == CHANNEL_RC_OK ? "sent" : "failed");
	return INFINITE;
}

/* Runs on the channel's thread: record the caps and let the loop act. */
static UINT pr_disp_caps(DispClientContext* disp, UINT32 max_monitors, UINT32 a, UINT32 b)
{
	PrContext* pc = (PrContext*)disp->custom;
	pc->disp_max_monitors = max_monitors;
	pc->disp_area_a = a;
	pc->disp_area_b = b;
	atomic_store(&pc->disp_ready, true);
	atomic_store(&pc->disp_caps_new, true);
	(void)SetEvent(pc->wake);
	return CHANNEL_RC_OK;
}

/* ------------------------------------------------------------------------ */
/* Clipboard: text, and pictures as CF_DIB or a registered "PNG" format */

/* Image conversions, in src/rdp/helper.rs. Results come from malloc, or are
 * NULL when the picture can't be converted. */
extern uint8_t* pr_dib_to_png(const uint8_t* dib, size_t len, size_t* out_len);
extern uint8_t* pr_png_to_dib(const uint8_t* png, size_t len, size_t* out_len);

/* The id this client gives its "PNG" format; registered ids are 0xC000 up. */
#define PR_FORMAT_PNG 0xC0D0
/* Pictures bigger than this aren't copied either way. */
#define PR_CLIP_MAX_IMAGE (32u * 1024u * 1024u)

enum
{
	PR_FETCH_TEXT,
	PR_FETCH_PNG,
	PR_FETCH_DIB,
	PR_FETCH_FILES
};

/* The channel's custom pointer is FreeRDP's file context once that's set
 * up, so the clipboard callbacks find the session here: one helper
 * process runs one session. */
static PrContext* pr_clip_session;

static PrContext* pr_clip_pc(CliprdrClientContext* clip)
{
	WINPR_UNUSED(clip);
	return pr_clip_session;
}

static UINT pr_clip_send_format_list(PrContext* pc)
{
	if (!pc->clip || !pc->clip_ready)
		return CHANNEL_RC_OK;
	CLIPRDR_FORMAT formats[4] = { 0 };
	UINT32 n = 0;
	EnterCriticalSection(&pc->clip_lock);
	if (pc->local_files && pc->files && pc->format_files)
		formats[n++] =
		    (CLIPRDR_FORMAT){ .formatId = pc->format_files, .formatName = "FileGroupDescriptorW" };
	if (pc->local_text)
		formats[n++] = (CLIPRDR_FORMAT){ .formatId = CF_UNICODETEXT, .formatName = NULL };
	if (pc->local_png)
	{
		formats[n++] = (CLIPRDR_FORMAT){ .formatId = CF_DIB, .formatName = NULL };
		formats[n++] = (CLIPRDR_FORMAT){ .formatId = PR_FORMAT_PNG, .formatName = "PNG" };
	}
	LeaveCriticalSection(&pc->clip_lock);
	CLIPRDR_FORMAT_LIST list = { 0 };
	list.common.msgType = CB_FORMAT_LIST;
	list.numFormats = n;
	list.formats = formats;
	if (pc->files)
	{
		UINT rc = cliprdr_file_context_notify_new_client_format_list(pc->files);
		if (rc != CHANNEL_RC_OK)
			return rc;
	}
	return pc->clip->ClientFormatList(pc->clip, &list);
}

/* The local picture as CF_DIB, made once per copy. Hold clip_lock. */
static BOOL pr_clip_local_dib(PrContext* pc)
{
	if (!pc->local_dib && pc->local_png)
		pc->local_dib = pr_png_to_dib(pc->local_png, pc->local_png_len, &pc->local_dib_len);
	return pc->local_dib != NULL;
}

/* Whether two texts match, ignoring the CR of CRLF line ends. */
static BOOL pr_same_text(const char* a, const char* b)
{
	for (;;)
	{
		if (a[0] == '\r' && a[1] == '\n')
			a++;
		if (b[0] == '\r' && b[1] == '\n')
			b++;
		if (*a != *b)
			return FALSE;
		if (!*a)
			return TRUE;
		a++;
		b++;
	}
}

/* Asks for the next format of the remote copy, or hands the copy on when
 * there's nothing left to ask for. Some servers (xrdp) announce what this
 * client just offered as a copy of their own; that echo isn't passed on, so
 * it can't replace the local picture with a flattened bitmap of itself. */
static UINT pr_clip_fetch_next(PrContext* pc, CliprdrClientContext* clip)
{
	if (pc->fetch_next < pc->fetch_count)
	{
		CLIPRDR_FORMAT_DATA_REQUEST request = { 0 };
		request.common.msgType = CB_FORMAT_DATA_REQUEST;
		request.requestedFormatId = pc->fetch_ids[pc->fetch_next];
		pc->fetch_waiting = TRUE;
		return clip->ClientFormatDataRequest(clip, &request);
	}
	if (pc->remote_files && pc->cb.remote_files)
		pc->cb.remote_files(pc->cb.user, pc->remote_files);
	else if (pc->fetch_new && (pc->remote_text || pc->remote_png) && pc->cb.remote_clipboard)
		pc->cb.remote_clipboard(pc->cb.user, pc->remote_text, pc->remote_png, pc->remote_png_len);
	free(pc->remote_files);
	pc->remote_files = NULL;
	free(pc->remote_text);
	pc->remote_text = NULL;
	free(pc->remote_png);
	pc->remote_png = NULL;
	pc->remote_png_len = 0;
	pc->fetch_count = pc->fetch_next = 0;
	return CHANNEL_RC_OK;
}

static UINT pr_clip_monitor_ready(CliprdrClientContext* clip, const CLIPRDR_MONITOR_READY* ready)
{
	WINPR_UNUSED(ready);
	PrContext* pc = pr_clip_pc(clip);
	CLIPRDR_GENERAL_CAPABILITY_SET general = { 0 };
	general.capabilitySetType = CB_CAPSTYPE_GENERAL;
	general.capabilitySetLength = CB_CAPSTYPE_GENERAL_LEN;
	general.version = CB_CAPS_VERSION_2;
	general.generalFlags =
	    CB_USE_LONG_FORMAT_NAMES | (pc->files ? cliprdr_file_context_current_flags(pc->files) : 0);
	CLIPRDR_CAPABILITIES caps = { 0 };
	caps.cCapabilitiesSets = 1;
	caps.capabilitySets = (CLIPRDR_CAPABILITY_SET*)&general;
	UINT rc = clip->ClientCapabilities(clip, &caps);
	if (rc != CHANNEL_RC_OK)
		return rc;
	pc->clip_ready = TRUE;
	return pr_clip_send_format_list(pc);
}

/* The server's flags say whether it streams files (needed before ours are
 * sent in reply to Monitor Ready). */
static UINT pr_clip_server_caps(CliprdrClientContext* clip, const CLIPRDR_CAPABILITIES* caps)
{
	PrContext* pc = pr_clip_pc(clip);
	if (!pc->files)
		return CHANNEL_RC_OK;
	UINT32 flags = 0;
	const BYTE* p = (const BYTE*)caps->capabilitySets;
	for (UINT32 i = 0; p && i < caps->cCapabilitiesSets; i++)
	{
		const CLIPRDR_CAPABILITY_SET* set = (const CLIPRDR_CAPABILITY_SET*)p;
		if (set->capabilitySetType == CB_CAPSTYPE_GENERAL)
			flags = ((const CLIPRDR_GENERAL_CAPABILITY_SET*)set)->generalFlags;
		if (set->capabilitySetLength == 0)
			break;
		p += set->capabilitySetLength;
	}
	(void)cliprdr_file_context_remote_set_flags(pc->files, flags);
	return CHANNEL_RC_OK;
}

static UINT pr_clip_server_format_list(CliprdrClientContext* clip, const CLIPRDR_FORMAT_LIST* list)
{
	CLIPRDR_FORMAT_LIST_RESPONSE response = { 0 };
	response.common.msgType = CB_FORMAT_LIST_RESPONSE;
	response.common.msgFlags = CB_RESPONSE_OK;
	UINT rc = clip->ClientFormatListResponse(clip, &response);
	if (rc != CHANNEL_RC_OK)
		return rc;

	/* Files, if any, are the copy. Otherwise fetch the text, then the best
	 * picture: PNG, else a Windows bitmap. */
	PrContext* pc = pr_clip_pc(clip);
	if (pc->files)
	{
		rc = cliprdr_file_context_notify_new_server_format_list(pc->files);
		if (rc != CHANNEL_RC_OK)
			return rc;
		(void)cliprdr_file_context_clear(pc->files);
	}
	BOOL text = FALSE;
	UINT32 png = 0, dib = 0, dibv5 = 0, files = 0;
	for (UINT32 i = 0; i < list->numFormats; i++)
	{
		const CLIPRDR_FORMAT* f = &list->formats[i];
		if (f->formatId == CF_UNICODETEXT)
			text = TRUE;
		else if (f->formatId == CF_DIB)
			dib = CF_DIB;
		else if (f->formatId == CF_DIBV5)
			dibv5 = CF_DIBV5;
		else if (f->formatName && strcmp(f->formatName, "PNG") == 0)
			png = f->formatId;
		else if (f->formatName && strcmp(f->formatName, "FileGroupDescriptorW") == 0)
			files = f->formatId;
	}
	if (!pc->files || !cliprdr_file_context_has_local_support(pc->files))
		files = 0;
	pc->fetch_new = FALSE;
	free(pc->remote_text);
	pc->remote_text = NULL;
	free(pc->remote_png);
	pc->remote_png = NULL;
	pc->remote_png_len = 0;
	free(pc->remote_files);
	pc->remote_files = NULL;
	pc->fetch_count = pc->fetch_next = 0;
	if (files)
	{
		pc->fetch_ids[pc->fetch_count] = files;
		pc->fetch_kinds[pc->fetch_count++] = PR_FETCH_FILES;
	}
	else if (text)
	{
		pc->fetch_ids[pc->fetch_count] = CF_UNICODETEXT;
		pc->fetch_kinds[pc->fetch_count++] = PR_FETCH_TEXT;
	}
	if (!files && (png || dib || dibv5))
	{
		pc->fetch_ids[pc->fetch_count] = png ? png : dib ? dib : dibv5;
		pc->fetch_kinds[pc->fetch_count++] = png ? PR_FETCH_PNG : PR_FETCH_DIB;
	}
	if (pc->fetch_count == 0)
		return CHANNEL_RC_OK;
	/* Answers don't say which format they carry: if one is still due, skip
	 * it when it comes and start this copy then. */
	if (pc->fetch_waiting)
	{
		pc->fetch_stale = TRUE;
		return CHANNEL_RC_OK;
	}
	return pr_clip_fetch_next(pc, clip);
}

static UINT pr_clip_server_format_list_response(CliprdrClientContext* clip,
                                                const CLIPRDR_FORMAT_LIST_RESPONSE* response)
{
	WINPR_UNUSED(clip);
	WINPR_UNUSED(response);
	return CHANNEL_RC_OK;
}

/* The local files as the server's packed file list (FILEDESCRIPTORW
 * entries), with FreeRDP's file context told which files they are, so it
 * can serve their contents. Hold clip_lock. NULL if they can't be listed. */
static BYTE* pr_clip_local_file_list(PrContext* pc, size_t* size)
{
	*size = 0;
	if (!pc->files || !pc->system || !pc->local_files)
		return NULL;
	const size_t len = strlen(pc->local_files);
	if (len > UINT32_MAX || !cliprdr_file_context_update_client_data(pc->files, pc->local_files, len))
		return NULL;
	BYTE* out = NULL;
	UINT32 descriptors_len = 0;
	FILEDESCRIPTORW* descriptors = NULL;
	if (ClipboardSetData(pc->system, pc->format_uri_list, pc->local_files, (UINT32)len))
		descriptors = (FILEDESCRIPTORW*)ClipboardGetData(
		    pc->system, ClipboardGetFormatId(pc->system, "FileGroupDescriptorW"), &descriptors_len);
	ClipboardEmpty(pc->system);
	if (!descriptors)
		return NULL;
	UINT32 out_len = 0;
	const UINT32 flags = cliprdr_file_context_remote_get_flags(pc->files);
	if (cliprdr_serialize_file_list_ex(flags, descriptors, descriptors_len / sizeof(FILEDESCRIPTORW),
	                                   &out, &out_len) != CHANNEL_RC_OK)
	{
		free(out);
		out = NULL;
	}
	else
		*size = out_len;
	free(descriptors);
	return out;
}

static UINT pr_clip_server_data_request(CliprdrClientContext* clip,
                                        const CLIPRDR_FORMAT_DATA_REQUEST* request)
{
	PrContext* pc = pr_clip_pc(clip);
	CLIPRDR_FORMAT_DATA_RESPONSE response = { 0 };
	response.common.msgType = CB_FORMAT_DATA_RESPONSE;
	void* data = NULL;
	size_t size = 0;

	EnterCriticalSection(&pc->clip_lock);
	if (pc->format_files && request->requestedFormatId == pc->format_files)
		data = pr_clip_local_file_list(pc, &size);
	else if (request->requestedFormatId == CF_UNICODETEXT && pc->local_text)
	{
		size_t len = 0;
		data = ConvertUtf8ToWCharAlloc(pc->local_text, &len);
		size = (len + 1) * sizeof(WCHAR);
	}
	else if (request->requestedFormatId == CF_DIB && pr_clip_local_dib(pc))
	{
		data = malloc(pc->local_dib_len);
		if (data)
		{
			memcpy(data, pc->local_dib, pc->local_dib_len);
			size = pc->local_dib_len;
		}
	}
	else if (request->requestedFormatId == PR_FORMAT_PNG && pc->local_png)
	{
		data = malloc(pc->local_png_len);
		if (data)
		{
			memcpy(data, pc->local_png, pc->local_png_len);
			size = pc->local_png_len;
		}
	}
	LeaveCriticalSection(&pc->clip_lock);

	if (data && size <= UINT32_MAX)
	{
		response.common.msgFlags = CB_RESPONSE_OK;
		response.common.dataLen = (UINT32)size;
		response.requestedFormatData = (const BYTE*)data;
	}
	else
	{
		response.common.msgFlags = CB_RESPONSE_FAIL;
	}
	UINT rc = clip->ClientFormatDataResponse(clip, &response);
	free(data);
	return rc;
}

static UINT pr_clip_server_data_response(CliprdrClientContext* clip,
                                         const CLIPRDR_FORMAT_DATA_RESPONSE* response)
{
	PrContext* pc = pr_clip_pc(clip);
	if (!pc->fetch_waiting)
		return CHANNEL_RC_OK;
	pc->fetch_waiting = FALSE;
	if (pc->fetch_stale)
	{
		pc->fetch_stale = FALSE;
		return pr_clip_fetch_next(pc, clip);
	}
	if (pc->fetch_next >= pc->fetch_count)
		return CHANNEL_RC_OK;
	const int kind = pc->fetch_kinds[pc->fetch_next++];
	const BYTE* data = response->requestedFormatData;
	const size_t size = response->common.dataLen;
	if ((response->common.msgFlags & CB_RESPONSE_FAIL) || !data || size == 0)
		return pr_clip_fetch_next(pc, clip);

	if (kind == PR_FETCH_FILES)
	{
		/* FreeRDP lists the files in its FUSE folder; WinPR gives their URIs. */
		if (size <= UINT32_MAX &&
		    cliprdr_file_context_update_server_data(pc->files, pc->system, data, size) &&
		    ClipboardSetData(pc->system, pc->format_files, data, (UINT32)size))
		{
			UINT32 len = 0;
			char* uris = (char*)ClipboardGetData(pc->system, pc->format_uri_list, &len);
			if (uris)
			{
				pc->remote_files = calloc(1, (size_t)len + 1);
				if (pc->remote_files)
					memcpy(pc->remote_files, uris, len);
				free(uris);
			}
		}
		ClipboardEmpty(pc->system);
	}
	else if (kind == PR_FETCH_TEXT)
	{
		size_t wlen = size / sizeof(WCHAR);
		const WCHAR* wide = (const WCHAR*)data;
		while (wlen > 0 && wide[wlen - 1] == 0)
			wlen--;
		size_t len = 0;
		char* text = ConvertWCharNToUtf8Alloc(wide, wlen, &len);
		if (text)
		{
			/* CRLF to LF */
			char* out = text;
			for (char* in = text; *in; in++)
			{
				if (in[0] == '\r' && in[1] == '\n')
					continue;
				*out++ = *in;
			}
			*out = '\0';
			pc->remote_text = text;
			EnterCriticalSection(&pc->clip_lock);
			if (!pc->local_text || !pr_same_text(text, pc->local_text))
				pc->fetch_new = TRUE;
			LeaveCriticalSection(&pc->clip_lock);
		}
	}
	else if (size <= PR_CLIP_MAX_IMAGE)
	{
		/* Our own picture coming back: keep the original PNG. */
		EnterCriticalSection(&pc->clip_lock);
		BOOL echo = pc->local_png &&
		            ((kind == PR_FETCH_PNG && size == pc->local_png_len &&
		              memcmp(data, pc->local_png, size) == 0) ||
		             (kind == PR_FETCH_DIB && pr_clip_local_dib(pc) && size >= pc->local_dib_len &&
		              memcmp(data, pc->local_dib, pc->local_dib_len) == 0));
		if (echo)
		{
			pc->remote_png = malloc(pc->local_png_len);
			if (pc->remote_png)
			{
				memcpy(pc->remote_png, pc->local_png, pc->local_png_len);
				pc->remote_png_len = pc->local_png_len;
			}
		}
		LeaveCriticalSection(&pc->clip_lock);

		if (!echo)
		{
			pc->fetch_new = TRUE;
			if (kind == PR_FETCH_PNG)
			{
				pc->remote_png = malloc(size);
				if (pc->remote_png)
				{
					memcpy(pc->remote_png, data, size);
					pc->remote_png_len = size;
				}
			}
			else
				pc->remote_png = pr_dib_to_png(data, size, &pc->remote_png_len);
		}
		if (!pc->remote_png)
			pc->remote_png_len = 0;
	}
	return pr_clip_fetch_next(pc, clip);
}

static void pr_clip_init(PrContext* pc, CliprdrClientContext* clip)
{
	pr_clip_session = pc;
	pc->clip = clip;
	clip->custom = pc;
	clip->MonitorReady = pr_clip_monitor_ready;
	clip->ServerCapabilities = pr_clip_server_caps;
	clip->ServerFormatList = pr_clip_server_format_list;
	clip->ServerFormatListResponse = pr_clip_server_format_list_response;
	clip->ServerFormatDataRequest = pr_clip_server_data_request;
	clip->ServerFormatDataResponse = pr_clip_server_data_response;

	/* Files: made once, when the channel first opens. Without them, the
	 * clipboard still carries text and pictures. */
	if (!pc->system)
	{
		pc->system = ClipboardCreate();
		if (pc->system)
		{
			pc->format_files = ClipboardRegisterFormat(pc->system, "FileGroupDescriptorW");
			pc->format_uri_list = ClipboardRegisterFormat(pc->system, "text/uri-list");
		}
	}
	if (!pc->files && pc->system)
	{
		pc->files = cliprdr_file_context_new(pc);
		if (pc->files)
			(void)cliprdr_file_context_set_locally_available(pc->files, TRUE);
	}
	if (pc->files && !cliprdr_file_context_init(pc->files, clip))
	{
		/* Text and pictures only. */
		cliprdr_file_context_free(pc->files);
		pc->files = NULL;
		clip->custom = pc;
	}
}

/* ------------------------------------------------------------------------ */
/* Channels */

static void pr_on_channel_connected(void* context, const ChannelConnectedEventArgs* e)
{
	PrContext* pc = (PrContext*)context;
	if (strcmp(e->name, CLIPRDR_SVC_CHANNEL_NAME) == 0)
		pr_clip_init(pc, (CliprdrClientContext*)e->pInterface);
	else if (strcmp(e->name, DISP_DVC_CHANNEL_NAME) == 0)
	{
		pc->disp = (DispClientContext*)e->pInterface;
		pc->disp->custom = pc;
		pc->disp->DisplayControlCaps = pr_disp_caps;
	}
	else
		freerdp_client_OnChannelConnectedEventHandler(context, e);
}

static void pr_on_channel_disconnected(void* context, const ChannelDisconnectedEventArgs* e)
{
	PrContext* pc = (PrContext*)context;
	if (strcmp(e->name, CLIPRDR_SVC_CHANNEL_NAME) == 0)
	{
		if (pc->files)
			(void)cliprdr_file_context_uninit(pc->files, (CliprdrClientContext*)e->pInterface);
		pc->clip = NULL;
		pc->clip_ready = FALSE;
		pc->fetch_waiting = pc->fetch_stale = FALSE;
		pc->fetch_count = pc->fetch_next = 0;
	}
	else if (strcmp(e->name, DISP_DVC_CHANNEL_NAME) == 0)
	{
		pc->disp = NULL;
		atomic_store(&pc->disp_ready, false);
	}
	else
		freerdp_client_OnChannelDisconnectedEventHandler(context, e);
}

/* ------------------------------------------------------------------------ */
/* Connection callbacks */

static BOOL pr_pre_connect(freerdp* instance)
{
	rdpContext* context = instance->context;
	rdpSettings* settings = context->settings;
	if (!freerdp_settings_set_uint32(settings, FreeRDP_OsMajorType, OSMAJORTYPE_UNIX))
		return FALSE;
	if (!freerdp_settings_set_uint32(settings, FreeRDP_OsMinorType, OSMINORTYPE_NATIVE_WAYLAND))
		return FALSE;
	if (PubSub_SubscribeChannelConnected(context->pubSub, pr_on_channel_connected) < 0)
		return FALSE;
	if (PubSub_SubscribeChannelDisconnected(context->pubSub, pr_on_channel_disconnected) < 0)
		return FALSE;
	return TRUE;
}

static BOOL pr_post_connect(freerdp* instance)
{
	rdpContext* context = instance->context;
	if (!gdi_init(instance, PIXEL_FORMAT_BGRX32))
		return FALSE;

	rdpPointer pointer = { 0 };
	pointer.size = sizeof(PrPointer);
	pointer.New = pr_pointer_new;
	pointer.Free = pr_pointer_free;
	pointer.Set = pr_pointer_set;
	pointer.SetNull = pr_pointer_set_null;
	pointer.SetDefault = pr_pointer_set_default;
	pointer.SetPosition = pr_pointer_set_position;
	graphics_register_pointer(context->graphics, &pointer);

	context->update->BeginPaint = pr_begin_paint;
	context->update->EndPaint = pr_end_paint;
	context->update->DesktopResize = pr_desktop_resize;

	PrContext* pc = pr_ctx(context);
	if (pc->cb.connected)
		pc->cb.connected(pc->cb.user);
	pr_send_frame(pc, 0, 0, context->gdi->width, context->gdi->height);
	return TRUE;
}

static void pr_post_disconnect(freerdp* instance)
{
	if (!instance || !instance->context)
		return;
	PubSub_UnsubscribeChannelConnected(instance->context->pubSub, pr_on_channel_connected);
	PubSub_UnsubscribeChannelDisconnected(instance->context->pubSub, pr_on_channel_disconnected);
	gdi_free(instance);
}

static DWORD pr_verify_certificate(freerdp* instance, const char* host, UINT16 port,
                                   const char* common_name, const char* subject,
                                   const char* issuer, const char* fingerprint, DWORD flags)
{
	PrContext* pc = pr_ctx(instance->context);
	if (!pc->cb.verify_cert)
		return 0;
	return pc->cb.verify_cert(pc->cb.user, host, port, common_name, subject, issuer, fingerprint,
	                          0, "", flags);
}

static DWORD pr_verify_changed_certificate(freerdp* instance, const char* host, UINT16 port,
                                           const char* common_name, const char* subject,
                                           const char* issuer, const char* new_fingerprint,
                                           const char* old_subject, const char* old_issuer,
                                           const char* old_fingerprint, DWORD flags)
{
	WINPR_UNUSED(old_subject);
	WINPR_UNUSED(old_issuer);
	PrContext* pc = pr_ctx(instance->context);
	if (!pc->cb.verify_cert)
		return 0;
	return pc->cb.verify_cert(pc->cb.user, host, port, common_name, subject, issuer,
	                          new_fingerprint, 1, old_fingerprint ? old_fingerprint : "", flags);
}

static BOOL pr_authenticate(freerdp* instance, char** username, char** password, char** domain,
                            rdp_auth_reason reason)
{
	PrContext* pc = pr_ctx(instance->context);
	if (reason != AUTH_SMARTCARD_PIN && reason != AUTH_FIDO_PIN && *username && **username &&
	    *password && **password)
		return TRUE;
	if (!pc->cb.authenticate)
		return FALSE;

	char user_buf[512] = { 0 }, pass_buf[512] = { 0 }, dom_buf[512] = { 0 };
	if (!pc->cb.authenticate(pc->cb.user, (int)reason, *username ? *username : "",
	                         *domain ? *domain : "", user_buf, sizeof(user_buf), pass_buf,
	                         sizeof(pass_buf), dom_buf, sizeof(dom_buf)))
		return FALSE;

	free(*username);
	free(*password);
	free(*domain);
	*username = _strdup(user_buf);
	*password = _strdup(pass_buf);
	*domain = _strdup(dom_buf);
	memset(pass_buf, 0, sizeof(pass_buf));
	return *username && *password && *domain;
}

static BOOL pr_client_new(freerdp* instance, rdpContext* context)
{
	WINPR_UNUSED(context);
	instance->PreConnect = pr_pre_connect;
	instance->PostConnect = pr_post_connect;
	instance->PostDisconnect = pr_post_disconnect;
	instance->VerifyCertificateEx = pr_verify_certificate;
	instance->VerifyChangedCertificateEx = pr_verify_changed_certificate;
	instance->AuthenticateEx = pr_authenticate;
	instance->LoadChannels = freerdp_client_load_channels;
	return TRUE;
}

static void pr_client_free(freerdp* instance, rdpContext* context)
{
	WINPR_UNUSED(instance);
	PrContext* pc = pr_ctx(context);
	free(pc->local_text);
	pc->local_text = NULL;
	free(pc->local_png);
	pc->local_png = NULL;
	free(pc->local_dib);
	pc->local_dib = NULL;
	free(pc->remote_text);
	pc->remote_text = NULL;
	free(pc->remote_png);
	pc->remote_png = NULL;
	free(pc->remote_files);
	pc->remote_files = NULL;
	free(pc->local_files);
	pc->local_files = NULL;
	if (pc->files)
		cliprdr_file_context_free(pc->files);
	pc->files = NULL;
	if (pc->system)
		ClipboardDestroy(pc->system);
	pc->system = NULL;
	if (pr_clip_session == pc)
		pr_clip_session = NULL;
	if (pc->clip_lock_ready)
		DeleteCriticalSection(&pc->clip_lock);
	pc->clip_lock_ready = FALSE;
	if (pc->wake)
		(void)CloseHandle(pc->wake);
	pc->wake = NULL;
}

/* ------------------------------------------------------------------------ */
/* API used by the Rust side */

/* Parses FreeRDP command-line style arguments (argv[0] is ignored).
 * Returns NULL if they're invalid. */
PrContext* pr_new(int argc, char** argv, const PrCallbacks* cb)
{
	RDP_CLIENT_ENTRY_POINTS ep = { 0 };
	ep.Version = RDP_CLIENT_INTERFACE_VERSION;
	ep.Size = sizeof(RDP_CLIENT_ENTRY_POINTS_V1);
	ep.ContextSize = sizeof(PrContext);
	ep.ClientNew = pr_client_new;
	ep.ClientFree = pr_client_free;

	rdpContext* context = freerdp_client_context_new(&ep);
	if (!context)
		return NULL;
	PrContext* pc = pr_ctx(context);
	pc->cb = *cb;
	pc->wake = CreateEvent(NULL, TRUE, FALSE, NULL);
	InitializeCriticalSection(&pc->clip_lock);
	pc->clip_lock_ready = TRUE;

	int status = freerdp_client_settings_parse_command_line(context->settings, argc, argv, FALSE);
	if (status != 0 || !pc->wake)
	{
		freerdp_client_context_free(context);
		return NULL;
	}
	return pc;
}

void pr_free(PrContext* pc)
{
	if (pc)
		freerdp_client_context_free(&pc->common.context);
}

/* Wakes the session thread so it calls cb.poll. Safe from any thread. */
void pr_wake(PrContext* pc)
{
	(void)SetEvent(pc->wake);
}

/* Asks the event loop to end. Session thread only (from cb.poll). */
void pr_stop(PrContext* pc)
{
	pc->stop = TRUE;
	(void)freerdp_abort_connect_context(&pc->common.context);
}

/* Starts with a desktop on several displays, for servers that can't change it
 * later. Before pr_run. */
int pr_start_on(PrContext* pc, const PrDisplay* displays, size_t count)
{
	rdpSettings* settings = pc->common.context.settings;
	rdpMonitor monitors[PR_MAX_DISPLAYS] = { 0 };
	if (!pr_displays_ok(displays, count))
		return 0;
	INT32 left = 0, top = 0, right = 0, bottom = 0;
	for (size_t i = 0; i < count; i++)
	{
		const PrDisplay* d = &displays[i];
		monitors[i].x = d->x;
		monitors[i].y = d->y;
		monitors[i].width = (INT32)d->width;
		monitors[i].height = (INT32)d->height;
		monitors[i].is_primary = d->primary != 0;
		monitors[i].attributes.orientation = ORIENTATION_LANDSCAPE;
		monitors[i].attributes.desktopScaleFactor = d->scale;
		monitors[i].attributes.deviceScaleFactor = pr_device_scale(d->scale);
		left = MIN(left, d->x);
		top = MIN(top, d->y);
		right = MAX(right, d->x + (INT32)d->width);
		bottom = MAX(bottom, d->y + (INT32)d->height);
	}
	return freerdp_settings_set_bool(settings, FreeRDP_UseMultimon, TRUE) &&
	       freerdp_settings_set_bool(settings, FreeRDP_HasMonitorAttributes, TRUE) &&
	       freerdp_settings_set_uint32(settings, FreeRDP_DesktopWidth, (UINT32)(right - left)) &&
	       freerdp_settings_set_uint32(settings, FreeRDP_DesktopHeight, (UINT32)(bottom - top)) &&
	       freerdp_settings_set_monitor_def_array_sorted(settings, monitors, count);
}

/* Connects and runs until the session ends. Returns FreeRDP's last error
 * code (0 for a normal end); see pr_error_info for the server's reason. */
uint32_t pr_run(PrContext* pc)
{
	rdpContext* context = &pc->common.context;
	freerdp* instance = context->instance;
	uint32_t result = 0;

	if (!freerdp_connect(instance))
	{
		result = freerdp_get_last_error(context);
		freerdp_disconnect(instance);
		return result ? result : 0xFFFFFFFF;
	}

	while (!pc->stop && !freerdp_shall_disconnect_context(context))
	{
		HANDLE handles[MAXIMUM_WAIT_OBJECTS] = { 0 };
		DWORD count = freerdp_get_event_handles(context, handles, ARRAYSIZE(handles) - 1);
		if (count == 0)
			break;
		handles[count++] = pc->wake;

		/* A resize waiting for its turn sets how long we may sleep. */
		const DWORD timeout = pr_service_layout(pc);
		DWORD status = WaitForMultipleObjects(count, handles, FALSE, timeout);
		if (status == WAIT_FAILED)
			break;

		if (WaitForSingleObject(pc->wake, 0) == WAIT_OBJECT_0)
		{
			(void)ResetEvent(pc->wake);
			if (pc->cb.poll)
				pc->cb.poll(pc->cb.user);
			if (pc->stop)
				break;
		}

		if (!freerdp_check_event_handles(context))
			break;
	}

	result = pc->stop ? 0 : freerdp_get_last_error(context);
	freerdp_disconnect(instance);
	return result;
}

uint32_t pr_error_info(PrContext* pc)
{
	return freerdp_error_info(pc->common.context.instance);
}

const char* pr_error_name(uint32_t code)
{
	const char* name = freerdp_get_last_error_name(code);
	return name ? name : "";
}

const char* pr_error_info_name(uint32_t code)
{
	const char* name = freerdp_get_error_info_name(code);
	return name ? name : "";
}

/* The functions below are for the session thread only (from cb.poll). */

/* keycode is an XKB keycode (evdev + 8), which is what GDK reports as the
 * hardware keycode on both Wayland and X11. */
void pr_key(PrContext* pc, int down, int repeat, uint32_t keycode)
{
	DWORD vk = GetVirtualKeyCodeFromKeycode(keycode, WINPR_KEYCODE_TYPE_XKB);
	DWORD scancode = GetVirtualScanCodeFromVirtualKeyCode(vk, 4 /* IBM enhanced */);
	if (scancode == 0)
		return;
	(void)freerdp_input_send_keyboard_event_ex(pc->common.context.input, down != 0, repeat != 0,
	                                           scancode);
}

void pr_sync_locks(PrContext* pc, uint32_t flags)
{
	(void)freerdp_input_send_synchronize_event(pc->common.context.input, flags);
}

void pr_mouse(PrContext* pc, uint16_t flags, uint16_t x, uint16_t y)
{
	(void)freerdp_input_send_mouse_event(pc->common.context.input, flags, x, y);
}

void pr_mouse_ext(PrContext* pc, uint16_t flags, uint16_t x, uint16_t y)
{
	(void)freerdp_input_send_extended_mouse_event(pc->common.context.input, flags, x, y);
}

/* Asks the server to lay the desktop out on these displays. A server that can't
 * have as many gets only the primary one. The session loop sends it when the
 * server is ready and enough time has passed. */
void pr_lay_out(PrContext* pc, const PrDisplay* displays, size_t count)
{
	if (!pr_displays_ok(displays, count))
		return;
	memcpy(pc->displays, displays, count * sizeof(*displays));
	pc->display_count = count;
	pc->resize_pending = TRUE;
}

/* Offers what the local clipboard holds to the remote session: text (UTF-8, LF
 * ends) and/or a PNG picture. Either may be NULL. */
/* What the local clipboard holds: text (UTF-8), a picture (PNG) and files
 * (a text/uri-list of file:// URIs). Any may be NULL. */
void pr_set_local_clipboard(PrContext* pc, const char* utf8, const uint8_t* png, size_t png_len,
                            const char* uri_list)
{
	char* files = (uri_list && *uri_list) ? _strdup(uri_list) : NULL;
	char* text = NULL;
	if (utf8 && *utf8)
	{
		size_t n = strlen(utf8), extra = 0;
		for (size_t i = 0; i < n; i++)
			if (utf8[i] == '\n' && (i == 0 || utf8[i - 1] != '\r'))
				extra++;
		text = malloc(n + extra + 1);
		if (text)
		{
			size_t o = 0;
			for (size_t i = 0; i < n; i++)
			{
				if (utf8[i] == '\n' && (i == 0 || utf8[i - 1] != '\r'))
					text[o++] = '\r';
				text[o++] = utf8[i];
			}
			text[o] = '\0';
		}
	}
	BYTE* picture = NULL;
	if (png && png_len > 0 && png_len <= PR_CLIP_MAX_IMAGE)
	{
		picture = malloc(png_len);
		if (picture)
			memcpy(picture, png, png_len);
	}

	EnterCriticalSection(&pc->clip_lock);
	free(pc->local_text);
	pc->local_text = text;
	free(pc->local_png);
	pc->local_png = picture;
	free(pc->local_dib);
	pc->local_dib = NULL;
	pc->local_dib_len = 0;
	pc->local_png_len = picture ? png_len : 0;
	free(pc->local_files);
	pc->local_files = files;
	LeaveCriticalSection(&pc->clip_lock);
	(void)pr_clip_send_format_list(pc);
}

/* Scan codes for ASCII on a US keyboard, used to type when the server
 * doesn't take Unicode key events. shift says Shift is needed. */
static BOOL pr_us_scancode(char c, DWORD* code, BOOL* shift)
{
	static const char* rows[] = { "1234567890-=", "qwertyuiop[]", "asdfghjkl;'`", "\\", "zxcvbnm,./" };
	static const char* shifted[] = { "!@#$%^&*()_+", "QWERTYUIOP{}", "ASDFGHJKL:\"~", "|", "ZXCVBNM<>?" };
	static const DWORD starts[] = { 0x02, 0x10, 0x1E, 0x2B, 0x2C };
	if (c == ' ')
	{
		*code = 0x39;
		*shift = FALSE;
		return TRUE;
	}
	for (size_t r = 0; r < ARRAYSIZE(rows); r++)
	{
		const char* p = strchr(rows[r], c);
		const char* q = strchr(shifted[r], c);
		if (c && p)
		{
			*code = starts[r] + (DWORD)(p - rows[r]);
			*shift = FALSE;
			return TRUE;
		}
		if (c && q)
		{
			*code = starts[r] + (DWORD)(q - shifted[r]);
			*shift = TRUE;
			return TRUE;
		}
	}
	return FALSE;
}

/* How many characters of text pr_type_text can't type in this session. */
uint32_t pr_untypable(PrContext* pc, const char* utf8)
{
	if (freerdp_settings_get_bool(pc->common.context.settings, FreeRDP_UnicodeInput))
		return 0;
	size_t len = 0;
	WCHAR* wide = ConvertUtf8ToWCharAlloc(utf8, &len);
	if (!wide)
		return (uint32_t)strlen(utf8);
	uint32_t untypable = 0;
	for (size_t i = 0; i < len; i++)
	{
		DWORD code = 0;
		BOOL shift = FALSE;
		if (wide[i] > 0x7F || !pr_us_scancode((char)wide[i], &code, &shift))
			untypable++;
	}
	free(wide);
	return untypable;
}

/* Types text into the session as key presses, then Return if press_enter:
 * Unicode key events where the server takes them (any character, any
 * keyboard layout), else US scan codes for ASCII. All or nothing: if some
 * character can't be typed, nothing is, and the result is how many can't
 * (typing part of a password would only cost a failed login). Session
 * thread only (from cb.poll). */
uint32_t pr_type_text(PrContext* pc, const char* utf8, int press_enter)
{
	rdpInput* input = pc->common.context.input;
	rdpSettings* settings = pc->common.context.settings;
	size_t len = 0;
	WCHAR* wide = ConvertUtf8ToWCharAlloc(utf8, &len);
	if (!wide)
		return (uint32_t)strlen(utf8);
	const BOOL unicode = freerdp_settings_get_bool(settings, FreeRDP_UnicodeInput);

	const uint32_t untypable = pr_untypable(pc, utf8);
	if (untypable > 0)
	{
		free(wide);
		return untypable;
	}

	for (size_t i = 0; i < len; i++)
	{
		if (unicode)
		{
			/* Surrogate pairs go as two events, as RDP expects. */
			(void)freerdp_input_send_unicode_keyboard_event(input, 0, wide[i]);
			(void)freerdp_input_send_unicode_keyboard_event(input, KBD_FLAGS_RELEASE, wide[i]);
			continue;
		}
		DWORD code = 0;
		BOOL shift = FALSE;
		(void)pr_us_scancode((char)wide[i], &code, &shift);
		if (shift)
			(void)freerdp_input_send_keyboard_event_ex(input, TRUE, FALSE, 0x2A);
		(void)freerdp_input_send_keyboard_event_ex(input, TRUE, FALSE, code);
		(void)freerdp_input_send_keyboard_event_ex(input, FALSE, FALSE, code);
		if (shift)
			(void)freerdp_input_send_keyboard_event_ex(input, FALSE, FALSE, 0x2A);
	}
	if (press_enter)
	{
		(void)freerdp_input_send_keyboard_event_ex(input, TRUE, FALSE, 0x1C);
		(void)freerdp_input_send_keyboard_event_ex(input, FALSE, FALSE, 0x1C);
	}
	free(wide);
	return 0;
}

/* Whether the server takes Unicode key events (known once connected). */
int pr_unicode_input(PrContext* pc)
{
	return freerdp_settings_get_bool(pc->common.context.settings, FreeRDP_UnicodeInput) ? 1 : 0;
}

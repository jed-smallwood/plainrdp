# `make install` builds and installs for the current user (~/.local).
# Packagers: `make install-files PREFIX=/usr DESTDIR=...` after building.
PREFIX ?= $(HOME)/.local
DESTDIR ?=
APP_ID = io.github.jed_smallwood.PlainRDP
ICON_SIZES = 16 32 48 64 128 256 512

# SLIM=1 links a slim FreeRDP of our own, with H.264, instead of the system's.
SLIM ?=

build:
ifeq ($(SLIM),1)
	dir=$$(tools/build-freerdp.sh) && PLAINRDP_FREERDP_DIR="$$dir" cargo build --release
else
	cargo build --release
endif

install: build install-files
	-gtk4-update-icon-cache -q -t -f $(PREFIX)/share/icons/hicolor 2>/dev/null || true

install-files:
	install -Dm755 target/release/plainrdp $(DESTDIR)$(PREFIX)/bin/plainrdp
	install -Dm644 data/$(APP_ID).desktop $(DESTDIR)$(PREFIX)/share/applications/$(APP_ID).desktop
	install -Dm644 data/$(APP_ID).metainfo.xml $(DESTDIR)$(PREFIX)/share/metainfo/$(APP_ID).metainfo.xml
	for size in $(ICON_SIZES); do \
		install -Dm644 data/icons/hicolor/$${size}x$${size}/apps/$(APP_ID).png \
			$(DESTDIR)$(PREFIX)/share/icons/hicolor/$${size}x$${size}/apps/$(APP_ID).png; \
	done
	install -Dm644 data/icons/hicolor/scalable/apps/$(APP_ID).svg \
		$(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/$(APP_ID).svg
	install -Dm644 data/icons/hicolor/symbolic/apps/$(APP_ID)-symbolic.svg \
		$(DESTDIR)$(PREFIX)/share/icons/hicolor/symbolic/apps/$(APP_ID)-symbolic.svg

uninstall:
	rm -f $(PREFIX)/bin/plainrdp $(PREFIX)/share/applications/$(APP_ID).desktop
	rm -f $(PREFIX)/share/metainfo/$(APP_ID).metainfo.xml
	rm -f $(PREFIX)/share/icons/hicolor/*/apps/$(APP_ID).png
	rm -f $(PREFIX)/share/icons/hicolor/scalable/apps/$(APP_ID).svg
	rm -f $(PREFIX)/share/icons/hicolor/symbolic/apps/$(APP_ID)-symbolic.svg

# Regenerate the 48 px and larger icons: make icon SRC=~/Pictures/icon.png
# The 16 and 32 px icons are simplified artwork, so they are left alone.
icon:
	python3 -I tools/make-icon.py "$(SRC)"

.PHONY: build install install-files uninstall icon

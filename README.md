<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/branding/PlainRDP-Dark.svg">
    <img src="docs/branding/PlainRDP-Light.svg" width="360" alt="PlainRDP">
  </picture>
</h1>

<p align="center">
  Connect to a remote desktop from GNOME. Type a computer name to start, save<br>
  the connections you use often, and switch between sessions in tabs.<br>
  PlainRDP uses FreeRDP for the connection.
</p>

<p align="center">
  <img src="docs/screenshots/main-window.png" width="600" alt="PlainRDP main window with Quick Connect and saved connections">
</p>

## Why

[FreeRDP](https://www.freerdp.com/) is an excellent RDP implementation, but on
its own it's a command-line tool with dozens of flags. Existing front ends tend
to bury the useful settings in cluttered forms. PlainRDP keeps it simple:
type a computer name and connect, or save connections and open them with one
click. FreeRDP does the actual remote desktop work, so you get its full
protocol support (multi-monitor, RemoteFX/GFX, gateways, device redirection).

## Features

- **Quick Connect.** Type a name or address and press Enter.
- **Saved connections in a sidebar.** Each has
  an avatar: a picture you choose, or initials on one of eight colours. A dot
  shows which are open (green) or failed (red). The sidebar can shrink to
  avatars only. Right-click a connection to edit, duplicate, export or delete
  it.
- **Sessions in tabs.** A session opens in a tab of the main window, drawn by
  libfreerdp, and the desktop follows the window's size. The tabs sit in the
  title bar, leaving the desktop the rest of the window, each underlined in
  its connection's colour. Drag a tab out, or
  choose **Move to New Window** from its menu, to put a session on another
  monitor; **Ctrl+Alt+Enter** makes that window full screen. Closing a
  window of its own moves its tabs back. Connections set to span all
  monitors, or with **Open in a Tab** turned off, run in FreeRDP's own
  window instead.
- **Copy and paste files.** Files copied in a file manager paste into a
  session in a tab, and files copied in the session paste into a file
  manager here. Those are read from the server as they're pasted, through a
  folder FreeRDP mounts for the session (this needs `fusermount3`, from the
  `fuse3` package), so paste them before the session ends.
- **An Overview.** The first tab, shown when no connection is chosen, has
  every open session's screen, kept up to date, in a grid; click one to go
  to it. Give it a background picture with the button in its corner.
- **1Password and Proton Pass.** A connection can take its username and
  password from an item in 1Password (`op://Vault/Item`) or Proton Pass
  (`pass://Vault/Item`), read through their command-line tools (`op` with
  the 1Password app's CLI integration on, or `pass-cli`) each time it
  connects. If Proton Pass isn't signed in, PlainRDP opens its sign-in page
  in your browser and carries on once you've signed in. **Choose…** in the editor lists
  your login items. Imported `.rdp` files never keep an item reference.
- **Desktop logins.** For a login screen inside the remote desktop, such as
  GNOME's, PlainRDP can type a saved username and password for you (**Type
  Desktop Login** in the tab's menu, or **Ctrl+Alt+L**). It can come from
  the keyring or a password manager item. Set it up under Edit Connection →
  General → Desktop Login.
- **A tidy editor.** Four tabs (General, Display, Devices, Advanced) with
  plain-language settings.
- **Windows-compatible files.** Connections are standard `.rdp` files, so they
  also open in Windows Remote Desktop, and you can import existing `.rdp` files.
- **Passwords in your keyring.** They're stored with GNOME Keyring / Secret
  Service, never in files. Leave the password empty to be asked each time.
- **Nothing sensitive on the command line.** Every option, including the
  password, is passed to FreeRDP on stdin, so it never shows up in `ps`.
- **Connection bar.** An mstsc-style bar at the top of full-screen sessions to
  minimize, leave full screen or disconnect.
- **Errors you can act on.** FreeRDP's exit codes become messages like
  "Computer Not Found" or "Sign-in Failed" on the connection's page, with
  Reconnect or Try Again, and Show Log for the FreeRDP log.
- **Closing asks first.** Closing PlainRDP asks before ending the sessions
  in its tabs. Sessions in FreeRDP's own windows keep running, and the app
  exits when the last one ends.

<p align="center">
  <img src="docs/screenshots/editor-general.png" width="380" alt="Connection editor, General tab">
  <img src="docs/screenshots/editor-display.png" width="380" alt="Connection editor, Display tab">
</p>

<p align="center">
  <img src="docs/screenshots/friendly-errors.png" width="380" alt="A friendly error message for an unknown computer name">
</p>

## Install

On Ubuntu 26.04 LTS or 26.10, install from the PPA:

```sh
sudo add-apt-repository ppa:siberian502/plainrdp
sudo apt install plainrdp
```

### Build from source

PlainRDP is written in Rust with GTK 4 and libadwaita. On Ubuntu:

```sh
sudo apt install freerdp3-x11 freerdp3-sdl freerdp3-dev pkg-config \
    build-essential libgtk-4-dev libadwaita-1-dev libsecret-1-dev
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh   # if you don't have Rust

git clone git@github.com:jed-smallwood/plainrdp.git
cd plainrdp
make install
```

This installs to `~/.local`. Launch **PlainRDP** from the app grid or run
`plainrdp`. To remove it, run `make uninstall`.

## Using it

1. Type a computer name in **Quick Connect** and press Enter, or click **+** to
   save a connection.
2. Click a saved connection in the sidebar to connect. If no password is
   stored, PlainRDP asks for one and can remember it. Its page shows how the
   session is doing, and how it ended.
3. Right-click a connection to edit, duplicate, export or delete it.

Shortcuts in the main window: **Ctrl+N** new connection, **Ctrl+O** import
`.rdp` files, **Ctrl+L** jump to Quick Connect, **F9** show or hide the
sidebar.

Inside a session every other key goes to the remote computer, except:

| Keys               | Does                                              |
| ------------------ | ------------------------------------------------- |
| Ctrl+Alt+Home      | Leave the session for the Overview                |
| Ctrl+Alt+Enter     | Full screen on or off (in a window of its own)    |
| Ctrl+Alt+L         | Type the connection's desktop login               |

### Leaving full screen

In a tab's own window, **Ctrl+Alt+Enter** switches full screen on and off.
Sessions in FreeRDP's own window:

| Client | Leave full screen  | Minimize        | Disconnect      |
| ------ | ------------------ | --------------- | --------------- |
| X11    | Ctrl+Alt+Enter     | Ctrl+Alt+M      | Ctrl+Alt+D      |
| SDL    | Right Shift+Enter  | Right Shift+M   | Right Shift+D   |

With the X11 client, the connection bar at the top of the screen does the same.

## FreeRDP clients: SDL vs X11

Sessions in tabs need neither. For the rest (spanning all monitors, or
**Open in a Tab** turned off), PlainRDP can run either of FreeRDP's Linux
clients, chosen per connection under **Advanced → Client**:

- **SDL** (`sdl-freerdp3`): native Wayland, GPU rendering, and graphical
  certificate prompts. It has no connection bar yet.
- **X11** (`xfreerdp`): runs through XWayland. It's mature, has the
  connection bar, and uses Ctrl+Alt shortcuts.

**Automatic** picks X11 for full-screen connections that use the connection
bar and SDL otherwise, falling back to whichever is installed.

One known issue: with GNOME Remote Desktop's remote login (GDM), the SDL client
sends its multi-monitor layout too early after you sign in, and the server
ends the session. PlainRDP works around this by turning off "Match Window
Size" for SDL multi-monitor sessions.

## Where things live

| What                 | Where                                          |
| -------------------- | ---------------------------------------------- |
| Saved connections    | `~/.local/share/plainrdp/connections/*.rdp`   |
| Passwords            | Your login keyring (Secret Service)            |
| Last session's log   | `~/.cache/plainrdp/<connection>.log`          |

If a session drops unexpectedly, the log usually says why.

## Contributing

Bug reports and pull requests are welcome at
[GitHub issues](https://github.com/jed-smallwood/plainrdp/issues). See
[DEVELOPMENT.md](DEVELOPMENT.md) for how the code is laid out and how releases
are made.

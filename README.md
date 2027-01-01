<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/branding/PlainRDP-Dark.svg">
    <img src="docs/branding/PlainRDP-Light.svg" width="360" alt="PlainRDP">
  </picture>
</h1>

<p align="center">
  <b>A remote desktop app for Linux that doesn't suck, and is fun to use.</b><br>
  Type a computer name to start, save the connections you use often,<br>
  and switch between sessions in tabs.
</p>

<p align="center">
  <img src="docs/screenshots/overview.png" width="900" alt="The Overview: four live remote desktops in a grid over a background picture, with saved connections in the sidebar">
</p>

## Why

I wanted an RDP client on Linux that I'd enjoy opening. That's the whole idea.

The hard part was already done: [FreeRDP](https://www.freerdp.com/) is an
excellent RDP implementation, but on its own it's a command-line tool with
dozens of flags. PlainRDP puts a proper GNOME app around it. Connecting takes a
click, everything you have open is in one window, and when something goes wrong
it tells you what happened in plain words.

It connects to Windows PCs, GNOME Remote Desktop and other RDP servers.

## The fun parts

- **See everything at once.** The Overview shows every open session, live, in a
  grid. Click one to jump in, and put your own picture behind it all. The
  tiles can be made see-through to show more of it.
- **Sessions are tabs.** They live in the title bar, so the remote desktop gets
  the rest of the window and follows its size. Drag a tab out to put it on
  another monitor, and close its window to put it back. **Ctrl+Alt+Enter** makes
  any session full screen, and returns it to where it was.
- **Use all your monitors.** Pick **Full Screen on All Monitors** for a
  connection, or **Use All Monitors** in a tab's menu, and the remote desktop
  gets a real display for each of yours, at its own size and scale. Plug one in
  or take one away, and it follows.
- **Every computer has a face.** Give each connection a picture, or initials on
  one of eight colours. The colour follows it to its tab and the Overview.
- **Just type a name.** Quick Connect takes a name or address and Enter. No form
  to fill in first.

<p align="center">
  <img src="docs/screenshots/session.png" width="900" alt="A remote desktop open in a tab, with three more sessions in the title bar">
</p>

## The parts that don't suck

- **Copy and paste works, files included.** Copy in a file manager on one side
  and paste on the other. Files coming from the session are read as they're
  pasted, so paste them before it ends (this needs `fusermount3`, from the
  `fuse3` package).
- **Errors you can act on.** "Computer Not Found", not an exit code, with
  Reconnect right there and the full log one click away.
- **Settings in plain language.** Four short tabs: General, Display, Devices
  and Advanced.
- **Passwords stay safe.** They're kept in your keyring, never in files, and
  never appear on a command line. Or leave the password empty to be asked each
  time.
- **1Password and Proton Pass.** Point a connection at an item and PlainRDP
  reads the login each time it connects, using their command-line tools (`op`
  or `pass-cli`).
- **Types the second login for you.** If the remote desktop has a login screen
  of its own, such as GNOME's, **Ctrl+Alt+L** types a saved username and
  password into it. Set it up under Edit Connection → General → Desktop Login.
- **Git with the keys you have here.** Turn on **Use My SSH Keys** for a Linux
  computer, and Git there signs in with your keys from Proton Pass, 1Password or
  your system's SSH agent while you're connected. The keys never leave this
  computer. See [Use your SSH keys remotely](#use-your-ssh-keys-remotely).
- **Your connections are yours.** Each one is a standard `.rdp` file. Import the
  ones you have, and export them whenever you like.
- **No accidental goodbyes.** Closing the app asks before it ends the sessions
  in your tabs.

<p align="center">
  <img src="docs/screenshots/editor.png" width="445" alt="The connection editor, with an avatar, colours, computer name and sign-in">
  <img src="docs/screenshots/error.png" width="445" alt="A connection's page saying Computer Not Found, with Reconnect, Show Log and Edit Connection buttons">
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
sudo apt install build-essential git cmake ninja-build pkg-config \
    libgtk-4-dev libadwaita-1-dev libsecret-1-dev \
    libssl-dev zlib1g-dev libicu-dev libcairo2-dev libopus-dev \
    libopenh264-dev libpulse-dev libcups2-dev libfuse3-dev \
    libpcsclite-dev libkrb5-dev freerdp3-x11 freerdp3-sdl
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh   # if you don't have Rust

git clone https://github.com/jed-smallwood/plainrdp.git
cd plainrdp
make install
```

This installs to `~/.local`. Launch **PlainRDP** from the app grid or run
`plainrdp`. To remove it, run `make uninstall`.

Ubuntu's FreeRDP is built without H.264 video, so this also downloads and
builds a FreeRDP that has it, cut down to what PlainRDP uses, and puts it
inside the app. System updates don't reach that copy: update PlainRDP and build
it again to get FreeRDP's security fixes. The PPA's packages have it too.
Sessions in FreeRDP's own window use Ubuntu's.

To build with Ubuntu's FreeRDP instead, install `freerdp3-dev` and run
`make install SLIM=0`.

## Keyboard shortcuts

In the main window:

| Keys               | Does                                              |
| ------------------ | ------------------------------------------------- |
| Ctrl+L             | Jump to Quick Connect                             |
| Ctrl+N             | New connection                                    |
| Ctrl+O             | Import `.rdp` files                               |
| F9                 | Show or hide the sidebar                          |

Inside a session, every key goes to the remote computer, except:

| Keys               | Does                                              |
| ------------------ | ------------------------------------------------- |
| Ctrl+Alt+Home      | Leave the session for the Overview                |
| Ctrl+Alt+Enter     | Full screen on or off                             |
| Ctrl+Alt+L         | Type the connection's desktop login               |

## Sessions in FreeRDP's own window

Sessions open in tabs. Connections with **Open in a Tab** turned off run in a
separate FreeRDP window instead. They keep running if you close PlainRDP's
window.

FreeRDP has two Linux clients, chosen per connection under **Advanced →
Client**:

- **SDL** (`sdl-freerdp3`): native Wayland, GPU rendering, and graphical
  certificate prompts. It has no connection bar yet.
- **X11** (`xfreerdp`): runs through XWayland. It's mature, and has a
  connection bar at the top of the screen to minimize, leave full screen or
  disconnect.

**Automatic** picks X11 for full-screen connections that use the connection
bar and SDL otherwise, falling back to whichever is installed.

| Client | Leave full screen  | Minimize        | Disconnect      |
| ------ | ------------------ | --------------- | --------------- |
| X11    | Ctrl+Alt+Enter     | Ctrl+Alt+M      | Ctrl+Alt+D      |
| SDL    | Right Shift+Enter  | Right Shift+M   | Right Shift+D   |

One known issue: with GNOME Remote Desktop's remote login (GDM), the SDL client
sends its multi-monitor layout too early after you sign in, and the server
ends the session. PlainRDP works around this by turning off "Match Window
Size" for SDL multi-monitor sessions.

## Use your SSH keys remotely

With **Edit Connection → Advanced → Use My SSH Keys** on, `git push` in the
remote desktop works without any key or password manager there. PlainRDP runs
`ssh` beside the session and forwards an SSH agent from this computer, which
does the signing.

- It uses the keys in Proton Pass, 1Password (with its SSH agent turned on) and
  this computer's own SSH agent, all together.
- The remote computer needs to run Linux and an SSH server that allows agent
  forwarding (most do). PlainRDP signs in with your own SSH setup if it can, and
  otherwise with the connection's desktop login or a password it asks for.
- It looks for that server at the computer's own address, on SSH's usual port.
  If it's elsewhere, enter an address, a port, both (`r2d2:2222`), or a name from
  your `~/.ssh/config` under **SSH Address or Port**.
- The first time, it asks to add `~/.ssh/plainrdp.conf` there and a line for it
  at the top of `~/.ssh/config`. They only matter while you're connected, and
  only for sign-ins as `git`, as Git hosts use.
- PlainRDP shows a message each time a key is used, saying which computer, which
  key and what for. It doesn't ask first, so while you're connected, programs in
  your account there and the computer's administrators can use your keys too.
  Leave this off for computers you don't trust with that.
- It works for sessions in tabs. Signing commits with SSH keys isn't covered.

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

# Developing PlainRDP

Building needs Rust 1.92 or newer plus the GTK 4, libadwaita and libsecret
development packages (see [Build from source](README.md#build-from-source)).
Running `cargo` directly links the system's FreeRDP, so it also needs
`freerdp3-dev`.

```sh
cargo run              # run from the source tree
cargo test             # .rdp parsing, argument building, exit-code mapping
make                   # release build with a slim FreeRDP that has H.264
make icon SRC=img.png  # regenerate the 48 px and larger icons from a square image
```

| File                | What it does                                         |
| ------------------- | ---------------------------------------------------- |
| `src/profile.rs`    | Connection model, `.rdp` reading/writing, storage    |
| `src/freerdp.rs`    | Picking a client, building arguments, exit codes     |
| `src/credentials.rs`| Keyring access, desktop logins                       |
| `src/managers.rs`   | 1Password (`op`) and Proton Pass (`pass-cli`) items  |
| `src/proton.rs`     | Signing in to Proton Pass through its web login      |
| `src/window/mod.rs` | Main window (sidebar, connection page), connecting   |
| `src/window/tabs.rs`| Session tabs, windows of their own, cert/sign-in,    |
|                     | typing desktop logins                                |
| `src/window/spread.rs` | A session on all monitors: a window on each     |
| `src/displays.rs`   | What a desktop on several monitors is asked to be    |
| `src/window/overview.rs` | The Overview: a grid of live session pictures   |
| `src/window/fill.rs`| Lets the tabs fill the title bar                     |
| `src/rdp/session.rs`| An embedded session: helper process, input, frames   |
| `src/rdp/helper.rs` | The `--session` helper process that runs libfreerdp  |
| `src/rdp/view.rs`   | The widget a session's desktop is drawn in           |
| `src/rdp/shrink.rs` | Shrinks a session's picture for the Overview         |
| `src/rdp/ipc.rs`    | Messages between the app and a helper                |
| `src/rdp/picture.rs`| Clipboard pictures (DIB ⇄ PNG)                       |
| `native/session.c`  | The libfreerdp client the helper runs                |
| `src/sshkeys/`      | Use My SSH Keys: the `ssh` beside a session, agents, |
|                     | ssh's questions, saying when a key is used, and      |
|                     | the script run remotely                              |
| `src/window/keys.rs`| The same in a session's tab: questions, messages     |
| `src/avatar.rs`     | Avatars, status dots, loading `src/style.css`        |
| `src/editor.rs`     | The connection editor                                |
| `src/prompt.rs`     | The sign-in prompt                                   |

Debug builds read a few environment variables to help check the UI, for
example headless under Broadway (`gtk4-broadwayd :7`, then
`GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 cargo run`). Point `XDG_DATA_HOME`
and `XDG_CONFIG_HOME` at a scratch folder to use test connections.

- `PLAINRDP_SELECT=<name>` shows that connection's page on launch.
- `PLAINRDP_EDIT=<name>` opens its editor on launch.
- `PLAINRDP_CONNECT=<name>` connects to it on launch; with
  `PLAINRDP_TEST_PASSWORD=<password>` it uses that password instead of the
  keyring's.
- `PLAINRDP_SNAPSHOT_DIR=<dir>` writes the window to `<dir>/N.png` every 2 s.

A local server to connect to: FreeRDP's shadow server of an Xvfb display,
`Xvfb :55 & DISPLAY=:55 freerdp-shadow-cli /port:33899 -auth` (from the
`xvfb` and `freerdp3-shadow-x11` packages).

Each embedded session runs libfreerdp in a child process (`plainrdp
--session`), so a crash in one ends only that session. The two talk in JSON
lines over the child's stdin and stdout (`src/rdp/ipc.rs`), and the child puts
the desktop in shared memory for the app to draw.

`ssh` gets its questions answered the same way: it runs PlainRDP as its
askpass, which passes each question to the app over a private socket.
`tools/test-ssh-keys.sh` tests key sharing against a real SSH server on a local
port, run as you.

`cargo` links the system's FreeRDP by default. `tools/build-freerdp.sh` builds
a slim, static one in `target/freerdp`, and `PLAINRDP_FREERDP_DIR` points
`build.rs` at it; `make` does both, unless run with `SLIM=0`, and so do the PPA
packages. The script pins a FreeRDP release and its commit. When FreeRDP
publishes a security fix, raise both and release PlainRDP: that's the only way
the fix reaches people.

## Branding

Write **PlainRDP** as one word, and `plainrdp` for the command. The short
description is "Remote desktop for Linux".

| Color | Hex       | Use                                                |
| ----- | --------- | -------------------------------------------------- |
| Navy  | `#152742` | "Plain" on light pages, dark backgrounds, monitor frame |
| Blue  | `#1262DE` | "RDP" and the display on light pages               |
| Sky   | `#75BDFF` | "RDP" and the display on dark pages                |
| Gold  | `#FFBD38` | Small accents only: the pointer's fold, the "i" dot |
| White | `#FFFFFF` | Pointer, and lettering on dark backgrounds         |

- The logos in `docs/branding/` are for light and dark pages. Leave at least
  the width of the capital P around them, and under 144 px wide use the app
  icon instead.
- `data/logo/` has the same logos as 360 × 80 PNGs, built into the app for the
  Overview, which shows one in its corner.
- The app icon stays square, with its transparent margin and no added frame.
  Its master is the scalable SVG in `data/icons/hicolor/scalable/apps/`. The
  16 and 32 px PNGs are simplified by hand, so `make icon` leaves them alone.
- The app itself keeps the system font.

## Branches and pull requests

`main` only ever holds work that is released or ready to release. Each change
is made on its own short-lived branch (`new-icon`, `fix-clipboard`, ...),
pushed, and opened as a pull request so it can be reviewed on GitHub before
it's merged. Merged branches are deleted.

```sh
git switch -c my-change main
# ... commit ...
git push -u origin my-change
gh pr create --fill
```

## Releasing

Every release is a tag `v<version>` on `main`, matching `version` in
`Cargo.toml`. `packaging/build-source.sh` refuses to sign a build unless HEAD is
exactly that tag and the tag is on `origin/main`.

1. In a pull request: bump `version` in `Cargo.toml`, add a `<release>` entry
   to `data/io.github.jed_smallwood.PlainRDP.metainfo.xml`, and merge it.
2. Tag the merge on `main`:

   ```sh
   git switch main && git pull
   git tag -a v0.2.1 -m "PlainRDP 0.2.1"
   ```

3. Build the signed source packages (asks for the GPG key passphrase). The
   script vendors the Rust crates and FreeRDP, since Launchpad builds offline,
   checks that the vendored tree builds, and writes packages for each supported
   Ubuntu release to `target/ppa/`:

   ```sh
   DEBEMAIL=<email on your signing key> packaging/build-source.sh
   ```

4. Upload with the `dput` lines it prints. Launchpad builds and publishes the
   packages, usually within an hour.
5. Push the tag and create the GitHub release from it:

   ```sh
   git push origin v0.2.1
   gh release create v0.2.1 --verify-tag --notes "..."
   ```

Uploads must be signed with the maintainer's GPG key, which Launchpad checks;
nobody else can publish to the PPA. For an unsigned test build of any commit,
run the script with `UNSIGNED=1`.

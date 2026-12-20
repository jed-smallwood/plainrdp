# Developing PlainRDP

Building needs Rust 1.92 or newer plus the GTK 4, libadwaita and libsecret
development packages (see [Build from source](README.md#build-from-source)).

```sh
cargo run              # run from the source tree
cargo test             # .rdp parsing, argument building, exit-code mapping
make icon SRC=img.png  # regenerate the icon set from a square image
```

| File                | What it does                                         |
| ------------------- | ---------------------------------------------------- |
| `src/profile.rs`    | Connection model, `.rdp` reading/writing, storage    |
| `src/freerdp.rs`    | Picking a client, building arguments, exit codes     |
| `src/credentials.rs`| Keyring access                                       |
| `src/window.rs`     | Main window (sidebar, connection page), connecting   |
| `src/avatar.rs`     | Avatars, status dots, loading `src/style.css`        |
| `src/editor.rs`     | The connection editor                                |
| `src/prompt.rs`     | The sign-in prompt                                   |

Debug builds read a few environment variables to help check the UI, for
example headless under Broadway (`gtk4-broadwayd :7`, then
`GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 cargo run`). Point `XDG_DATA_HOME`
and `XDG_CONFIG_HOME` at a scratch folder to use test connections.

- `PLAINRDP_SELECT=<name>` shows that connection's page on launch.
- `PLAINRDP_EDIT=<name>` opens its editor on launch.
- `PLAINRDP_SNAPSHOT_DIR=<dir>` writes the window to `<dir>/N.png` every 2 s.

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
   script vendors the Rust crates, since Launchpad builds offline, checks that
   the vendored tree builds, and writes packages for each supported Ubuntu
   release to `target/ppa/`:

   ```sh
   DEBEMAIL=frontdesk.frays208@passmail.com packaging/build-source.sh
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

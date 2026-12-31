#!/usr/bin/env bash
# Builds Ubuntu source packages of a release for the Launchpad PPA.
#
#   git switch main && git tag -a v<version> -m "PlainRDP <version>"
#   DEBEMAIL=you@example.com packaging/build-source.sh [series ...]
#
# A release must be tagged: HEAD has to be the commit tagged v<version>
# (the version in Cargo.toml), and that commit has to be on origin/main.
# Default series: resolute (26.04 LTS) and stonking (26.10).
# Set UNSIGNED=1 for an unsigned local test build of any commit.
#
# Launchpad builds offline, so every Rust dependency is vendored into the
# .orig tarball together with a .cargo/config.toml that points cargo at it, and
# so is the source of the FreeRDP that tools/build-freerdp.sh builds.
# Output goes to target/ppa/. Nothing is uploaded; the script prints the
# dput commands to run.

set -euo pipefail

repo=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
cd "$repo"

series=("$@")
[ ${#series[@]} -eq 0 ] && series=(resolute stonking)

: "${DEBEMAIL:?set DEBEMAIL to the email on your Launchpad GPG key}"
case "$DEBEMAIL" in *@DEBEMAIL@*|*example.com) echo "DEBEMAIL looks like a placeholder" >&2; exit 1 ;; esac
export DEBFULLNAME="${DEBFULLNAME:-Jed Smallwood}"

if ! git diff --quiet HEAD --; then
    echo "Commit your changes first; the package is built from HEAD." >&2
    exit 1
fi

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

if [ "${UNSIGNED:-}" != 1 ]; then
    tag="v$version"
    if [ "$(git rev-parse -q --verify "refs/tags/$tag^{commit}" || true)" != "$(git rev-parse HEAD)" ]; then
        echo "HEAD isn't tagged $tag. Releases are built from a tag on main:" >&2
        echo "  git switch main && git pull && git tag -a $tag -m \"PlainRDP $version\"" >&2
        exit 1
    fi
    git fetch -q origin main
    if ! git merge-base --is-ancestor HEAD origin/main; then
        echo "$tag isn't on origin/main yet. Merge the pull request and push first." >&2
        exit 1
    fi
fi
out="$repo/target/ppa"
work="$out/plainrdp-$version"
mkdir -p "$out"
if [ -d "$work" ]; then rm -r -- "$work"; fi

echo "==> Exporting HEAD ($(git rev-parse --short HEAD)) as plainrdp $version"
git archive --format=tar --prefix="plainrdp-$version/" HEAD | tar -x -C "$out"

echo "==> Vendoring Rust dependencies"
mkdir -p "$work/.cargo"
(cd "$work" && cargo vendor --locked --versioned-dirs vendor > .cargo/config.toml)

echo "==> Adding FreeRDP's source"
"$work/tools/build-freerdp.sh" --source "$work/freerdp"

# Launchpad links with GNU ld, which is stricter about library order than the
# linker rustup's toolchain uses.
echo "==> Checking that it builds offline from the vendored sources"
freerdp=$("$work/tools/build-freerdp.sh" "$work/.freerdp-check")
(cd "$work" && PLAINRDP_FREERDP_DIR="$freerdp" RUSTFLAGS="-C link-arg=-fuse-ld=bfd" CARGO_HOME="$work/.cargo-home-check" cargo build --release --offline --locked --quiet)
rm -r -- "$work/target" "$work/.cargo-home-check" "$work/.freerdp-check"

echo "==> Creating plainrdp_$version.orig.tar.xz"
tar -C "$out" --exclude="plainrdp-$version/debian" --sort=name --owner=0 --group=0 \
    --numeric-owner --mtime="@$(git log -1 --format=%ct)" \
    -cJf "$out/plainrdp_$version.orig.tar.xz" "plainrdp-$version"

# Sign with GnuPG explicitly: newer dpkg defaults to Sequoia (sq), which
# doesn't see keys created with gpg.
if [ "${UNSIGNED:-}" = 1 ]; then
    sign=(-us -uc)
else
    keyid=$(gpg --list-secret-keys --with-colons "$DEBEMAIL" 2>/dev/null | awk -F: '/^fpr/{print $10; exit}')
    [ -n "$keyid" ] || { echo "No GnuPG secret key for $DEBEMAIL" >&2; exit 1; }
    sign=(--sign-backend=gpg --sign-key="$keyid")
fi

first=1
for s in "${series[@]}"; do
    pkgver="$version-1~${s}1"
    echo "==> Source package $pkgver for $s"
    sed -i "s/@DEBEMAIL@/$DEBEMAIL/" "$work/debian/control"
    cat > "$work/debian/changelog" <<EOF
plainrdp ($pkgver) $s; urgency=medium

  * Release $version for Ubuntu $s.

 -- $DEBFULLNAME <$DEBEMAIL>  $(date -R)
EOF
    # The .orig tarball only needs uploading once per version.
    orig=-sd
    [ $first = 1 ] && orig=-sa
    first=0
    (cd "$work" && dpkg-buildpackage -S -d "$orig" "${sign[@]}")
done

echo
echo "Source packages are in $out:"
ls -1 "$out"/*_source.changes
echo
echo "Upload with:"
for s in "${series[@]}"; do
    echo "  dput ppa:siberian502/plainrdp $out/plainrdp_$version-1~${s}1_source.changes"
done
if [ "${UNSIGNED:-}" != 1 ]; then
    echo
    echo "Then publish the tag and its GitHub release:"
    echo "  git push origin v$version && gh release create v$version --verify-tag --notes-file <notes>"
fi

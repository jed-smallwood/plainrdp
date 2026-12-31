#!/usr/bin/env bash
# Builds a slim FreeRDP with only what PlainRDP's tabs use, plus H.264, as
# static libraries for `make` to link into the app.
#
#   tools/build-freerdp.sh [output folder]    (default: target/freerdp)
#   tools/build-freerdp.sh --source <folder>  (only put the source there)
#
# Downloads the source, unless it's in freerdp/, where
# packaging/build-source.sh puts it for Launchpad's offline builds.
#
# Prints the folder to set PLAINRDP_FREERDP_DIR to. Does nothing if this
# version is already built there with these options. FreeRDP's fixes only
# arrive by raising the version here, so keep it on the latest release.

set -euo pipefail

version=3.35.1
commit=99feb58123c83346e5135378928383dd556ade0b

repo=$(cd "$(dirname "$0")/.." && pwd)
url=https://github.com/FreeRDP/FreeRDP.git

# Downloads the pinned release into $1, and checks that it's the right commit.
download() {
    if [ ! -d "$1" ]; then
        echo "==> Downloading FreeRDP $version" >&2
        git -c advice.detachedHead=false clone -q --depth 1 --branch "$version" "$url" "$1" >&2
    fi
    if [ "$(git -C "$1" rev-parse HEAD)" != "$commit" ]; then
        echo "$1 isn't FreeRDP $version as expected ($commit)." >&2
        exit 1
    fi
}

if [ "${1:-}" = --source ]; then
    dest=${2:?give the folder to put the source in}
    mkdir -p "$dest"
    clone=$(mktemp -d)
    trap 'rm -rf -- "$clone"' EXIT
    download "$clone/freerdp"
    git -C "$clone/freerdp" archive HEAD | tar -x -C "$dest"
    # FreeRDP reads its revision from this when there's no Git repository.
    echo "$commit" >"$dest/.source_version"
    exit
fi

bundled=$repo/freerdp
[ -f "$bundled/CMakeLists.txt" ] || bundled=
out=${1:-$repo/target/freerdp}
mkdir -p "$out"
out=$(cd "$out" && pwd)
prefix=$out/prefix

packages=(git cmake ninja-build pkg-config libssl-dev zlib1g-dev libicu-dev
    libcairo2-dev libopus-dev libopenh264-dev libpulse-dev libcups2-dev
    libfuse3-dev libpcsclite-dev libkrb5-dev)

missing=()
tools=(cmake ninja pkg-config)
[ -n "$bundled" ] || tools+=(git)
for tool in "${tools[@]}"; do
    command -v "$tool" >/dev/null || missing+=("$tool")
done
# FreeRDP quietly leaves some of these out if they're missing.
for lib in openssl zlib icu-uc cairo opus openh264 libpulse fuse3 libpcsclite krb5; do
    pkg-config --exists "$lib" || missing+=("$lib")
done
if [ ${#missing[@]} -gt 0 ]; then
    echo "Missing: ${missing[*]}. On Ubuntu, install what this needs with:" >&2
    echo "  sudo apt install ${packages[*]}" >&2
    echo "Or use the system's FreeRDP, without H.264: add SLIM=0 to the make command." >&2
    exit 1
fi

# Channels PlainRDP has no use for.
unused=(AINPUT ECHO ENCOMSP GEOMETRY GFXREDIR LOCATION PARALLEL RAIL RDACCESS
    RDP2TCP RDPEAR RDPECAM RDPECI RDPEI RDPEMSC RDPEWA REMDESK SERIAL SSHAGENT
    TELEMETRY TSMF URBDRC VIDEO)

options=(
    -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON -DCMAKE_INSTALL_LIBDIR=lib
    # Rust's linker can't read GCC's link-time-optimized libraries.
    -DCMAKE_INTERPROCEDURAL_OPTIMIZATION=OFF
    # Only the libraries: no programs, servers or tests.
    -DWITH_CLIENT_COMMON=ON -DWITH_CLIENT=OFF -DWITH_SERVER=OFF
    -DWITH_SAMPLE=OFF -DWITH_WINPR_TOOLS=OFF -DWITH_MANPAGES=OFF
    -DBUILD_TESTING=OFF -DWITH_X11=OFF -DWITH_WAYLAND=OFF
    # H.264 through OpenH264, loaded when a session starts, so the app still
    # runs without it.
    -DWITH_OPENH264=ON -DWITH_OPENH264_LOADING=ON
    -DWITH_FFMPEG=OFF -DWITH_SWSCALE=OFF
    # For scaling: without it FreeRDP doesn't offer the newest graphics
    # capabilities.
    -DWITH_CAIRO=ON
    -DWITH_PULSE=ON -DWITH_ALSA=OFF -DWITH_OSS=OFF -DWITH_OPUS=ON
    -DWITH_CUPS=ON -DWITH_FUSE=ON -DWITH_KRB5=ON
    -DWITH_PKCS11=OFF -DWITH_LIBSYSTEMD=OFF
    # Only used by Entra ID sign-in, which PlainRDP doesn't have.
    -DWITH_JSON_DISABLED=ON -DWITH_AAD=OFF
)
for channel in "${unused[@]}"; do options+=("-DCHANNEL_$channel=OFF"); done

stamp="$commit ${options[*]}"
if [ "$(cat "$prefix/plainrdp-build" 2>/dev/null)" = "$stamp" ]; then
    echo "$prefix"
    exit
fi

if [ -n "$bundled" ]; then
    src=$bundled
    if [ "$(cat "$src/.source_version")" != "$commit" ]; then
        echo "$src isn't FreeRDP $version as expected ($commit)." >&2
        exit 1
    fi
else
    src=$out/freerdp-$version
    download "$src"
fi

echo "==> Building FreeRDP $version (log: $out/build.log)" >&2
if ! {
    cmake -G Ninja -S "$src" -B "$out/build-$version" \
        -DCMAKE_INSTALL_PREFIX="$prefix" "${options[@]}" &&
        cmake --build "$out/build-$version" &&
        cmake --install "$out/build-$version"
} >"$out/build.log" 2>&1; then
    tail -n 30 "$out/build.log" >&2
    exit 1
fi
printf '%s\n' "$stamp" >"$prefix/plainrdp-build"
echo "$prefix"

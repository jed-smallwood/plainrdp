#!/usr/bin/env bash
# Tests sharing SSH keys (src/sshkeys) against a real SSH server, run as you
# on a local port with a home folder and keys of its own, not those in
# ~/.ssh. (sshd keeps its sockets in ~/.ssh/agent meanwhile; that folder is
# removed again if it wasn't there.) Needs sshd; without openssh-server installed, its package
# is downloaded and unpacked, not installed.

set -euo pipefail
repo=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
cd "$repo"
t="$repo/target/ssh-test"
mkdir -p "$t"
sshd=/usr/sbin/sshd lib=/usr/lib/openssh
if [ ! -x "$sshd" ]; then
    if [ ! -x "$t/server/usr/sbin/sshd" ]; then
        (cd "$t" && apt-get download openssh-server && dpkg-deb -x openssh-server_*.deb server)
    fi
    sshd="$t/server/usr/sbin/sshd" lib="$t/server/usr/lib/openssh"
fi

w=$(mktemp -d "$t/run.XXXXXX")
pids=()
had_agent_dir=0
[ ! -e ~/.ssh/agent ] || had_agent_dir=1
finish() {
    kill "${pids[@]}" 2>/dev/null || true
    wait 2>/dev/null || true
    [ $had_agent_dir = 1 ] || rmdir ~/.ssh/agent 2>/dev/null || true
    rm -r -- "$w"
}
trap finish EXIT
mkdir -p "$w/home/.ssh" "$w/runtime"
chmod 700 "$w/home/.ssh" "$w/runtime"
ssh-keygen -q -t ed25519 -N '' -f "$w/host"
ssh-keygen -q -t ed25519 -N secret -f "$w/login"
ssh-keygen -q -t ed25519 -N '' -C 'git key' -f "$w/git"
cp "$w/login.pub" "$w/authorized"
port=$(python3 -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
cat > "$w/sshd_config" <<C
ListenAddress 127.0.0.1:$port
HostKey $w/host
PidFile none
UsePAM no
StrictModes no
PasswordAuthentication no
KbdInteractiveAuthentication no
AuthorizedKeysFile $w/authorized
SshdSessionPath $lib/sshd-session
SshdAuthPath $lib/sshd-auth
ForceCommand HOME=$w/home sh -c "\$SSH_ORIGINAL_COMMAND"
C
cat > "$w/ssh_config" <<C
Host plainrdp-test
    HostName 127.0.0.1
    Port $port
    IdentityFile $w/login
    IdentityAgent none
    UserKnownHostsFile $w/known_hosts
    GlobalKnownHostsFile /dev/null
C
"$sshd" -D -e -f "$w/sshd_config" 2> "$w/sshd.log" &
pids+=($!)
# Socket paths have a short limit.
agent=$(mktemp -u "${XDG_RUNTIME_DIR:-/tmp}/plainrdp-test-XXXXXX")
ssh-agent -D -a "$agent" > /dev/null &
pids+=($!)
for _ in $(seq 50); do [ -S "$agent" ] && break; sleep 0.1; done
SSH_AUTH_SOCK=$agent ssh-add -q "$w/git"

cargo build -q
if ! TEST_AGENT=$agent TEST_HOME=$w/home TEST_GIT_KEY=$w/git.pub PLAINRDP_SSH_ARGS="-F $w/ssh_config" \
    cargo test -q shares_keys_over_ssh -- --ignored --nocapture; then
    echo "-- the server's log:" >&2
    tail -20 "$w/sshd.log" >&2
    exit 1
fi

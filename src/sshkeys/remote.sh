umask 077
d="$HOME/.ssh"
s="$d/plainrdp-agent.sock"
c="$d/plainrdp.conf"
if ! [ -S "$SSH_AUTH_SOCK" ]; then echo plainrdp:no-agent; exit 0; fi
want=$(printf "%s\n" "# Written by PlainRDP: while it is connected with Use My SSH Keys on," "# Git uses the keys of the computer in front of you." "Match user git exec \"test -S ~/.ssh/plainrdp-agent.sock\"" "    IdentityAgent ~/.ssh/plainrdp-agent.sock" "    IdentitiesOnly no")
have=$(cat "$c" 2>/dev/null)
if [ "$have" != "$want" ] || ! grep -qsx "Include ~/.ssh/plainrdp.conf" "$d/config"; then
  echo plainrdp:setup
  read -r a
  if [ "$a" != yes ]; then echo plainrdp:declined; exit 0; fi
  mkdir -p "$d" && printf "%s\n" "$want" > "$c" || { echo plainrdp:setup-failed; exit 0; }
  if ! grep -qsx "Include ~/.ssh/plainrdp.conf" "$d/config"; then
    f=$(readlink -f "$d/config") || f="$d/config"
    n="$f.plainrdp-new"
    if [ -e "$f" ]; then cp -p "$f" "$n"; else : > "$n"; fi &&
    { printf "%s\n\n" "Include ~/.ssh/plainrdp.conf"; if [ -e "$f" ]; then cat "$f"; fi; } > "$n" &&
    mv "$n" "$f" || { rm -f "$n"; echo plainrdp:setup-failed; exit 0; }
  fi
fi
ln -sfn "$SSH_AUTH_SOCK" "$s" || { echo plainrdp:setup-failed; exit 0; }
echo plainrdp:ready
while read -r a; do :; done
if [ "$(readlink "$s")" = "$SSH_AUTH_SOCK" ]; then rm -f "$s"; fi

#!/bin/sh
# Install Scomber from its single binary, the /opt way:
#   /opt/scomber/scomber-<version>-<sha8>       the binary (older ones are kept)
#   /opt/scomber/scomber.current -> …           what everything runs
#   /opt/scomber/scomber.desktop, icon.svg      menu entry (linked into ~/.local/share/applications)
#   /opt/scomber/share/                         man pages, completions, the systemd unit
# As root (sudo) it also links the system parts:
#   /usr/local/bin/scomber -> /opt/scomber/scomber.current
#   /usr/local/share/man/{man1,ru/man1}/scomber*.1
#   /usr/local/share/{bash-completion/completions,zsh/site-functions,fish/vendor_completions.d}
#   /etc/systemd/user/scomber.service           (systemctl --user enable --now scomber)
#
# Usage: install-opt.sh [BINARY]       BINARY: default scomber-*-x86_64-linux next to this script,
#                                      else /opt/scomber/scomber.current (re-link the system parts)
#        install-opt.sh --uninstall    remove the system links (asks first; /opt/scomber stays)
# SYSROOT=/some/dir: put the system parts under that directory instead (a dry run without root).
set -eu
OPT=/opt/scomber
here=$(cd "$(dirname "$0")" && pwd)
self="$here/$(basename "$0")"
me=$(id -u)
S=${SYSROOT:-}
system=0
{ [ "$me" = 0 ] || [ -n "$S" ]; } && system=1
# Owner of /opt/scomber: the sudo user, else whoever owns /opt (like the other /opt apps).
owner=${SUDO_USER:-}
if [ -z "$owner" ] || [ "$owner" = root ]; then
    owner=$(stat -c %U /opt 2>/dev/null || id -un)
fi
owner_home=$(getent passwd "$owner" | cut -d: -f6)

system_files() {
    echo "$S/usr/local/bin/scomber"
    ls -d "$S"/usr/local/share/man/man1/scomber*.1* "$S"/usr/local/share/man/ru/man1/scomber*.1* 2>/dev/null || true
    echo "$S/usr/local/share/bash-completion/completions/scomber"
    echo "$S/usr/local/share/zsh/site-functions/_scomber"
    echo "$S/usr/local/share/fish/vendor_completions.d/scomber.fish"
    echo "$S/etc/systemd/user/scomber.service"
}

if [ "${1:-}" = --uninstall ]; then
    [ "$system" = 1 ] || { echo "run as root: sudo $0 --uninstall" >&2; exit 1; }
    echo "Will remove (the /opt/scomber folder stays):"
    for f in $(system_files); do [ -e "$f" ] || [ -L "$f" ] && echo "  $f"; done
    printf 'Remove these? [y/N] '
    read -r a
    [ "$a" = y ] || [ "$a" = Y ] || { echo cancelled; exit 1; }
    for f in $(system_files); do rm -f -- "$f"; done
    [ -z "$S" ] && command -v mandb >/dev/null && mandb -q 2>/dev/null || true
    echo done
    exit 0
fi

bin=${1:-}
if [ -z "$bin" ]; then
    bin=$(ls -t "$here"/scomber-*-x86_64-linux 2>/dev/null | head -1 || true)
fi
if [ -z "$bin" ] && [ -x "$OPT/scomber.current" ]; then
    bin=$(readlink -f "$OPT/scomber.current")
fi
[ -n "$bin" ] && [ -f "$bin" ] || { echo "no binary: give the path to scomber-<ver>-x86_64-linux" >&2; exit 1; }
"$bin" --version >/dev/null || { echo "$bin does not run here" >&2; exit 1; }

ver=$("$bin" --version | awk '{print $2}')
sha=$(sha256sum "$bin" | cut -c1-8)
name="scomber-$ver-$sha"

# /opt/scomber: as root, or as a user who can write to /opt (then owned by that user).
if [ ! -d "$OPT" ]; then
    mkdir -p "$OPT"
    [ "$me" = 0 ] && chown "$owner": "$OPT"
fi
[ -w "$OPT" ] || { echo "cannot write to $OPT: run with sudo" >&2; exit 1; }
if [ ! -f "$OPT/$name" ]; then
    cp "$bin" "$OPT/$name.part"
    chmod 755 "$OPT/$name.part"
    mv "$OPT/$name.part" "$OPT/$name"
fi
ln -sfn "$name" "$OPT/scomber.current"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
"$OPT/scomber.current" __generate "$tmp"
rm -rf "$OPT/share.new"
mkdir -p "$OPT/share.new/man/man1" "$OPT/share.new/man/ru/man1"
cp -r "$tmp/completions" "$OPT/share.new/completions"
cp "$tmp"/man/man1/*.1 "$OPT/share.new/man/man1/"
cp "$tmp"/man/ru/man1/*.1 "$OPT/share.new/man/ru/man1/"
sed 's#^ExecStart=.*#ExecStart=/opt/scomber/scomber.current daemon#' "$tmp/scomber.service" > "$OPT/share.new/scomber.service"
rm -rf "$OPT/share.old"
[ -d "$OPT/share" ] && mv "$OPT/share" "$OPT/share.old"
mv "$OPT/share.new" "$OPT/share"
rm -rf "$OPT/share.old"
cp "$tmp/scomber.svg" "$OPT/icon.svg"
# Keep this script next to the binary: `sudo /opt/scomber/install-opt.sh` later.
if [ "$self" != "$OPT/install-opt.sh" ]; then
    cp "$self" "$OPT/install-opt.sh.new" && chmod 755 "$OPT/install-opt.sh.new" && mv "$OPT/install-opt.sh.new" "$OPT/install-opt.sh"
fi
sed -e "s#^Exec=.*#Exec=$OPT/scomber.current#" -e "s#^Icon=.*#Icon=$OPT/icon.svg#" "$tmp/scomber.desktop" > "$OPT/scomber.desktop"
chmod 755 "$OPT/scomber.desktop"
if [ "$me" = 0 ]; then chown -R "$owner": "$OPT"; fi
echo "$OPT/scomber.current -> $name"

# Menu entry for the user, like the other /opt apps.
if [ -n "$owner_home" ] && [ -d "$owner_home" ]; then
    apps="$owner_home/.local/share/applications"
    if [ "$me" = 0 ]; then
        su "$owner" -c "mkdir -p '$apps' && ln -sfn '$OPT/scomber.desktop' '$apps/scomber.desktop'"
    else
        mkdir -p "$apps" && ln -sfn "$OPT/scomber.desktop" "$apps/scomber.desktop"
    fi
fi

if [ "$system" != 1 ]; then
    echo "Installed into $OPT. For the command in PATH, man pages, completions and the systemd unit:"
    echo "  sudo $OPT/install-opt.sh"
    exit 0
fi

install -d "$S/usr/local/bin" "$S/usr/local/share/man/man1" "$S/usr/local/share/man/ru/man1" \
    "$S/usr/local/share/bash-completion/completions" "$S/usr/local/share/zsh/site-functions" \
    "$S/usr/local/share/fish/vendor_completions.d" "$S/etc/systemd/user"
ln -sfn "$OPT/scomber.current" "$S/usr/local/bin/scomber"
for f in "$OPT"/share/man/man1/*.1; do ln -sfn "$f" "$S/usr/local/share/man/man1/$(basename "$f")"; done
for f in "$OPT"/share/man/ru/man1/*.1; do ln -sfn "$f" "$S/usr/local/share/man/ru/man1/$(basename "$f")"; done
ln -sfn "$OPT/share/completions/scomber.bash" "$S/usr/local/share/bash-completion/completions/scomber"
ln -sfn "$OPT/share/completions/_scomber" "$S/usr/local/share/zsh/site-functions/_scomber"
ln -sfn "$OPT/share/completions/scomber.fish" "$S/usr/local/share/fish/vendor_completions.d/scomber.fish"
install -m644 "$OPT/share/scomber.service" "$S/etc/systemd/user/scomber.service"
[ -z "$S" ] && command -v mandb >/dev/null && mandb -q 2>/dev/null || true
echo "System links are in place: scomber, man scomber, completions."
echo "Daemon as a service (optional, per user): systemctl --user daemon-reload && systemctl --user enable --now scomber"

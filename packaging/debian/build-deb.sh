#!/bin/sh
# A .deb from the staged tree: packaging/debian/build-deb.sh  →  target/scomber_<version>_<arch>.deb
set -eu
cd "$(dirname "$0")/../.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(dpkg --print-architecture)
root=target/deb/scomber
# STATIC=1 (dist.sh): the binary needs no libraries at all.
if [ "${STATIC:-0}" = 1 ]; then depends="openssh-client"; else depends="libc6, libgcc-s1, openssh-client"; fi
rm -rf target/deb
packaging/build.sh "$root"
# Debian keeps zsh completions here too; ensure the doc dir has a changelog.
gzip -9nc > "$root/usr/share/doc/scomber/changelog.gz" <<CH
scomber ($version) unstable; urgency=low

  * Package built from the source tree.
CH
cat > "$root/usr/share/doc/scomber/copyright" <<CR
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: scomber
Upstream-Contact: https://github.com/eugene-vereshchagin/scomber/issues
Source: https://github.com/eugene-vereshchagin/scomber

Files: *
License: MIT
CR
if [ -d "$root/usr/share/licenses" ]; then
    cat "$root/usr/share/licenses/scomber/LICENSE" >> "$root/usr/share/doc/scomber/copyright"
    rm -r "$root/usr/share/licenses"
fi
size=$(du -sk "$root/usr" | cut -f1)
mkdir -p "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<CTL
Package: scomber
Version: $version
Architecture: $arch
Maintainer: Scomber packagers <scomber@localhost>
Installed-Size: $size
Depends: $depends
Recommends: wl-clipboard | xclip
Suggests: age
Section: net
Priority: optional
Homepage: https://github.com/eugene-vereshchagin/scomber
Description: SSH targets, tunnels and sessions manager with a Turbo Vision style TUI
 Scomber keeps a library of SSH targets and tunnels, brings tunnels up with a
 user daemon, opens sessions in TUI windows, keeps passwords in an encrypted
 vault used as SSH_ASKPASS, audits own and foreign SSH connections, suggests
 targets from shell history and manages SSH keys.
CTL
cat > "$root/DEBIAN/postinst" <<'POST'
#!/bin/sh
set -e
if [ "$1" = configure ] && command -v systemctl >/dev/null 2>&1; then
    systemctl --global daemon-reload >/dev/null 2>&1 || true
fi
POST
chmod 755 "$root/DEBIAN/postinst"
out="${DEB_OUT:-target/scomber_${version}_${arch}.deb}"
dpkg-deb --root-owner-group -Zxz --build "$root" "$out"
echo "$out"

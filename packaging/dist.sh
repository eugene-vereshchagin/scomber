#!/bin/sh
# Release assets in target/dist (all with the static musl binary):
#   scomber-<ver>-x86_64-linux          the binary alone
#   scomber_<ver>_amd64.deb             Debian / Ubuntu package
#   scomber-<ver>-x86_64.AppImage       AppImage (type2 runtime, zstd squashfs)
#   install-opt.sh                      install the binary into /opt/scomber (see the script)
#   SHA256SUMS
# Needs: zig (or `pip install ziglang`), mksquashfs, dpkg-deb, the AppImage runtime
# (downloaded from AppImage/type2-runtime if $APPIMAGE_RUNTIME is not given).
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
dist=target/dist
rm -rf "$dist"
mkdir -p "$dist"

# .deb (also builds the static binary and the generated man pages and completions)
STATIC=1 DEB_OUT="$dist/scomber_${version}_amd64.deb" packaging/debian/build-deb.sh
bin=target/x86_64-unknown-linux-musl/release/scomber
cp "$bin" "$dist/scomber-$version-x86_64-linux"
cp packaging/install-opt.sh "$dist/install-opt.sh"

# AppImage
runtime=${APPIMAGE_RUNTIME:-target/appimage-runtime-x86_64}
if [ ! -s "$runtime" ]; then
    curl -fsSL -o "$runtime" https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64
fi
app=target/AppDir
rm -rf "$app"
install -Dm755 "$bin" "$app/usr/bin/scomber"
ln -s usr/bin/scomber "$app/AppRun"
cp packaging/scomber.desktop "$app/scomber.desktop"
cp packaging/scomber.svg "$app/scomber.svg"
ln -s scomber.svg "$app/.DirIcon"
cp -r target/deb/scomber/usr/share "$app/usr/share"
rm -f target/AppDir.squashfs
mksquashfs "$app" target/AppDir.squashfs -root-owned -noappend -comp zstd -quiet
cat "$runtime" target/AppDir.squashfs > "$dist/scomber-$version-x86_64.AppImage"
chmod 755 "$dist/scomber-$version-x86_64.AppImage" "$dist/scomber-$version-x86_64-linux"

(cd "$dist" && sha256sum -- * > SHA256SUMS)
ls -la "$dist"

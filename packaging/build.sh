#!/bin/sh
# Build the release binary and stage an install tree:
#   packaging/build.sh [DESTDIR]       (default: target/stage)
# Layout: usr/bin, usr/share/applications, icons, usr/lib/systemd/user, usr/share/{man,bash-completion,zsh,fish,doc,licenses}.
set -eu
cd "$(dirname "$0")/.."
dest=${1:-target/stage}
# STATIC=1: a static musl binary (zig cc as the C compiler, see musl-cc.sh).
if [ "${STATIC:-0}" = 1 ]; then
    t=x86_64-unknown-linux-musl
    CC_x86_64_unknown_linux_musl=$PWD/packaging/musl-cc.sh \
    AR_x86_64_unknown_linux_musl=$PWD/packaging/musl-ar.sh \
        cargo build --release --locked --bin scomber --target $t
    bin=target/$t/release/scomber
else
    cargo build --release --locked --bin scomber
    bin=target/release/scomber
fi
gen=target/generated
rm -rf "$gen"
"$bin" __generate "$gen"
install -Dm755 "$bin" "$dest/usr/bin/scomber"
install -Dm644 packaging/scomber.desktop "$dest/usr/share/applications/scomber.desktop"
install -Dm644 packaging/scomber.svg "$dest/usr/share/icons/hicolor/scalable/apps/scomber.svg"
install -Dm644 packaging/systemd/scomber.service "$dest/usr/lib/systemd/user/scomber.service"
for f in "$gen"/man/man1/*.1; do
    install -Dm644 "$f" "$dest/usr/share/man/man1/$(basename "$f")"
done
for f in "$gen"/man/ru/man1/*.1; do
    install -Dm644 "$f" "$dest/usr/share/man/ru/man1/$(basename "$f")"
done
gzip -9nf "$dest"/usr/share/man/man1/*.1 "$dest"/usr/share/man/ru/man1/*.1
install -Dm644 "$gen/completions/scomber.bash" "$dest/usr/share/bash-completion/completions/scomber"
install -Dm644 "$gen/completions/_scomber" "$dest/usr/share/zsh/vendor-completions/_scomber"
install -Dm644 "$gen/completions/scomber.fish" "$dest/usr/share/fish/vendor_completions.d/scomber.fish"
install -Dm644 ../docs/DESIGN-scomber.md "$dest/usr/share/doc/scomber/DESIGN.md"
# The project declares MIT (pyproject.toml, Cargo.toml) but ships no LICENSE text yet.
if [ -f ../LICENSE ]; then
    install -Dm644 ../LICENSE "$dest/usr/share/licenses/scomber/LICENSE"
fi
echo "staged in $dest"

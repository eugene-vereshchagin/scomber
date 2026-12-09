# Packaging Scomber

| What | How |
|---|---|
| All release assets | `packaging/dist.sh` → `target/dist/`: static binary, .deb, AppImage, `install-opt.sh`, `SHA256SUMS` |
| Install tree | `packaging/build.sh [DESTDIR]` (`STATIC=1` for the musl binary) |
| Debian / Ubuntu | `packaging/debian/build-deb.sh` → `target/scomber_<ver>_<arch>.deb` |
| /opt, from the binary | `install-opt.sh [BINARY]`: `/opt/scomber/scomber-<ver>-<sha8>` + `scomber.current`; with sudo also `/usr/local/bin`, man, completions, `/etc/systemd/user` |
| Arch (AUR) | `packaging/arch/PKGBUILD`; locally: `SCOMBER_SRC=/path/to/repo makepkg -f` |
| systemd | `systemctl --user enable --now scomber` (optional: the daemon also starts by itself) |

The static binary is built with zig as the C compiler (for the bundled SQLite):
`zig` in PATH, `$ZIG`, or `pip install ziglang`. The AppImage is the type2 runtime
(`$APPIMAGE_RUNTIME`, else downloaded) plus a zstd squashfs of the static binary;
inside an AppImage Scomber re-runs the AppImage file itself (daemon, askpass), so the
daemon outlives the TUI that started it.

Man pages, completions, the icon, the .desktop entry and the unit come from the binary:
`scomber __generate DIR`. Russian man pages go to `man/ru/man1`, so `man scomber` follows the locale.

Before publishing anywhere: the project has no LICENSE text yet (MIT is only declared),
and the PKGBUILD's `url`/`source` point at the upstream repository as a placeholder.

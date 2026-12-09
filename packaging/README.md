# Packaging Scomber

| What | How |
|---|---|
| Install tree | `packaging/build.sh [DESTDIR]`: release build, man pages (en + ru), completions, user unit |
| Debian / Ubuntu | `packaging/debian/build-deb.sh` → `target/scomber_<ver>_<arch>.deb` |
| Arch (AUR) | `packaging/arch/PKGBUILD`; locally: `SCOMBER_SRC=/path/to/repo makepkg -f` |
| systemd | `systemctl --user enable --now scomber` (optional: the daemon also starts by itself) |

Man pages and completions come from the CLI definition: `scomber __generate DIR`.
The Russian man pages go to `/usr/share/man/ru/man1`, so `man scomber` follows the locale.

Before publishing anywhere: the project has no LICENSE text yet (MIT is only declared),
and the PKGBUILD's `url`/`source` point at the upstream repository as a placeholder.

# Scomber

SSH targets, tunnels and sessions manager with a Turbo Vision style TUI.
Менеджер SSH-целей, туннелей и сессий с интерфейсом в стиле Turbo Vision. Интерфейс — русский и английский.

- **Library** of targets (`user@host[:port]` + comments) and their tunnels (L / R / D) in `~/.config/scomber/library.toml`,
  fine to edit by hand.
- **Daemon** keeps tunnels up (`scomber up/down/status`), runs by itself or as a `systemd --user` service.
- **Sessions** in built-in TUI windows, or full-screen / in a new terminal window.
- **Password vault** (age, `vault.age`) used as `SSH_ASKPASS`; unknown host keys are asked, never auto-accepted.
- **Connections**: own tunnels and sessions plus ssh/scp/sftp/rsync/sshfs started outside Scomber, with how they logged in.
- **Audit**: when each target and tunnel was last used, how often, by which key.
- **Candidates**: addresses from shell history, `~/.ssh/config` and running processes that are not in the library yet.
- **SSH keys**: create, install on a target, check, revoke; which key got in where.
- Clipboard: Ctrl+C / Ctrl+V, Ctrl/Shift+Ins, mouse selection, bracketed paste.

## Install

Release assets (x86_64 Linux):

| File | |
|---|---|
| `scomber-<ver>-x86_64-linux` | a single static binary, no dependencies besides `ssh` |
| `scomber_<ver>_amd64.deb` | Debian / Ubuntu: binary, man pages (en, ru), completions, user unit |
| `scomber-<ver>-x86_64.AppImage` | AppImage |
| `install-opt.sh` | installs the binary into `/opt/scomber`; with `sudo` also into `/usr/local` and `/etc/systemd/user` |

```sh
./install-opt.sh scomber-0.1.0-x86_64-linux   # /opt/scomber + menu entry
sudo /opt/scomber/install-opt.sh              # scomber in PATH, man, completions, unit
systemctl --user enable --now scomber         # optional: the daemon also starts by itself
```

From source: `cargo build --release`; packages: `packaging/dist.sh` (see `packaging/README.md`).

## Use

`scomber` opens the TUI (F1 — keys). `scomber --help` lists the commands; `man scomber`.
Language: `language = "ru" | "en" | "auto"` in `~/.config/scomber/settings.toml`, or `SCOMBER_LANG`.
Design notes (in Russian): [docs/DESIGN.md](docs/DESIGN.md).

## Thanks

The idea of a small TUI for SSH tunnels comes from [Tynec](https://github.com/supporter-1161/tynec).
Scomber is a new program written from scratch; `scomber import-tynec` brings Tynec's tunnels over.

## License

MIT, see [LICENSE](LICENSE).

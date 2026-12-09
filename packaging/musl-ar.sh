#!/bin/sh
# Archiver for the static (musl) build: zig ar (see musl-cc.sh).
if [ -n "${ZIG:-}" ]; then exec "$ZIG" ar "$@"; fi
if command -v zig >/dev/null 2>&1; then exec zig ar "$@"; fi
exec "${PYTHON:-python3}" -m ziglang ar "$@"

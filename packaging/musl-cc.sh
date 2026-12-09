#!/bin/sh
# C compiler for the static (musl) build: zig cc. Zig comes from $ZIG, PATH, or
# `pip install ziglang` (then `python3 -m ziglang`). cc-rs adds a Rust-style
# --target=…, which zig does not know: it is dropped.
for a; do
    shift
    case $a in --target=*) ;; *) set -- "$@" "$a" ;; esac
done
if [ -n "${ZIG:-}" ]; then exec "$ZIG" cc -target x86_64-linux-musl "$@"; fi
if command -v zig >/dev/null 2>&1; then exec zig cc -target x86_64-linux-musl "$@"; fi
exec "${PYTHON:-python3}" -m ziglang cc -target x86_64-linux-musl "$@"

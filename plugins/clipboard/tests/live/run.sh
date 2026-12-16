#!/bin/sh
# Runs `tests/desktop_live.rs` inside throwaway display servers, so the
# tests own a clipboard nobody else uses:
#
#   x11      Xvfb; xclip as the other client
#   wayland  headless sway (wlr-data-control); wl-clipboard as the other client
#
# usage: plugins/clipboard/tests/live/run.sh [x11|wayland]...   (default: both)
#   Needs Xvfb + xclip and/or sway + wl-clipboard on PATH, e.g.
#   nix shell nixpkgs#xorg-server nixpkgs#xclip nixpkgs#sway nixpkgs#wl-clipboard
set -eu

root=$(cd "$(dirname "$0")/../../../.." && pwd)
work=$(mktemp -d)
pids=
cleanup() {
    for pid in $pids; do kill "$pid" 2>/dev/null || true; done
    rm -rf "$work"
}
trap cleanup EXIT


x11() {
    display=":$(( $$ % 1000 + 100 ))"
    Xvfb "$display" -nolisten tcp >"$work/xvfb.log" 2>&1 &
    pids="$pids $!"
    sleep 1
    echo "== X11 ($display)"
    env -u WAYLAND_DISPLAY DISPLAY="$display" \
        ISTMO_CLIPBOARD_PASTE="xclip -selection clipboard -o" \
        ISTMO_CLIPBOARD_TYPES="xclip -selection clipboard -t TARGETS -o" \
        ISTMO_CLIPBOARD_COPY="xclip -selection clipboard -i" \
        sh -c "$(declare_run)"
}

wayland() {
    runtime="$work/xdg"
    mkdir -m 0700 "$runtime"
    XDG_RUNTIME_DIR="$runtime" WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 \
        WLR_RENDERER=pixman sway -c /dev/null >"$work/sway.log" 2>&1 &
    pids="$pids $!"
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        socket=$(find "$runtime" -maxdepth 1 -name 'wayland-*' ! -name '*.lock' | head -n 1)
        [ -n "$socket" ] && break
        sleep 0.5
    done
    if [ -z "${socket:-}" ]; then
        cat "$work/sway.log" >&2
        exit 1
    fi
    echo "== Wayland ($(basename "$socket"))"
    env -u DISPLAY XDG_RUNTIME_DIR="$runtime" WAYLAND_DISPLAY="$(basename "$socket")" \
        ISTMO_CLIPBOARD_PASTE="wl-paste -n" \
        ISTMO_CLIPBOARD_TYPES="wl-paste -l" \
        ISTMO_CLIPBOARD_COPY="wl-copy" \
        sh -c "$(declare_run)"
}

declare_run() {
    echo "cd '$root' && ISTMO_CLIPBOARD_LIVE=1 cargo test -q -p istmo-clipboard --test desktop_live -- --test-threads=1"
}

[ $# -eq 0 ] && set -- x11 wayland
for backend in "$@"; do
    "$backend"
done

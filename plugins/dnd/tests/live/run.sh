#!/bin/sh
# Offers a file through a real document portal and retrieves it, on a
# session bus and in a runtime folder of its own.
#
# usage: XDG_DESKTOP_PORTAL=<prefix> plugins/dnd/tests/live/run.sh
#   Needs dbus-run-session on PATH, FUSE, and xdg-desktop-portal's prefix, e.g.
#   XDG_DESKTOP_PORTAL=$(nix build --no-link --print-out-paths nixpkgs#xdg-desktop-portal)
set -eu

root=$(cd "$(dirname "$0")/../../../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -m 0700 "$work/runtime" "$work/data"

cd "$root"
cargo test -p istmo-dnd --lib --no-run
XDG_RUNTIME_DIR="$work/runtime" XDG_DATA_HOME="$work/data" ISTMO_DND_TEST_PORTAL=1 \
    dbus-run-session -- sh -c '
        "$XDG_DESKTOP_PORTAL/libexec/xdg-permission-store" & store=$!
        "$XDG_DESKTOP_PORTAL/libexec/xdg-document-portal" & portal=$!
        trap "kill $portal $store; wait" EXIT
        sleep 1
        cargo test -p istmo-dnd --lib -- --exact \
            desktop::portal::tests::a_transfer_can_be_retrieved_after_it_was_offered
    '

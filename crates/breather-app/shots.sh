#!/usr/bin/env bash
# Screenshots of the Inbox, Machine and Disk pages at 1440x900 against a fake breatherd (debug build,
# driver feature). The app opens on Inbox; the Machine modes click to Mac first.
# Usage: shots.sh <out-dir> [before|readme|stalled|disk|inbox]
#   before: only overview, dark, saved as before-dark.png
#   stalled: a running job that went quiet; its row (overview) and detail, dark and light
#   readme: the Machine overview and the Disk overview, dark, for the README
#   disk: the Machine overview, then Disk overview, a Decide worktree, its delete prompt
#   inbox: Inbox with a permission wait, a terminal session, a PR, the open seen group and
#          the hidden repos, dark and light
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
out="$(cd "${1:?out dir}" && pwd)"
mode="${2:-all}"

cargo build -p breather-app --example shots --features driver
bin=target/debug/examples/shots

drive() {
  GPUI_KIT_DRIVER=stdin GPUI_KIT_DRIVER_SIZE=1440x900 BREATHER_SHOTS_DATA="$1" "$bin"
}

if [[ "$mode" == inbox ]]; then
  # The fake sessions live under /Users/dev: the page shows their folders home-relative.
  HOME=/Users/dev drive inbox <<EOF
wait 3000
appearance dark
wait 500
screenshot $out/inbox-permission-dark.png
click id:row-s:c21e
wait 300
screenshot $out/inbox-terminal-dark.png
click id:row-pr:acme/api#12
wait 300
screenshot $out/inbox-pr-dark.png
click id:row-seen
wait 300
screenshot $out/inbox-seen-dark.png
click id:row-hidden-repos
wait 300
screenshot $out/inbox-hidden-dark.png
appearance light
wait 500
screenshot $out/inbox-hidden-light.png
click id:row-seen
wait 300
screenshot $out/inbox-seen-light.png
click id:row-s:7f3a
wait 300
screenshot $out/inbox-permission-light.png
click id:row-pr:acme/api#12
wait 300
screenshot $out/inbox-pr-light.png
resize 800 900
wait 800
screenshot $out/inbox-narrow-light.png
EOF
  exit 0
fi

if [[ "$mode" == disk ]]; then
  # The fake worktrees live under /Users/dev: the page shows them home-relative.
  HOME=/Users/dev drive hour <<EOF
wait 3000
click id:folder-mac
appearance dark
wait 500
screenshot $out/machine-overview-dark.png
click id:folder-disk
wait 500
screenshot $out/disk-overview-dark.png
click id:row-wt:/Users/dev/dev/breather/.claude/worktrees/sad-fermat-a19705
wait 300
screenshot $out/disk-item-dark.png
click id:disk-delete
wait 300
screenshot $out/disk-confirm-dark.png
click id:confirm-no
EOF
  exit 0
fi

if [[ "$mode" == readme ]]; then
  HOME=/Users/dev drive hour <<EOF
wait 3000
click id:folder-mac
appearance dark
wait 800
screenshot $out/machine.png
click id:folder-disk
wait 500
screenshot $out/disk.png
EOF
  exit 0
fi

if [[ "$mode" == stalled ]]; then
  drive stalled <<EOF
wait 3000
click id:folder-mac
appearance dark
wait 500
screenshot $out/stalled-overview-dark.png
click id:row-q:4
wait 1500
screenshot $out/stalled-job-dark.png
appearance light
wait 500
screenshot $out/stalled-job-light.png
click id:row-overview
wait 500
screenshot $out/stalled-overview-light.png
EOF
  exit 0
fi

if [[ "$mode" == before ]]; then
  drive hour <<EOF
wait 3000
click id:folder-mac
appearance dark
wait 500
screenshot $out/before-dark.png
EOF
  exit 0
fi

drive hour <<EOF
wait 3000
click id:folder-mac
appearance dark
wait 500
screenshot $out/overview-dark.png
move id:chart-cpu-plot
wait 300
screenshot $out/hover-dark.png
move 5 5
appearance light
wait 500
screenshot $out/overview-light.png
appearance dark
click id:row-q:1
wait 1500
click id:stop
wait 300
screenshot $out/job-dark.png
click id:confirm-no
click id:row-overview
wait 300
key secondary-k
wait 300
type sto
wait 300
screenshot $out/palette-dark.png
key escape
resize 800 900
wait 800
screenshot $out/narrow-dark.png
EOF

drive 3min <<EOF
wait 3000
click id:folder-mac
appearance dark
wait 500
screenshot $out/overview-dark-3min.png
EOF

#!/usr/bin/env bash
# Screenshots of the Machine and Disk pages at 1440x900 against a fake breatherd (debug build,
# driver feature). The app opens on Mac.
# Usage: shots.sh <out-dir> [before|readme|stalled|disk|disk-actions|themes]
#   before: only overview, dark, saved as before-dark.png
#   readme: the Machine overview and the Disk overview, dark, for the README
#   stalled: a running job that went quiet; its row (overview) and detail, dark and light
#   disk: the Machine overview, then Disk overview, a Decide worktree, its delete prompt
#   disk-actions: the Disk hero with a clean running and with its result, the caches card
#          opened, Build folders with its entries, an entry's and the bulk prompt, a run's
#          history page, the approval list and its question; dark and light
#   themes: the Mac overview and the Disk page in every theme, dark and light
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
out="$(cd "${1:?out dir}" && pwd)"
mode="${2:-all}"

cargo build -p breather-app --example shots --features driver
bin=target/debug/examples/shots

drive() {
  GPUI_KIT_DRIVER=stdin GPUI_KIT_DRIVER_SIZE=1440x900 BREATHER_SHOTS_DATA="$1" \
    BREATHER_THEME="${BREATHER_THEME:-grafit}" "$bin"
}

if [[ "$mode" == themes ]]; then
  for theme in grafit teal kobalt terrakota mono pastel; do
    BREATHER_THEME=$theme HOME=/Users/dev drive hour <<EOF
wait 3000
appearance dark
wait 500
screenshot $out/theme-$theme-mac-dark.png
click id:folder-disk
wait 800
screenshot $out/theme-$theme-disk-dark.png
appearance light
wait 500
screenshot $out/theme-$theme-disk-light.png
EOF
  done
  exit 0
fi

if [[ "$mode" == disk-actions ]]; then
  for look in dark light; do
    HOME=/Users/dev drive disk-run <<EOF
wait 3000
click id:folder-disk
appearance $look
wait 800
screenshot $out/disk-running-$look.png
click id:row-cat:build
wait 600
screenshot $out/disk-build-running-$look.png
EOF
    HOME=/Users/dev drive disk-result <<EOF
wait 3000
click id:folder-disk
appearance $look
wait 800
screenshot $out/disk-result-$look.png
click id:caches-more
wait 400
screenshot $out/disk-caches-open-$look.png
click id:row-cat:build
wait 600
screenshot $out/disk-build-$look.png
click id:entry-remove-1
wait 300
screenshot $out/disk-entry-confirm-$look.png
click id:entry-no-1
click id:disk-bulk
wait 300
screenshot $out/disk-bulk-confirm-$look.png
click id:bulk-no
click id:shell-back
wait 400
click id:row-cat:library
wait 500
screenshot $out/disk-library-$look.png
click id:shell-back
wait 400
click id:disk-result-link
wait 500
screenshot $out/disk-log-$look.png
EOF
    HOME=/Users/dev drive disk-approval <<EOF
wait 3000
click id:folder-disk
appearance $look
wait 800
screenshot $out/disk-approval-$look.png
click id:disk-approve
wait 300
screenshot $out/disk-approval-confirm-$look.png
resize 800 900
wait 800
screenshot $out/disk-approval-narrow-$look.png
EOF
  done
  exit 0
fi

if [[ "$mode" == disk ]]; then
  # The fake worktrees live under /Users/dev: the page shows them home-relative.
  HOME=/Users/dev drive hour <<EOF
wait 3000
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
appearance dark
wait 500
screenshot $out/before-dark.png
EOF
  exit 0
fi

drive hour <<EOF
wait 3000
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
appearance dark
wait 500
screenshot $out/overview-dark-3min.png
EOF

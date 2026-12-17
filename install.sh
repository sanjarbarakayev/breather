#!/usr/bin/env bash
# Installs the Breather daemon as the launchd agent io.github.sanjarbarakayev.breatherd, links the `breather` client, and installs
# the Breather app as ~/Applications/Breather.app with its own login item (agent io.github.sanjarbarakayev.breather-app).
#
# Builds a committed git ref (default HEAD) with `git archive`, never the working tree, so
# uncommitted edits are not installed. Safe to run again: it replaces the binaries and
# the plists, then restarts the agents. breatherd.db is never touched. BREATHER_INSTALL_NO_LAUNCHCTL=1 skips
# every launchctl call (dry runs on a temp HOME).
#
# The Claude plugin is only copied to ~/.breather/claude-plugin; installing it is a step the
# script prints and never runs (it never calls `claude` and never touches ~/.claude).
#
# The release build runs in $TMPDIR from scratch: it needs several GB free and 10+ minutes.
#
# Usage: bash install.sh [ref]     (default ref: HEAD; any commit, branch or tag)
#        bash install.sh --uninstall
set -euo pipefail

LABEL=io.github.sanjarbarakayev.breatherd
APP_LABEL=io.github.sanjarbarakayev.breather-app
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BREATHER_HOME="$HOME/.breather"
BIN_DIR="$BREATHER_HOME/bin"
LOG_DIR="$BREATHER_HOME/logs"
LOG_FILE="$LOG_DIR/breatherd.log"
LINK="$HOME/.local/bin/breather"
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
APP_DIR="$HOME/Applications/Breather.app"
APP_LOG="$LOG_DIR/breather-app.log"
APP_PLIST="$HOME/Library/LaunchAgents/$APP_LABEL.plist"
DOMAIN="gui/$(id -u)"

die() {
  echo "install: $*" >&2
  exit 1
}

# Test-only failure injection, honoured in dry runs alone: fails, or interrupts, at step $1.
fail_at() {
  [ "${BREATHER_INSTALL_NO_LAUNCHCTL:-}" = "1" ] && [ "${BREATHER_INSTALL_FAIL_AT:-}" = "$1" ] || return 0
  echo "install: injected failure at $1" >&2
  [ "$1" = sigint ] && kill -INT $$
  return 1
}

# Escapes a value for the replacement side of a sed s||| expression.
sed_escape() {
  printf '%s' "$1" | sed -e 's/[\\|&]/\\&/g'
}

# launchctl, unless the dry-run switch is set; a dry run logs each call it skips.
lctl() {
  if [ "${BREATHER_INSTALL_NO_LAUNCHCTL:-}" = "1" ]; then
    echo "install: dry run: launchctl $*"
    return 0
  fi
  launchctl "$@"
}

# Stops an agent; bootstrap fails while the old job is still loading out.
# $2 (optional) names what is already down, so the failure message can say how to bring it back.
stop_agent() {
  local label="$1" down="${2:-}"
  lctl bootout "$DOMAIN/$label" 2>/dev/null || true
  [ "${BREATHER_INSTALL_NO_LAUNCHCTL:-}" = "1" ] && return 0
  for _ in $(seq 1 20); do
    launchctl print "$DOMAIN/$label" >/dev/null 2>&1 || return 0
    sleep 0.5
  done
  die "$label is still loaded 10 s after bootout; run: launchctl bootout $DOMAIN/$label${down:+ (already stopped: $down; bring it back with: launchctl bootstrap $DOMAIN <its plist under ~/Library/LaunchAgents>)}"
}

# True when $LINK is absent or already our symlink; never claims a file we did not create.
link_is_ours_or_free() {
  [ ! -e "$LINK" ] && [ ! -L "$LINK" ] && return 0
  [ -L "$LINK" ] && [ "$(readlink "$LINK")" = "$BIN_DIR/breather" ]
}

# True when $1 (default $APP_DIR) is absent or a bundle with our identifier; never claims
# someone else's app.
app_is_ours_or_free() {
  local dir="${1:-$APP_DIR}"
  [ ! -e "$dir" ] && [ ! -L "$dir" ] && return 0
  [ -d "$dir" ] && [ ! -L "$dir" ] || return 1
  [ "$(plutil -extract CFBundleIdentifier raw -o - "$dir/Contents/Info.plist" 2>/dev/null)" = "$APP_LABEL" ]
}

if [ "${1:-}" = "--uninstall" ]; then
  app_is_ours_or_free || die "$APP_DIR is not our bundle (CFBundleIdentifier is not $APP_LABEL); nothing was changed. Remove it yourself if it is stale"
  # breatherd resumes what it froze on SIGTERM; the one-shot pass covers a daemon that died earlier.
  stop_agent "$APP_LABEL"
  stop_agent "$LABEL" "$APP_LABEL"
  if [ -x "$BIN_DIR/breatherd" ]; then
    "$BIN_DIR/breatherd" --resume-leftovers || echo "install: resuming frozen processes failed" >&2
  fi
  rm -f "$PLIST" "$APP_PLIST"
  rm -rf "$APP_DIR"
  if [ -L "$LINK" ] && [ "$(readlink "$LINK")" = "$BIN_DIR/breather" ]; then
    rm -f "$LINK"
  elif [ -e "$LINK" ] || [ -L "$LINK" ]; then
    echo "install: left $LINK alone (not our symlink)" >&2
  fi
  echo "uninstalled $LABEL and $APP_LABEL (removed $APP_DIR; kept $BREATHER_HOME/breatherd.db and the binaries)"
  echo "to remove the Claude plugin, run: claude plugin uninstall breather@breather-local"
  exit 0
fi

[ -e "$REPO_ROOT/.git" ] || die "$REPO_ROOT is not a git checkout (a ZIP download has no history to build from). Get the source with: git clone https://github.com/sanjarbarakayev/breather.git"

REF="${1:-HEAD}"
REVISION="$(git -C "$REPO_ROOT" rev-parse --verify "$REF^{commit}")" || die "unknown ref: $REF"
# A build not yet on main shows its commit after the version (0.1.0+eb94c108).
BUILD_COMMIT=""
git -C "$REPO_ROOT" merge-base --is-ancestor "$REVISION" origin/main 2>/dev/null ||
  BUILD_COMMIT="${REVISION:0:8}"
BUILD_NUMBER="$(git -C "$REPO_ROOT" rev-list --count "$REVISION")"

app_is_ours_or_free || die "$APP_DIR exists and is not our bundle (CFBundleIdentifier is not $APP_LABEL); move it away first"
link_is_ours_or_free || die "$LINK exists and is not our symlink to $BIN_DIR/breather; move it away first"

mkdir -p "$BIN_DIR" "$LOG_DIR" "$(dirname "$PLIST")" "$(dirname "$LINK")" "$(dirname "$APP_DIR")"
chmod 700 "$BREATHER_HOME"

STAGE=""
PLIST_TMP=""
APP_PLIST_TMP=""
APP_NEW=""
APP_OLD=""
BREATHERD_DOWN=0
cleanup() {
  rm -rf "$STAGE" "$PLIST_TMP" "$APP_PLIST_TMP" "$APP_NEW" "$APP_OLD" "$BREATHER_HOME/.claude-plugin.new" "$BREATHER_HOME/.claude-plugin.old" "$BIN_DIR/.breatherd.new" "$BIN_DIR/.breather.new"
}
# Leaving with breatherd stopped (any error under set -e, a die, Ctrl-C): start it from whatever plist
# is in place, the new one once moved in, else the old one, else the rendered one moved in now.
restore_breatherd() {
  [ "$BREATHERD_DOWN" = 1 ] || return 0
  BREATHERD_DOWN=0
  if [ ! -f "$PLIST" ] && [ -f "$PLIST_TMP" ]; then
    chmod 644 "$PLIST_TMP" && mv "$PLIST_TMP" "$PLIST"
  fi
  echo "install: leaving with $LABEL stopped; starting it again from $PLIST" >&2
  lctl bootstrap "$DOMAIN" "$PLIST" || echo "install: restarting $LABEL failed; run: launchctl bootstrap $DOMAIN $PLIST" >&2
}
trap 'restore_breatherd; cleanup' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
STAGE="$(mktemp -d "${TMPDIR:-/tmp}/breatherd-build.XXXXXX")"
PLIST_TMP="$(mktemp "$BREATHER_HOME/.plist.XXXXXX")"
APP_PLIST_TMP="$(mktemp "$BREATHER_HOME/.app-plist.XXXXXX")"
APP_NEW="$(mktemp -d "$(dirname "$APP_DIR")/.Breather.app.XXXXXX")"

git -C "$REPO_ROOT" cat-file -e "$REVISION:claude-plugin/.claude-plugin/marketplace.json" 2>/dev/null \
  || die "$REF has no claude-plugin; pass a ref that contains it"
git -C "$REPO_ROOT" archive "$REVISION" | tar -x -C "$STAGE"
[ -f "$STAGE/Cargo.toml" ] || die "$REF has no Cargo.toml"
[ -f "$STAGE/launchd/$LABEL.plist.template" ] || die "$REF has no launchd template"
[ -f "$STAGE/launchd/$APP_LABEL.plist.template" ] || die "$REF has no breather-app launchd template"
[ -f "$STAGE/app/Info.plist.template" ] || die "$REF has no app/Info.plist.template"
[ -f "$STAGE/claude-plugin/.claude-plugin/marketplace.json" ] || die "$REF has no claude-plugin"

(
  cd "$STAGE"
  # mise pins the toolchain from .mise.toml when present; otherwise the cargo on PATH is used.
  build() {
    if command -v mise >/dev/null 2>&1; then
      MISE_TRUSTED_CONFIG_PATHS="$STAGE" mise exec -- cargo build --release -j 4 "$@"
    else
      cargo build --release -j 4 "$@"
    fi
  }
  # breatherd alone, so features unified with GPUI never reach the daemon.
  build -p breatherd
  # The app shows this commit in its version line.
  export BREATHER_BUILD_COMMIT="$BUILD_COMMIT"
  build -p breather -p breather-app
)
[ -x "$STAGE/target/release/breatherd" ] || die "build produced no breatherd binary"
[ -x "$STAGE/target/release/breather" ] || die "build produced no breather binary"
[ -x "$STAGE/target/release/breather-app" ] || die "build produced no breather-app binary"

VERSION="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version *= *"\(.*\)"/\1/p' "$STAGE/Cargo.toml" | head -n 1)"
[ -n "$VERSION" ] || die "no workspace version in $REF Cargo.toml"

sed -e "s|__BIN__|$(sed_escape "$BIN_DIR/breatherd")|g" \
  -e "s|__HOME__|$(sed_escape "$HOME")|g" \
  -e "s|__LOG__|$(sed_escape "$LOG_FILE")|g" \
  "$STAGE/launchd/$LABEL.plist.template" >"$PLIST_TMP"
plutil -lint "$PLIST_TMP" >/dev/null || die "rendered plist is not valid"

sed -e "s|__BIN__|$(sed_escape "$APP_DIR/Contents/MacOS/breather-app")|g" \
  -e "s|__HOME__|$(sed_escape "$HOME")|g" \
  -e "s|__LOG__|$(sed_escape "$APP_LOG")|g" \
  "$STAGE/launchd/$APP_LABEL.plist.template" >"$APP_PLIST_TMP"
plutil -lint "$APP_PLIST_TMP" >/dev/null || die "rendered breather-app plist is not valid"

# Assemble and sign the bundle next to its destination so the final mv is a same-volume rename.
mkdir -p "$APP_NEW/Contents/MacOS"
cp "$STAGE/target/release/breather-app" "$APP_NEW/Contents/MacOS/breather-app"
chmod 755 "$APP_NEW/Contents/MacOS/breather-app"
mkdir -p "$APP_NEW/Contents/Resources"
cp "$STAGE/app/AppIcon.icns" "$APP_NEW/Contents/Resources/AppIcon.icns"
sed -e "s|__VERSION__|$(sed_escape "$VERSION")|g" \
  -e "s|__BUILD__|$BUILD_NUMBER|g" \
  "$STAGE/app/Info.plist.template" >"$APP_NEW/Contents/Info.plist"
plutil -lint "$APP_NEW/Contents/Info.plist" >/dev/null || die "rendered Info.plist is not valid"
chmod 755 "$APP_NEW"
codesign --force --sign - "$APP_NEW" || die "codesign failed"
codesign -v "$APP_NEW" || die "bundle signature is not valid"

# The build took minutes: whatever sits at $APP_DIR now is what the swap would delete.
# Both bundles are checked while the agents still run, so a refusal changes nothing.
app_is_ours_or_free || die "$APP_DIR changed during the build and is not our bundle; nothing was changed. Move it away first"
app_is_ours_or_free "$APP_DIR.old" || die "$APP_DIR.old is not our bundle; nothing was changed. Move it away first"

stop_agent "$APP_LABEL"
# Armed before the bootout: from here every exit brings breatherd back until the bootstrap below. The
# app agent stays down on a failure, since $APP_DIR may not be our bundle any more.
BREATHERD_DOWN=1
stop_agent "$LABEL" "$APP_LABEL"
fail_at sigint
APP_DOWN="$APP_LABEL is stopped; restart it with: launchctl bootstrap $DOMAIN $APP_PLIST"

# Copy then rename so a running binary is never overwritten in place.
for name in breatherd breather; do
  cp "$STAGE/target/release/$name" "$BIN_DIR/.$name.new"
  chmod 755 "$BIN_DIR/.$name.new"
  fail_at binary-mv
  mv -f "$BIN_DIR/.$name.new" "$BIN_DIR/$name"
done
ln -sfn "$BIN_DIR/breather" "$LINK"
case ":$PATH:" in
  *":$(dirname "$LINK"):"*) ;;
  *)
    echo "install: $(dirname "$LINK") is not on your PATH, so \`breather\` will not be found. Add it, then open a new terminal:" >&2
    echo "  echo 'export PATH=\"\$HOME/.local/bin:\$PATH\"' >> ~/.zshrc" >&2
    ;;
esac

# Staging dir, then rename, so the marketplace path is never half-written.
rm -rf "$BREATHER_HOME/.claude-plugin.new" "$BREATHER_HOME/.claude-plugin.old"
cp -R "$STAGE/claude-plugin" "$BREATHER_HOME/.claude-plugin.new"
[ ! -e "$BREATHER_HOME/claude-plugin" ] || mv "$BREATHER_HOME/claude-plugin" "$BREATHER_HOME/.claude-plugin.old"
mv "$BREATHER_HOME/.claude-plugin.new" "$BREATHER_HOME/claude-plugin"
rm -rf "$BREATHER_HOME/.claude-plugin.old"

# Swap the bundle in; mv cannot replace a directory, so the old one steps aside first.
# Checked again here, next to the rm -rf and the mv that would destroy a foreign bundle.
app_is_ours_or_free || die "$APP_DIR is not our bundle; nothing of it was changed. Move it away first ($APP_DOWN)"
app_is_ours_or_free "$APP_DIR.old" || die "$APP_DIR.old is not our bundle; nothing of it was changed. Move it away first ($APP_DOWN)"
rm -rf "$APP_DIR.old"
if [ -e "$APP_DIR" ]; then
  mv "$APP_DIR" "$APP_DIR.old"
  if ! mv "$APP_NEW" "$APP_DIR"; then
    mv "$APP_DIR.old" "$APP_DIR" || echo "install: previous bundle left at $APP_DIR.old" >&2
    die "could not install $APP_DIR ($APP_DOWN)"
  fi
  APP_OLD="$APP_DIR.old"
else
  mv "$APP_NEW" "$APP_DIR" || die "could not install $APP_DIR ($APP_DOWN)"
fi
APP_NEW=""

chmod 644 "$PLIST_TMP" "$APP_PLIST_TMP"
fail_at plist-mv
mv "$PLIST_TMP" "$PLIST"
mv "$APP_PLIST_TMP" "$APP_PLIST"

lctl bootstrap "$DOMAIN" "$PLIST" \
  || die "bootstrap failed; both agents are stopped. Retry: launchctl bootstrap $DOMAIN $PLIST; launchctl bootstrap $DOMAIN $APP_PLIST"
BREATHERD_DOWN=0
lctl bootstrap "$DOMAIN" "$APP_PLIST" \
  || die "app bootstrap failed ($LABEL is running). Retry: launchctl bootstrap $DOMAIN $APP_PLIST"
echo "installed Breather $VERSION${BUILD_COMMIT:++$BUILD_COMMIT} ($LABEL and $APP_LABEL) from $REF ${REVISION:0:12}"
echo "binaries: $BIN_DIR, client: $LINK, app: $APP_DIR, logs: $LOG_FILE, $APP_LOG"
echo "Claude plugin copied to $BREATHER_HOME/claude-plugin. To install it, run:"
echo "  claude plugin marketplace add $BREATHER_HOME/claude-plugin"
echo "  claude plugin install breather@breather-local"
echo "If it is already installed: claude plugin update breather@breather-local, then restart your sessions."

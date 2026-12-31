# shellcheck shell=bash
# Shared by package.sh and verify.sh. Source it after ../env.sh, which has `warn`.

# hdiutil attaches a device to create or mount an image, which fails now and then on CI runners
# ("Resource busy"), so it gets a few tries.
# Usage: hdiutil_retry <what> <hdiutil args…>; tries five times with growing pauses.
hdiutil_retry() {
  local what="$1" attempt
  shift
  for attempt in 1 2 3 4 5; do
    if hdiutil "$@"; then
      return 0
    fi
    [[ "$attempt" = 5 ]] && { echo "hdiutil $what failed 5 times" >&2; return 1; }
    # On stderr, so a caller that drops hdiutil's output still shows it.
    warn "hdiutil $what failed (attempt $attempt of 5); retrying in $((attempt * 10))s" >&2
    sleep $((attempt * 10))
  done
}

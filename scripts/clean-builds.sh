#!/usr/bin/env bash
# Lists the build output in every worktree of this repository, and removes what is no longer used.
# Usage: scripts/clean-builds.sh            list only
#        scripts/clean-builds.sh --delete   remove the output marked "old"
#
# Every worktree builds its own `target/`, which grows to 10 GB. "Old" means nothing in it was built
# for SHEDBELL_KEEP_HOURS (default: 24) and no program runs from it. Only directories git ignores
# are considered, so sources and uncommitted work are safe; what is removed comes back with the next
# build.
set -euo pipefail
cd "$(dirname "$0")/.."
KEEP_HOURS=${SHEDBELL_KEEP_HOURS:-24}
case ${1:-} in
  "") delete=0 ;;
  --delete) delete=1 ;;
  *) sed -n '2,9s/^# \{0,1\}//p' "$0" >&2; exit 2 ;;
esac

running=$(ps -Ao args)

# Building touches one of these: cargo's locks and fingerprints, Xcode's logs and products.
in_use() {
  grep -qF "$1/" <<<"$running" && return
  [ -n "$(find "$1" -maxdepth 4 -mmin "-$((KEEP_HOURS * 60))" -print -quit 2>/dev/null)" ]
}

old_kb=0
while IFS= read -r tree; do
  for output in target apps/ios/build apps/mac/build; do
    dir="$tree/$output"
    [ -d "$dir" ] && [ ! -L "$dir" ] || continue
    git -C "$tree" check-ignore -q "$output/" || continue
    # Another worktree may live inside (say, target/wt/…): never remove that with the output.
    if git worktree list --porcelain | grep -qF "worktree $dir/"; then
      echo "Skipping $dir: it contains a worktree." >&2
      continue
    fi
    kb=$(du -skx "$dir" 2>/dev/null | cut -f1 || true)
    if in_use "$dir"; then
      state=in-use
    else
      state=old
      old_kb=$((old_kb + kb))
      [ "$delete" = 0 ] || { rm -rf "$dir"; state=removed; }
    fi
    printf '%8d MB  %-8s %s\n' $((kb / 1024)) "$state" "$dir"
  done
done < <(git worktree list --porcelain | sed -n 's/^worktree //p')

if [ "$delete" = 1 ]; then
  echo "Removed $((old_kb / 1024)) MB."
else
  echo "$((old_kb / 1024)) MB are old. Remove them with: scripts/clean-builds.sh --delete"
fi

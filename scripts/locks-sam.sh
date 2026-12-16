#!/usr/bin/env bash
# Coordination lock register for multi-worktree lanes.
#
# Why this exists: several lanes edit one repository from separate git worktrees at the same time. Worktrees share
# an object store but each has its own working directory, so nothing in git tells lane A that lane B is rewriting
# the file A is about to edit. Two failures this session came from exactly that: a lane reported fixing citations
# in a file the coordinator was editing at the same moment, and a report cited line numbers that existed only in
# the reporting lane's own uncommitted copy, resolving to different text in every other tree. Neither is a diligence
# failure and no post-hoc content gate can detect either, because by the time a gate runs the state is gone.
#
# The state is made durable here, in the git COMMON directory, which every worktree of this repo can see.
#
# Rules, which are the point of the tool rather than commentary on it:
#   1. One file per worker at a time. `acquire` enforces this and refuses a second claim.
#   2. Acquire before editing a tracked file. Refused if another lane claims it, and also refused if another
#      worktree merely has it dirty unclaimed, because the unannounced collision is the one that actually happened.
#      If denied: wait, pull again, retry. Do not hand-merge and do not work around a denial by editing a copy.
#   3. Edits are sequenced, not batched: change one file, commit it, `land` it, and only then take the next file.
#      A sweep that rewrites many files in one pass makes every other lane's line numbers stale by construction.
#   4. Every status report pastes the literal `LOCKED: <path>` line that acquire itself prints, plus its board row.
#   5. `land` releases the claim and records the commit; `sync` records what a lane pulled. Staleness becomes a
#      measured number instead of an assertion that a lane rebased onto current master.
#
# THE CYCLE, which is the whole protocol and nothing more complicated is required (the user's formulation):
#   1. pull            git pull, then `scripts/locks-sam.sh sync`      never start work from a stale base
#   2. work ONE file   `scripts/locks-sam.sh acquire <path>` first     if denied, wait; do not work around it
#   3. commit it       `scripts/locks-sam.sh land <path>`              releases the claim, records the commit
#   4. notify          message the coordinator with the literal LOCKED: line and your board row
#   then pull again and repeat. That is the cycle of life.
#
# Usage:
#   scripts/locks-sam.sh list
#   scripts/locks-sam.sh acquire <path> [note]
#   scripts/locks-sam.sh release [<path>]
#   scripts/locks-sam.sh land <path> [--sweep "<why it cannot be split>"]
#   scripts/locks-sam.sh sync [ref]
#   scripts/locks-sam.sh check <path>
#   scripts/locks-sam.sh conflicts
#   scripts/locks-sam.sh board
#   scripts/locks-sam.sh log
#
# Owner identity is the worktree directory name, derived automatically, so a claim, a dirty set, and a board row
# always refer to the same thing and cannot drift apart. Override with OWNER=<name> only deliberately.
#
# This is an advisory register, not a kernel lock. It is enough because the failure being prevented is agents
# editing blind rather than processes racing, and because run-gates pastes the conflict count, so a violation
# surfaces in the same literal line a lane must paste to be believed.
set -u

[ $# -ge 1 ] || { sed -n '22,34p' "$0"; exit 2; }
cmd=$1; shift

common=$(git rev-parse --git-common-dir 2>/dev/null) || { echo "locks: not a git repository" >&2; exit 2; }
case $common in /*) ;; *) common=$(pwd)/$common ;; esac
DIR=$common/fiblocks-sam
TABLE=$DIR/table.tsv
HIST=$DIR/history.log
MU=$DIR/.mutex
mkdir -p "$DIR"; touch "$TABLE" "$HIST"

top=$(git rev-parse --show-toplevel 2>/dev/null || echo "?")
OWNER=${OWNER:-$(basename "$top")}

now() { date -u +%Y-%m-%dT%H:%M:%SZ; }
short() { git rev-parse --short "$1" 2>/dev/null || echo "??"; }

with_mutex() {
  local i=0
  while ! mkdir "$MU" 2>/dev/null; do
    i=$((i + 1))
    if [ "$i" -gt 500 ]; then echo "locks: mutex held too long, refusing to spin" >&2; return 1; fi
    sleep 0.02
  done
  trap 'rmdir "$MU" 2>/dev/null' RETURN INT TERM
  "$@"
}

worktrees() { git worktree list --porcelain 2>/dev/null | awk '/^worktree /{print $2}'; }

dirty_in() { git -C "$1" status --porcelain 2>/dev/null | awk '$1!="??"{print $2}'; }

# Which other lane has this file dirty right now, claim or no claim. This is the check that catches the real
# accident: two lanes editing the same path where neither thought to announce it.
other_dirty() {
  local p=$1 wt n
  for wt in $(worktrees); do
    n=$(basename "$wt")
    [ "$n" = "$OWNER" ] && continue
    if dirty_in "$wt" | grep -qxF "$p"; then echo "$n"; return 0; fi
  done
  return 1
}

do_list() {
  if [ ! -s "$TABLE" ]; then echo "locks: no claims held"; return 0; fi
  printf '%-20s %-46s %-21s %s\n' OWNER PATH SINCE NOTE
  awk -F'\t' '{printf "%-20s %-46s %-21s %s\n", $1, $2, $3, $4}' "$TABLE"
  # owner= used to be $OWNER, the lane RUNNING this command, which read as "rs-fibmalloc-sam holds the only
  # claim" while the row above it said the claim belonged to arena-impl-sam. A coordinator reading the board to
  # decide what is safe to touch must not get an answer that silently credits every claim to itself.
  local owners; owners=$(awk -F'\t' '{print $1}' "$TABLE" | sort -u | paste -sd, -)
  printf 'claims=%s holders=%s you=%s\n' "$(awk 'END{print NR}' "$TABLE")" "$owners" "$OWNER"
}

do_acquire() {
  local path=${1:-} note=${2:-}
  [ -n "$path" ] || { echo "locks acquire: need <path>" >&2; return 2; }
  local held other dirtyby
  held=$(awk -F'\t' -v o="$OWNER" '$1==o{print $2}' "$TABLE")
  if [ -n "$held" ]; then
    if [ "$held" != "$path" ]; then
      echo "locks: DENIED - $OWNER already claims $held" >&2
      echo "  one file per worker. Finish it, run 'land $held', then acquire $path." >&2
      return 4
    fi
    echo "locks: $OWNER already holds $path"
    return 0
  fi
  other=$(awk -F'\t' -v p="$path" '$2==p{print $1}' "$TABLE")
  if [ -n "$other" ]; then echo "locks: DENIED - $path claimed by $other. Wait for it to land, then pull." >&2; return 3; fi
  # a claim is voluntary; a dirty file in another worktree is a fact. Check the fact too.
  if dirtyby=$(other_dirty "$path"); then
    echo "locks: DENIED - $path is dirty in $dirtyby right now, though unclaimed" >&2
    echo "  ask $dirtyby to commit or discard before touching it, so the two edits cannot overwrite each other." >&2
    return 3
  fi
  printf '%s\t%s\t%s\t%s\n' "$OWNER" "$path" "$(now)" "$note" >> "$TABLE"
  printf '%s\tACQUIRE\t%s\t%s\t%s\n' "$(now)" "$OWNER" "$path" "$note" >> "$HIST"
  echo "locks: $OWNER acquired $path"
  echo "LOCKED: $path"
}

do_release() {
  local path=${1:-} tmp=$DIR/table.tmp.$$ removed
  if [ -n "$path" ]; then
    awk -F'\t' -v o="$OWNER" -v p="$path" '!($1==o && $2==p)' "$TABLE" > "$tmp"
  else
    awk -F'\t' -v o="$OWNER" '$1!=o' "$TABLE" > "$tmp"
  fi
  removed=$(( $(grep -c . "$TABLE" || true) - $(grep -c . "$tmp" || true) ))
  mv "$tmp" "$TABLE"
  printf '%s\tRELEASE\t%s\t%s\tremoved=%s\n' "$(now)" "$OWNER" "${path:-ALL}" "$removed" >> "$HIST"
  echo "locks: $OWNER released $removed claim(s)"
}

# number of files a commit touches, counted from its own diff so a merge does not inflate it
commit_files() { git show --pretty=format: --name-only "$1" 2>/dev/null | grep -cv '^$' || echo 0; }

do_land() {
  local path="" reason=""
  while [ $# -gt 0 ]; do
    case "$1" in
      --sweep) [ $# -ge 2 ] || { echo "locks land: --sweep needs a quoted reason" >&2; return 2; }; reason=$2; shift 2 ;;
      *) [ -z "$path" ] && path=$1; shift ;;
    esac
  done
  [ -n "$path" ] || { echo "locks land: need <path>" >&2; return 2; }

  # THE ACTUAL ENFORCEMENT. A claim only serialises lanes that claim; it does nothing about the size of a
  # commit, and commit size is what the user kept having to shout about. So land refuses to release a claim
  # over a wide commit. Measured distribution on this repo's history: 1 file is the mode, 2-3 is a normal
  # feature+test+doc unit, and the only commits at 4+ files are the two the user called sweeping. So 3 is
  # the ceiling and 4 is a sweep. An override exists because a rename refactor is legitimately wide, but it
  # requires a reason and the reason goes into history, so an override is auditable rather than silent.
  local rev; rev=$(git rev-parse HEAD 2>/dev/null || echo unknown)
  local files; files=$(commit_files "$rev")
  if [ "$files" -gt 3 ] && [ -z "$reason" ]; then
    echo "locks: REFUSED - HEAD $(short "$rev") touches $files files, over the 3-file sweep ceiling." >&2
    echo "  DENY MASSIVE SWEEPING CHANGES. Split it, or land one file per cycle:" >&2
    for f in $(git show --pretty=format: --name-only "$rev" 2>/dev/null | grep -v '^$'); do echo "    $f" >&2; done
    echo "  If a wide commit is genuinely right here, re-run with: land $path --sweep \"<why it cannot split>\"" >&2
    echo "  The claim stays held either way; refusing to land is the point." >&2
    return 5
  fi
  local tag=""
  [ -n "$reason" ] && tag="  SWEEP-OVERRIDE($files files): $reason"
  do_release "$path" >/dev/null
  printf '%s\tLAND\t%s\t%s\t%s\tfiles=%s%s\n' "$(now)" "$OWNER" "$path" "$rev" "$files" "$tag" >> "$HIST"
  if [ -n "$reason" ]; then
    echo "locks: $OWNER landed $path at $(short "$rev") WITH SWEEP OVERRIDE, $files files: $reason"
    echo "  recorded in history so the next reviewer can ask why." >&2
  else
    echo "locks: $OWNER landed $path at $(short "$rev") ($files file in commit) - other lanes may now pull and continue"
  fi
}

do_sync() {
  local ref=${1:-origin/master} rev; rev=$(git rev-parse "$ref" 2>/dev/null || echo unknown)
  printf '%s\tSYNC\t%s\t-\t%s\n' "$(now)" "$OWNER" "$rev" >> "$HIST"
  echo "locks: $OWNER synced to $(short "$rev")"
}

do_check() {
  local path=${1:-} other dirtyby
  [ -n "$path" ] || { echo "locks check: need <path>" >&2; return 2; }
  other=$(awk -F'\t' -v p="$path" -v s="$OWNER" '$2==p && $1!=s{print $1}' "$TABLE")
  [ -n "$other" ] && { echo "locks: $path claimed by $other" >&2; return 3; }
  if dirtyby=$(other_dirty "$path"); then echo "locks: $path dirty in $dirtyby" >&2; return 3; fi
  echo "locks: $path free for $OWNER"
}

do_conflicts() {
  local c=0 detail="" f other
  while IFS= read -r f; do
    [ -n "$f" ] || continue
    other=$(awk -F'\t' -v p="$f" -v s="$OWNER" '$2==p && $1!=s{print $1}' "$TABLE")
    [ -z "$other" ] && other=$(dirty_in_other_self "$f" || true)
    [ -n "$other" ] && { c=$((c + 1)); detail="$detail $f($other)"; }
  done < <(dirty_in "$top")
  printf 'locks: owner=%s dirty=%s foreign_conflicts=%s%s\n' "$OWNER" \
    "$(awk 'END{print NR}' <(dirty_in "$top"))" "$c" "${detail:+ ->$detail}"
  [ "$c" -eq 0 ]
}

# same file dirty in another worktree, ignoring claims entirely
dirty_in_other_self() { other_dirty "$1"; }

do_board() {
  local master behind n dirty claims note col sync stale stale_total=0
  stale_total=0
  master=$(git rev-parse "${SYNC_REF:-origin/master}" 2>/dev/null || echo "")
  printf '%-20s %-24s %-10s %-7s %s\n' WORKTREE BRANCH HEAD BEHIND STATE
  while read -r wt; do
    [ -n "$wt" ] || continue
    n=$(basename "$wt")
    behind="?"; [ -n "$master" ] && behind=$(git -C "$wt" rev-list --count "$(git -C "$wt" rev-parse HEAD)..$master" 2>/dev/null || echo "?")
    dirty=$(dirty_in "$wt" | tr '\n' ' ')
    claims=$(awk -F'\t' -v o="$n" '$1==o{printf "%s ", $2}' "$TABLE")
    note=""
    [ -n "$claims" ] && note="claim:[$claims]"
    [ -n "$dirty" ] && note="$note dirty:[$dirty]"
    stale=0
    if [ "$behind" != "0" ] && [ "$behind" != "?" ]; then note="$note STALE-by-$behind"; stale=1; fi
    stale_total=$((stale_total + stale))
    printf '%-20s %-24s %-10s %-7s %s\n' "$n" \
      "$(git -C "$wt" symbolic-ref --short -q HEAD 2>/dev/null || echo detached)" "$(git -C "$wt" rev-parse --short HEAD 2>/dev/null)" "$behind" "$note"
  done <<< "$(worktrees)"
  col=0
  while IFS="$(printf '\t')" read -r o p; do
    [ -n "$p" ] || continue
    for wt in $(worktrees); do
      n=$(basename "$wt"); [ "$n" = "$o" ] && continue
      dirty_in "$wt" | grep -qxF "$p" && { echo "COLLISION: $p claimed by $o, dirty in $n"; col=$((col + 1)); }
    done
  done < "$TABLE"
  # Unclaimed collisions are the more dangerous case: claims depend on lanes behaving, two lanes editing the same
  # path does not. Any path dirty in more than one worktree at once is reported, announced or not, because that is
  # the blind-overlap accident a content gate can never see after the fact.
  collfile=$DIR/.collisions.$$
  for wt in $(worktrees); do dirty_in "$wt" | sed "s#^#$(basename "$wt")\t#"; done | sort > "$collfile"
  # a path is collided when it is dirty in more than one worktree. Key on the PATH (field 2), not the owner
  # (field 1) - keying on field 1 would flag any single lane that happens to have two files dirty. Count through a
  # temp file, not a pipe: a trailing `| { read c; ... }` runs in a subshell and the increment would be lost.
  awk -F'\t' '{owners[$2]=owners[$2]" "$1; n[$2]++} END{for (p in n) if (n[p]>1) printf "UNCLAIMED-COLLISION: %s dirty in%s\n", p, owners[p]}' "$collfile" > "$collfile.report"
  cat "$collfile.report"
  col=$((col + $(awk 'END{print NR}' "$collfile.report")))
  rm -f "$collfile" "$collfile.report"
  sync=$(awk -F'\t' '$2=="SYNC"{last[$3]=$5} END{for (k in last) printf "%s=%s ", k, last[k]}' "$HIST")
  printf 'claims=%s collisions=%s stale_lanes=%s last-sync: %s\n' "$(awk 'END{print NR}' "$TABLE")" "$col" "$stale_total" "${sync:-none}"
  [ "$col" -eq 0 ]
}

case $cmd in
  list) with_mutex do_list ;;
  acquire) with_mutex do_acquire "$@" ;;
  release) with_mutex do_release "$@" ;;
  land) with_mutex do_land "$@" ;;
  sync) with_mutex do_sync "$@" ;;
  check) with_mutex do_check "$@" ;;
  conflicts) with_mutex do_conflicts ;;
  board) with_mutex do_board ;;
  log) [ -s "$HIST" ] && tail -n "${LINES:-60}" "$HIST" || echo "locks: no history yet" ;;
  whoami) echo "$OWNER" ;;
  *) echo "locks: unknown command '$cmd'" >&2; exit 2 ;;
esac

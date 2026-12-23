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
#   1. ONE BALL. Only one lane may hold claims at a time, and that lane holds the right to edit a SET of files
#      rather than a single file. `acquire` enforces both halves: denied while another lane holds the ball, and
#      capped at SET_MAX rows for the holder. The old rule was one file per worker, which made a change whose
#      code, gate test, and prose all move together impossible to hold honestly: the lane either sat idle waiting
#      to land a file it had already written, or edited the next file unclaimed, which is the failure the board
#      exists to catch. Two bounds are recorded, SET_MAX on the claim count and LAND_MAX_FILES on the commit
#      (rule 3 and `land`), both 1000 by the user's instruction. Neither is there to keep a set small: what is
#      being prevented is a wide sweep that happens without a stated reason.
#   2. Acquire before editing a tracked file. Refused while another lane holds the ball, and also refused if another
#      worktree merely has the file dirty unclaimed, because the unannounced collision is the one that actually
#      happened. If denied: wait, pull again, retry. Do not hand-merge and do not work around a denial by editing
#      a copy.
#   3. Edits are sequenced, not batched: take the ball, change the files that belong to one unit, commit them
#      within the ceiling, `land` each, and hand the ball back. A sweep that rewrites many files in one pass makes
#      every other lane's line numbers stale by construction, so it needs a lease (rule 6) or `land --sweep`.
#   4. Every status report pastes the literal `LOCKED: <path>` line that acquire itself prints, plus its board row.
#   5. `land` releases the claim and records the commit; `sync` records what a lane pulled. Staleness becomes a
#      measured number instead of an assertion that a lane rebased onto current master.
#   6. A wide change is possible but only COORDINATED: `lease <minutes> "<why>"` asks every other lane to drain
#      first and is refused until they have, then expires on its own. `land` refuses a commit over
#      LAND_MAX_FILES (default 1000, and an env override is capped at the same 1000) unless a live lease is held
#      or a --sweep reason is given, so a sweep cannot be silent. What the rule enforces is the stated reason.
#
# THE BALL, which is the whole protocol and nothing more complicated is required (the user's formulation):
#   1. pull            git pull, then `scripts/locks-sam.sh sync`      never start work from a stale base
#   2. hold the ball   `scripts/locks-sam.sh acquire <path>` first     you are the ONLY holder; a second path is
#      added with another acquire, so a set is legal. If denied, wait; do not work around it
#   3. commit them     `scripts/locks-sam.sh land <path>`              releases that file, records the commit
#   4. notify          message the coordinator with the literal LOCKED: line and your board row
#   then pull again and repeat. When your last file lands the ball is back in play.
#
# Usage:
#   scripts/locks-sam.sh list
#   scripts/locks-sam.sh acquire <path> [note]
#   scripts/locks-sam.sh release [<path>]         # no path returns the whole set and the ball
#   scripts/locks-sam.sh land <path> [--sweep "<why it cannot be split>"]
#   scripts/locks-sam.sh lease <minutes> "<why it must be wide>"   # halt everyone else, then sweep
#   scripts/locks-sam.sh unlease
#   scripts/locks-sam.sh lease                  # show the live lease, if any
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

# No arguments: print the usage block. Found by marker rather than by line range, because the range was hardcoded
# as `sed -n '22,34p'` and any edit to the rules above it silently made the help text print prose instead.
[ $# -ge 1 ] || { awk '/^# Usage:$/{f=1} f&&/^#$/{exit} f' "$0"; exit 2; }
cmd=$1; shift

common=$(git rev-parse --git-common-dir 2>/dev/null) || { echo "locks: not a git repository" >&2; exit 2; }
case $common in /*) ;; *) common=$(pwd)/$common ;; esac
DIR=$common/fiblocks-sam
TABLE=$DIR/table.tsv
HIST=$DIR/history.log
MU=$DIR/.mutex
mkdir -p "$DIR"; touch "$TABLE" "$HIST"

top=$(git rev-parse --show-toplevel 2>/dev/null || echo "?")
# IDENTITY IS THE AGENT, NOT THE CHECKOUT. Under one shared tree every lane resolved OWNER to
# basename "$top", so two agents claiming the same path BOTH got exit 0 and the register showed a single
# row: the one-file rule and cross-claim denial were inert exactly when they mattered. In the old topology
# basename distinguished lanes; retiring the worktrees silently removed a property the script depended on.
# Taken from JCODE_SESSION_ID, shortened when it has the jcode shape (session_chicken_1797.. -> chicken) so the
# board stays readable, and used VERBATIM for any other id. That verbatim branch is not cosmetic: a harness or a
# non-jcode caller passes ids like agent-one, and deriving only from the session shape returns empty for those,
# so every agent would collapse back onto basename and the register would go blind again. basename is the last
# resort, used only when there is no session id at all, which keeps a plain shell usable.
_SID=${JCODE_SESSION_ID:-}
_SHORT=$(printf '%s' "$_SID" | awk -F_ '$1=="session" && $2!="" {print $2}')
OWNER=${OWNER:-${_SHORT:-${_SID:-$(basename "$top")}}}

now() { date -u +%Y-%m-%dT%H:%M:%SZ; }
short() { git rev-parse --short "$1" 2>/dev/null || echo "??"; }

# The sweep lease (the user's second approach): a lane that genuinely must change many files at once asks the
# register to halt everyone else, and holds that halt for a short, self-expiring window. Two properties matter.
# It is REFUSED until every other lane is measurably drained, so the wide change lands on a quiet tree instead of
# racing other lanes the way lesson 26's collision did. And it EXPIRES, because a lane that crashes or forgets to
# unlease must not wedge the whole swarm - a lock with no timeout turns one dead worker into a stalled team.
LEASE=$DIR/lease.tsv
LEASE_MAX_MIN=10

# Bounds, both overridable by env, both clamped, both validated because they feed `[ -gt ]` and a non-numeric
# value would make the comparison throw rather than decide. Both ceilings are 1000, the number the user gave for
# the file claim, and it is written ONCE per bound: the default and the clamp are the same 1000 so no smaller cap
# sits behind the stated value. An env override still works and is still clamped, but its ceiling is 1000, so an
# override can only ever lower a bound or state the same number, never raise it past what is written here.
board_num() { # board_num <value> <default> <max> -> an integer in [0, max], never a failing comparison
  local v=${1:-} def=${2:-0} max=${3:-0}
  # Reject empty and non-digit outright. A junk value here would not merely be wrong, it would be inert: `[ -gt ]`
  # exits non-zero on a parse error, so an unparsable bound reads as "not over the limit" and silently disables
  # the guard it belongs to. Guards must fail closed.
  case $v in '' | *[!0-9]*) printf '%s' "$def"; return 0 ;; esac
  # Strip leading zeros by hand rather than by arithmetic or extglob, because the digit-count test below is what
  # keeps a huge literal out of `[ -gt ]`, and `000...01000` is a padded way to write the 1000 bound. Without this
  # a padded value would look longer than max and clamp upward, which fails open on the commit ceiling.
  while [ ${#v} -gt 1 ] && [ "${v#0}" != "$v" ]; do v=${v#0}; done
  # Compared by digit count first, so no numeric parse happens on an unbounded literal: a 20-digit value makes
  # `[ -gt ]` fail outright, which is the same silent-disable as junk. Once the lengths are equal the value is
  # within max's own magnitude, so arithmetic there is safe and exact (locale ordering would not be). This holds
  # for a four-digit bound unchanged: `${#max}` is 4, so 1001 clamps by length and 1000 passes by value.
  if [ ${#v} -gt ${#max} ]; then
    printf '%s' "$max"
  elif [ "$v" -gt "$max" ]; then
    printf '%s' "$max"
  else
    printf '%s' "$v"
  fi
}
# How many files the ball-holder may claim at once. This keeps the ball moving rather than capping the work: one
# holder means no collision whatever the set size, so the count only stops a lane squatting on files while others
# wait. Same value as the commit ceiling, so a whole claimed set fits in one commit.
SET_MAX=$(board_num "${FIBMALLOC_LOCKS_SET_MAX:-}" 1000 1000)
# How wide a commit may be before `land` demands a stated reason. Past 1000 files the change is a sweep and has to
# say so in history, which is what this rule enforces: the reason, not the size.
LAND_MAX_FILES=$(board_num "${FIBMALLOC_LOCKS_LAND_MAX:-}" 1000 1000)

lease_live() {
  # live lease as "owner<TAB>expires_epoch<TAB>reason", or non-zero if none; purges an expired one as a side effect
  [ -s "$LEASE" ] || return 1
  local o e r; IFS="$(printf '\t')" read -r o e r < "$LEASE" || true
  [ -n "$o" ] || return 1
  if [ "$(date -u +%s)" -lt "$e" ]; then printf '%s\t%s\t%s\n' "$o" "$e" "$r"; return 0; fi
  printf '%s\tEXPIRE\t%s\t-\t%s\n' "$(now)" "$o" "$r" >> "$HIST"
  rm -f "$LEASE"; return 1
}

with_mutex() {
  # The mutex is a mkdir lock with a RETURN/INT/TERM cleanup trap, which covers every normal and signalled
  # exit - but NOT SIGKILL, and not a shell torn down with the trap still armed. My own backgrounded test run
  # did exactly that and left .mutex behind, which then blocked EVERY locks call for the next two minutes with
  # "mutex held too long". A lock with no timeout turns one dead worker into a stalled team: the same flaw I
  # only just wrote a sentence about for the lease, present in the mutex the whole time and hit for real.
  # No legitimate held section takes 30 seconds, so an older dir is provably abandoned and gets taken.
  local i=0 nowts age
  while ! mkdir "$MU" 2>/dev/null; do
    nowts=$(date -u +%s)
    age=$(( nowts - $(stat -c %Y "$MU" 2>/dev/null || echo "$nowts") ))
    if [ "$age" -gt 30 ]; then
      rmdir "$MU" 2>/dev/null && printf '%s\tSTEAL-STALE-MUTEX\t%s\t-\tage=%ss\n' "$(now)" "$OWNER" "$age" >> "$HIST"
      continue
    fi
    i=$((i + 1))
    if [ "$i" -gt 1500 ]; then echo "locks: mutex held too long (waited 30s, .mutex age=${age}s), refusing to spin" >&2; return 1; fi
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
    [ "$wt" = "$top" ] && continue
    n=$(basename "$wt")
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
  # The ball is one lane, so say who has it. Naming only the count made a second lane read `claims=2` and have to
  # work out by hand whether it was allowed to touch anything.
  printf 'claims=%s ball=%s you=%s set_max=%s\n' "$(awk 'END{print NR}' "$TABLE")" "$owners" "$OWNER" "$SET_MAX"
}

do_acquire() {
  local path=${1:-} note=${2:-}
  [ -n "$path" ] || { echo "locks acquire: need <path>" >&2; return 2; }
  local held other dirtyby lease_o lease_e lease_r sweeping=0 n
  if lease_live > "$DIR/.lease.$$" 2>/dev/null && [ -s "$DIR/.lease.$$" ]; then
    IFS="$(printf '\t')" read -r lease_o lease_e lease_r < "$DIR/.lease.$$"
    if [ "$lease_o" != "$OWNER" ]; then
      echo "locks: DENIED - $lease_o holds a sweep lease until $(date -u -d "@${lease_e}" +%H:%M:%SZ): $lease_r" >&2
      echo "  wait for it to expire or be released, then pull. Do not edit during another lane's sweep." >&2
      rm -f "$DIR/.lease.$$"; return 3
    fi
    sweeping=1
  fi
  rm -f "$DIR/.lease.$$"
  # THE BALL. Only one lane may hold claims at a time, so any foreign row denies. This is the same check the old
  # code needed, widened from "is my path taken" to "is the ball taken", because a second lane claiming a second
  # file is the collision even when no path matches yet: two lanes editing one tree with no announcement is
  # exactly the failure this register exists to prevent.
  #
  # A lease holder is exempt from the ball check, but not from the per-path check. Granting a lease already proved
  # every other lane drained, so a foreign row that appears mid-sweep is new information, and refusing the holder's
  # own next file would let a late claimer wedge the very sweep that exists to halt them. Hence: ball for ordinary
  # lanes, exact path for the lease holder.
  if [ "$sweeping" -eq 0 ]; then
    other=$(awk -F'\t' -v o="$OWNER" '$1!=o {print $1; exit}' "$TABLE")
    if [ -n "$other" ]; then
      echo "locks: DENIED - $other holds the ball. Wait for it to land, then pull." >&2; return 3
    fi
  else
    other=$(awk -F'\t' -v p="$path" -v o="$OWNER" '$2==p && $1!=o {print $1; exit}' "$TABLE")
    if [ -n "$other" ]; then
      echo "locks: DENIED - $path claimed by $other even under $OWNER's lease" >&2; return 3
    fi
  fi
  # The holder may extend to a SET, up to SET_MAX, but not beyond: past that the set is a sweep and a sweep has to
  # halt everyone with a lease rather than just look like a lot of claims.
  held=$(awk -F'\t' -v o="$OWNER" '$1==o{print $2}' "$TABLE")
  if [ -n "$held" ] && [ "$sweeping" -eq 0 ]; then
    n=$(printf '%s\n' "$held" | grep -c .)
    if printf '%s\n' "$held" | grep -qxF "$path"; then
      echo "locks: $OWNER already holds $path"
      return 0
    fi
    if [ "$n" -ge "$SET_MAX" ]; then
      echo "locks: DENIED - $OWNER holds $n of $SET_MAX claims, the set is full" >&2
      echo "  land what you have (each land frees one) or take a lease if this is really one wide change:" >&2
      echo "    scripts/locks-sam.sh lease <minutes> \"<why it must be wide>\""
      for f in $held; do echo "    held: $f" >&2; done
      return 4
    fi
  fi
  # a claim is voluntary; a dirty file in another worktree is a fact. Check the fact too.
  # SHARED-TREE CASE. other_dirty skips this checkout, which was harmless while one checkout meant one
  # lane. With every agent in one tree that skip hides the exact collision it exists to catch: an
  # unannounced edit by another agent is indistinguishable from my own, so dirt here that I do not
  # already claim is refused rather than silently inherited. Owning a claim on the path is the proof it
  # is mine, which is why the check is gated on it and not applied blindly.
  #
  # Two exemptions, both found by testing rather than by thinking:
  #   sweeping  - a lease holder is BY DEFINITION about to touch many unclaimed files, so applying this
  #               guard to it defeats the lease entirely. chicken hit this first and named it; without the
  #               flag the holder is DENIED on its own sweep, which is the guard attacking the thing it
  #               exists to protect.
  #   own claim - re-acquiring a path you already hold while it is dirty must stay legal, or the cycle
  #               breaks mid-edit. Hence a negative LOOKUP for my claim on this path, not a test for
  #               holding no claims at all.
  if [ "$sweeping" -eq 0 ] && [ -n "$(git -C "$top" status --porcelain -- "$path" 2>/dev/null)" ]; then
    if ! awk -F'\t' -v o="$OWNER" -v p="$path" '$1==o && $2==p{f=1} END{exit !f}' "$TABLE"; then
      if [ "${3:-}" != "--adopt" ]; then
        echo "locks: DENIED - $path is dirty in the SHARED tree and you do not hold its claim" >&2
        echo "  one tree means uncommitted edits carry no owner. Acquiring as-is would sweep someone" >&2
        echo "  else's work into your commit, and 'git checkout' would destroy it. Decide which it is:" >&2
        echo "    yours -> scripts/locks-sam.sh acquire $path \"you edited it\" --adopt" >&2
        echo "    not yours -> find the ball-holder and let them land it. Do not discard it yourself." >&2
        return 3
      fi
      printf '%s\tADOPT\t%s\t%s\tshared-tree dirt declared mine\n' "$(now)" "$OWNER" "$path" >> "$HIST"
      echo "locks: $OWNER adopted pre-existing shared-tree dirt on $path (recorded in history)" >&2
    fi
  fi
  if dirtyby=$(other_dirty "$path"); then
    echo "locks: DENIED - $path is dirty in $dirtyby right now, though unclaimed" >&2
    echo "  ask $dirtyby to commit or discard before touching it, so the two edits cannot overwrite each other." >&2
    return 3
  fi
  printf '%s\t%s\t%s\t%s\t%s\n' "$OWNER" "$path" "$(now)" "$note" "$top" >> "$TABLE"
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

  # THE ACTUAL ENFORCEMENT. A claim only serialises lanes that claim; it does nothing about the size of a commit,
  # so `land` refuses to release a claim over a commit wider than LAND_MAX_FILES without a reason. The ceiling is
  # 1000 files by the user's instruction, the same value as SET_MAX, so no claimed set can be too wide to land.
  # What the rule enforces is the auditability rather than the size: past the ceiling a commit still needs `--sweep
  # "<reason>"` or a live lease, and the reason is written to history, so an override is recorded, not silent.
  # WHICH COMMIT GETS NAMED. This was HEAD, which made landing impossible in the ordinary case of committing
  # several groups and landing them in order: only the newest commit could be landed, so a lane that committed A
  # then B could land B but was REFUSED for A, and had to `release` A instead. That drops the ledger entry for work
  # that genuinely landed, which is worse than untidy - the board then shows a claim abandoned with no commit
  # behind it, the exact state `land` exists to distinguish. Named instead is the last commit that touched the
  # path. Attribution still means what it says, and the version claim stays sound: `rev` is the last toucher, the
  # cleanliness check below proves the path equals HEAD, and nothing between `rev` and HEAD touched the path, so
  # the path equals `rev` too. Hit twice in one session, on mutate.rs and on AGENTS.md.
  local rev; rev=$(git log -1 --format=%H -- "$path" 2>/dev/null)
  [ -n "$rev" ] || rev=$(git rev-parse HEAD 2>/dev/null || echo unknown)
  # ATTRIBUTION. land used to record whatever HEAD happened to be, so a lane could batch-commit a set of files and
  # then land them one at a time, each land stamping the same wide commit, producing a ledger that looks sequenced
  # and proves nothing. A land is only meaningful if the commit it names actually contains the path being released.
  # Note what the fix does NOT restore: stamping one wide commit for a whole set still passes this check, because
  # the commit really does contain each path. What is left to discourage that is the width ceiling below, and state
  # the limit honestly: at LAND_MAX_FILES of 1000 a set anyone would plausibly claim fits under it, so the ceiling
  # only bites on an enormous commit. Within it, the ball is what serialises lanes, not the file count.
  if ! git show --pretty=format: --name-only "$rev" 2>/dev/null | grep -qxF "$path"; then
    echo "locks: REFUSED - $(short "$rev") does not touch $path, so landing it would record a false sequence." >&2
    echo "  Either commit $path first, or if it genuinely needed no change, use 'release $path'." >&2
    return 6
  fi
  # CLEANLINESS. Touching HEAD is necessary but not sufficient: the commit may be an earlier one that names the
  # path, while newer edits to that same path sit uncommitted. The ledger would then say the work landed when the
  # bytes that do the work are still only in the tree, which is worse than a missing entry because it reads as
  # done. Hit for real: AGENTS.md was landed against a commit from four minutes earlier, then corrected twice and
  # landed a second time. `release` stays permissive on purpose - abandoning a claim with dirt in the tree is a
  # legitimate move, and the dirt is the next lane's problem to see, not this one's to hide.
  if ! git diff --quiet -- "$path" 2>/dev/null || ! git diff --cached --quiet -- "$path" 2>/dev/null; then
    echo "locks: REFUSED - $path differs from $(short "$rev"), so that commit is not the version you are landing." >&2
    echo "  Commit $path, then land it. Landing now would record a sequence that the tree does not support." >&2
    return 7
  fi
  local files; files=$(commit_files "$rev")
  local lease_ok=0 lease_o="" lease_e="" lease_r=""
  if lease_live > "$DIR/.l2.$$" 2>/dev/null && [ -s "$DIR/.l2.$$" ]; then
    IFS="$(printf '\t')" read -r lease_o lease_e lease_r < "$DIR/.l2.$$"; [ "$lease_o" = "$OWNER" ] && lease_ok=1
  fi
  rm -f "$DIR/.l2.$$"
  if [ "$files" -gt "$LAND_MAX_FILES" ] && [ -z "$reason" ] && [ "$lease_ok" -eq 0 ]; then
    echo "locks: REFUSED - $(short "$rev") touches $files files, over the $LAND_MAX_FILES-file sweep ceiling." >&2
    echo "  DENY MASSIVE SWEEPING CHANGES. Split it, or land the files one at a time:" >&2
    for f in $(git show --pretty=format: --name-only "$rev" 2>/dev/null | grep -v '^$'); do echo "    $f" >&2; done
    echo "  If the width is genuinely required, either take a coordinated lease (scripts/locks-sam.sh lease <min> \"<why>\")" >&2
    echo "  which halts every other lane first, or: land $path --sweep \"<why it cannot split>\"" >&2
    echo "  The claim stays held either way; refusing to land is the point." >&2
    return 5
  fi
  local tag=""
  [ "$lease_ok" -eq 1 ] && tag="  UNDER-LEASE: $lease_r"
  [ -n "$reason" ] && tag="$tag  SWEEP-OVERRIDE($files files): $reason"
  do_release "$path" >/dev/null
  printf '%s\tLAND\t%s\t%s\t%s\tfiles=%s%s\n' "$(now)" "$OWNER" "$path" "$rev" "$files" "$tag" >> "$HIST"
  if [ -n "$reason" ]; then
    echo "locks: $OWNER landed $path at $(short "$rev") WITH SWEEP OVERRIDE, $files files: $reason"
    echo "  recorded in history so the next reviewer can ask why." >&2
  else
    echo "locks: $OWNER landed $path at $(short "$rev") ($files file in commit) - other lanes may now pull and continue"
  fi
}

do_lease() {
  local mins=${1:-2} reason=${2:-}
  case $mins in ''|*[!0-9]*) echo "locks lease: <minutes> must be a number" >&2; return 2 ;; esac
  [ "$mins" -le "$LEASE_MAX_MIN" ] || { echo "locks lease: $mins minutes exceeds the $LEASE_MAX_MIN-minute maximum. A longer halt is a different conversation with the coordinator." >&2; return 2; }
  [ -n "$reason" ] || { echo "locks lease: a sweep halt needs a stated reason - it stops every other lane" >&2; return 2; }
  if lease_live > "$DIR/.l3.$$" 2>/dev/null && [ -s "$DIR/.l3.$$" ]; then
    local lo; IFS="$(printf '\t')" read -r lo _ _ < "$DIR/.l3.$$"
    echo "locks: DENIED - $lo already holds the sweep lease" >&2; rm -f "$DIR/.l3.$$"; return 3
  fi
  rm -f "$DIR/.l3.$$"
  # THE HALT PROOF. The lease is only granted once every other lane is drained: no claim outstanding and no
  # tracked file dirty. This is what makes the user's second approach safe rather than merely announced - the
  # sweep then happens against a tree no one else is mid-edit on, which is precisely the state lesson 26 lacked.
  local blockers="" wt n dirty fc
  # read foreign claims straight from the table. Keying them on a worktree basename was correct while one
  # checkout meant one lane; with a shared tree it silently matched nothing and granted the sweep anyway.
  fc=$(awk -F'\t' -v o="$OWNER" '$1!=o {printf "%s@%s ", $1, $2}' "$TABLE")
  [ -n "$fc" ] && blockers="  claims outstanding: $fc"
  # dirt in a tree several agents share cannot be attributed to one of them, so it blocks
  dirty=$(dirty_in "$top" | tr '\n' ' ')
  [ -n "$dirty" ] && blockers="${blockers:+$blockers\n}  shared tree dirty, unattributable: $dirty"
  for wt in $(worktrees); do
    [ "$wt" = "$top" ] && continue
    n=$(basename "$wt"); dirty=$(dirty_in "$wt" | tr '\n' ' ')
    [ -n "$dirty" ] && blockers="${blockers:+$blockers\n}  $n dirty: $dirty"
  done
  if [ -n "$blockers" ]; then
    echo "locks: LEASE REFUSED - other lanes are not drained yet:" >&2
    printf "%b\n" "$blockers" >&2
    echo "  ask them to land or discard, then re-run. The whole point is that the sweep sees a quiet tree." >&2
    return 4
  fi
  local exp; exp=$(( $(date -u +%s) + mins * 60 ))
  printf '%s\t%s\t%s\n' "$OWNER" "$exp" "$reason" > "$LEASE"
  printf '%s\tLEASE\t%s\t-\tminutes=%s %s\n' "$(now)" "$OWNER" "$mins" "$reason" >> "$HIST"
  echo "locks: $OWNER holds the sweep lease for $mins minutes. Every other lane is halted from acquiring."
  echo "SWEEPING: yes until $(date -u -d "@$exp" +%H:%M:%SZ) reason=$reason"
  echo "  when finished: scripts/locks-sam.sh unlease, then notify the coordinator so others pull."
}

do_unlease() {
  if ! lease_live > "$DIR/.l4.$$" 2>/dev/null || [ ! -s "$DIR/.l4.$$" ]; then rm -f "$DIR/.l4.$$"; echo "locks: no live lease"; return 0; fi
  local lo; IFS="$(printf '\t')" read -r lo _ _ < "$DIR/.l4.$$"; rm -f "$DIR/.l4.$$"
  [ "$lo" = "$OWNER" ] || { echo "locks: DENIED - lease held by $lo, not $OWNER" >&2; return 3; }
  rm -f "$LEASE"
  printf '%s\tUNLEASE\t%s\t-\tdone\n' "$(now)" "$OWNER" >> "$HIST"
  echo "locks: $OWNER released the sweep lease - other lanes may acquire and pull"
}

do_lease_show() {
  if lease_live > "$DIR/.l5.$$" 2>/dev/null && [ -s "$DIR/.l5.$$" ]; then
    local lo le lr; IFS="$(printf '\t')" read -r lo le lr < "$DIR/.l5.$$"
    echo "SWEEPING: $lo until $(date -u -d "@$le" +%H:%M:%SZ) reason=$lr"; rm -f "$DIR/.l5.$$"
  else rm -f "$DIR/.l5.$$"; echo "SWEEPING: none"; fi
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
    claims=$(awk -F'\t' -v w="$wt" '$5==w || $1==w {printf "%s ", $2}' "$TABLE")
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
  # Two defects lived here and cancelled each other out, which is why the branch never fired. (1) The table
  # row has more columns than the loop named, so `read` put the path AND its trailing tabs, timestamp and note
  # into $p; `grep -qxF` against a bare dirty path could then never match. (2) The owner-vs-tree skip compared a
  # worktree basename to an agent identity, so it skipped nothing. Fixing only (1) makes every lane report a
  # COLLISION on its own claimed file, which turns a clean board into a gate VIOLATION at run-gates-sam.sh:731.
  # Both are fixed here together, and the skip is now keyed on the row's recorded checkout path (field 5), the
  # same attribution do_list uses.
  #
  # Note what this means for the current topology: with the lane worktrees retired there is exactly one tree,
  # every claim records that tree, so the loop scans nothing and `collisions=0` is vacuous by construction. The
  # real cross-agent protection moved into do_acquire, which denies a path that is already dirty in the shared
  # tree under someone else's nose. This loop only becomes meaningful again if worktrees return. Keeping it
  # correct rather than deleting it, because the day two trees exist the accident is back.
  while IFS="$(printf '\t')" read -r o p ts note wt_own; do
    [ -n "$p" ] || continue
    for wt in $(worktrees); do
      n=$(basename "$wt")
      if [ -n "$wt_own" ]; then
        [ "$wt_own" = "$wt" ] && continue
      else
        # Legacy 4-field row written before attribution existed. Its owner was a basename, and with no
        # recorded checkout the only safe reading is that it belongs to the shared tree we are in.
        [ "$n" = "$o" ] && continue
        [ "$wt" = "$top" ] && continue
      fi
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
  local lshow="" lo le lr
  if lease_live > "$DIR/.l6.$$" 2>/dev/null && [ -s "$DIR/.l6.$$" ]; then
    IFS="$(printf '\t')" read -r lo le lr < "$DIR/.l6.$$"
    lshow=" SWEEPING=$lo until $(date -u -d "@$le" +%H:%M:%SZ)"
  fi
  rm -f "$DIR/.l6.$$"
  printf 'claims=%s collisions=%s stale_lanes=%s%s last-sync: %s\n' "$(awk 'END{print NR}' "$TABLE")" "$col" "$stale_total" "$lshow" "${sync:-none}"
  [ "$col" -eq 0 ]
}

case $cmd in
  list) with_mutex do_list ;;
  acquire) with_mutex do_acquire "$@" ;;
  release) with_mutex do_release "$@" ;;
  land) with_mutex do_land "$@" ;;
  lease)
    if [ $# -eq 0 ]; then with_mutex do_lease_show; else with_mutex do_lease "$@"; fi ;;
  unlease) with_mutex do_unlease ;;
  sync) with_mutex do_sync "$@" ;;
  check) with_mutex do_check "$@" ;;
  conflicts) with_mutex do_conflicts ;;
  board) with_mutex do_board ;;
  log) [ -s "$HIST" ] && tail -n "${LINES:-60}" "$HIST" || echo "locks: no history yet" ;;
  whoami) echo "$OWNER" ;;
  *) echo "locks: unknown command '$cmd'" >&2; exit 2 ;;
esac

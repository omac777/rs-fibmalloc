#!/usr/bin/env bash
# Detect line citations whose TARGET LINE MOVED since the baseline commit.
#
# Why this exists, and why it is not the same as the pins file. `out_of_range` cannot see drift: when
# 4ee4345 inserted 7 lines into region.rs, the citation `region.rs:410` (which named `pub fn back`) still
# resolved, because 410 is a perfectly good line in a 533-line file - it just named a doc comment after the
# edit. The citation stayed green while going false, which is the failure mode that makes line numbers into
# actively edited files unsafe to trust.
#
# The pins manifest would catch this only by pinning every cited source, which over-reports badly: an
# append at end-of-file shifts nothing, yet any line-count change trips it, so a gate built that way gets
# ignored within a day. Instead compare the specific cited lines against the baseline revision. Precision
# is what makes it enforceable.
#
# Usage:
#   scripts/check-cited-drift-sam.sh              # baseline = per-citation git blame, falling back to HEAD
#   scripts/check-cited-drift-sam.sh ea162c3      # same, against an explicit baseline rev
#   BASE=ea162c3 scripts/check-cited-drift-sam.sh # ditto; positional wins over BASE
#
# Why blame and not HEAD: comparing HEAD against the worktree is self-referential on a clean tree, so every
# citation matches itself and drifted=0 is guaranteed rather than earned. Per-citation blame asks whether the
# target still says what its author saw, which is the claim a citation actually makes. A run that makes zero
# comparisons FAILS, because that is the same exit-0-having-examined-nothing bug in another costume.
#
# Known limits, because a gate that hides its own coverage is worse than no gate: only the FIRST citation on a
# line is read, and the regex requires a filename, so the bare `(:NNN)` form this corpus uses heavily is not
# covered. Both need a follow-up that gives each line its filename context.
#
# Scope: citations of the form `name.rs:NNN` whose target is in fibmalloc-core/src, found in docs-sam/,
# fibmalloc-core/src/, and probes-sam/ (excluding vendored/, which mirrors upstream comments and asserts
# nothing about our code). The citing set includes the sources themselves because a doc comment can carry a
# citation just as wrongly as a markdown file can, and the probes because layout-claims-sam.cpp cites three
# distinct `runs.rs` lines (seven occurrences) in its evidence strings. The resolver also accepts a target under
# docs-sam, so a .md can cite a sibling .md.
#
# Exit status: 0 = no drift; 1 = at least one citation now points at different text than at the baseline.
# Only lines this tree changed relative to the baseline are compared, so a citation that was already stale
# before your commit is not blamed on you - it stays visible to the content screen and to review.
set -uo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
src=$root/fibmalloc-core/src

# Two modes, and the default one matters more than it looks.
#
# Explicit BASE=<rev> or a positional rev compares every citation against that one revision. Useful for
# "what did this merge break", but it is a question about a pair of trees, not about the tree you have.
#
# With no argument the baseline is chosen per citation from `git blame` on the citing line, which is the only
# comparison that actually means something. The naive version compared the worktree against HEAD, and that is
# vacuous exactly when it is most needed: after you commit, `git status` is clean, every cited line is being
# compared with itself, and drifted=0 is a tautology rather than a result. Merging cat's gate-strength lane
# produced that false green. The citation was authored against an older region.rs, my citation commits shifted
# those lines, and HEAD-vs-worktree could not see it because both sides of the comparison were the merged tree.
# Per-citation blame asks the real question: does the line still say what its author saw and asserted?
if [ $# -ge 1 ]; then
  base=$1
elif [ -n "${BASE:-}" ]; then
  base=$BASE
else
  base=""   # empty = automatic per-citation mode
fi
if [ -n "$base" ]; then
  git -C "$root" rev-parse --verify "$base" >/dev/null 2>&1 || {
    echo "cited-drift: bad baseline '$base'" >&2; exit 2;
  }
fi

# Collect every `name.rs:NNN` citation, tagged with where it was written. These three trees must agree with
# the scope the header claims: an earlier draft of this file described a probe scan it did not perform, which
# is lesson 20 again - a gate whose reported scope is not its real scope.
#
# Quarantined captures are excluded from the CITING set, not from being cited. probes-sam/README-sam.md defines
# them as verbatim records of what a worker was typing at one moment, and forbids refreshing them in place; a
# citation inside one was true at capture time and is frozen there, exactly like a citation inside the vendored
# tree. Comparing it against today's `region.rs` is a category error, and it fired three times when I first ran
# per-citation blame. Their line counts stay pinned separately, because docs quote them as artefacts.
capture_re='^probes-sam/[^:]*wip[^:]*\.rs:|^probes-sam/arena-recovered-sam\.rs:'
collect() {
  grep -rnoE '[A-Za-z_][A-Za-z0-9_-]*\.(rs|md|cpp):[0-9]+' \
    "$root/docs-sam" "$src" "$root/probes-sam" 2>/dev/null \
    | grep -v '/vendored' \
    | sed -e "s|^$root/||" \
    | grep -vE "$capture_re" || true
}

checked=0; drifted=0; skipped_files=0; pinned=0; fell_back=0; nsnap=0
# DENOMINATORS. A green drifted=0 is only meaningful if you can see how much of the citation set the gate
# actually examined. hamster instrumented a scratch copy and found that of 293 citations collected, 158 were
# counted and 135 left the loop silently: 99 deduplicated (by design, fine), but 21 whose target file the
# resolver cannot find and 15 blank at the baseline. A reader of `drifted=0` could not tell those apart from
# full coverage, which is the same silent-green failure this phase keeps circling back to. Counted, named,
# and printed. Not fatal: an unresolved target is often an upstream filename deliberately cited for
# provenance, and failing on those would train people to ignore the gate entirely.
unresolved=0; blank=0; dedup=0; seen=0
declare -A SEEN=()
declare -A BLAME_LOADED=() BLAME=() SNAP=()
head_sha=$(git -C "$root" rev-parse HEAD)
tmpd=$(mktemp -d "${TMPDIR:-/tmp}/cited-drift-sam.XXXXXX") || exit 2
trap 'rm -rf "$tmpd"' EXIT

# The commit that last touched a given *citing* line, i.e. the revision under which the citation was true.
# Blame is loaded once per citing file and cached; uncommitted lines have a zero hash and fall back to HEAD,
# which is the case the original gate was built for (an edit you have not committed yet).
citing_commit() {
  local f=$1 l=$2 h=
  if [ -z "${BLAME_LOADED[$f]:-}" ]; then
    local pair
    while read -r pair h; do
      [ -n "${pair:-}" ] && BLAME["$f:$pair"]=$h
    done < <(git -C "$root" blame --porcelain -- "$f" 2>/dev/null \
      | awk 'length($1)==40 && $1 ~ /^[0-9a-f]+$/ && $1 !~ /^0+$/ {print $3, $1}')
    BLAME_LOADED[$f]=1
  fi
  h=${BLAME["$f:$l"]:-}
  [ -n "$h" ] || { printf 'HEAD'; return; }
  printf '%s' "$h"
}

# Content of a target file at a revision, snapshotted once per (rev, path) so a lane with many citations into
# one file pays one `git show` rather than one per citation.
rev_line() {  # rev relpath lineno
  local rev=$1 rel=$2 n=$3 snap
  snap=${SNAP["$rev:$rel"]:-}
  if [ -z "$snap" ]; then
    # Named by a dedicated counter, not by $checked: several distinct (rev, path) lookups can happen while
    # checked has not advanced, and reusing one filename would make the first cached path read the second file.
    nsnap=$((nsnap + 1))
    snap=$tmpd/s$nsnap
    if ! git -C "$root" show "$rev:$rel" > "$snap" 2>/dev/null; then
      rm -f "$snap"
      SNAP["$rev:$rel"]=MISSING; return 1
    fi
    SNAP["$rev:$rel"]=$snap
  fi
  [ "$snap" = MISSING ] && return 1
  sed -n "${n}p" "$snap"
}

while IFS=: read -r where wline fname n; do
  [ -n "${where:-}" ] || continue
  seen=$((seen + 1))
  # `git show REV:PATH` wants a path relative to the repository root, not an absolute one; a leading slash
  # makes it a lookup that always fails. With pipefail that failure is what surfaced here as 107 "new files"
  # and zero comparisons, i.e. a gate that appeared to pass while checking nothing - the exact bug this whole
  # phase has been about, reproduced in the first five minutes of writing its replacement. Hence relpath.
  #
  # Markdown targets are included because the plan documents are edited as actively as the sources: an
  # insertion in fibmalloc-arena-plan-sam.md shifts every line below it, and fifteen citations point into
  # that document family. The name is resolved by search rather than assumed directory, since docs live in
  # docs-sam/ but a citing .md can also name a sibling.
  case "$fname" in
    *.rs) relpath=fibmalloc-core/src/$fname; target=$src/$fname ;;
    *.md) target=$(find "$root/docs-sam" "$root" -maxdepth 2 -name "$fname" -type f -print -quit 2>/dev/null)
          [ -n "${target:-}" ] || { unresolved=$((unresolved + 1)); continue; }
          relpath=${target#"$root/"} ;;
    # Our own probes are edited as actively as the sources, and docs cite specific probe lines as evidence
    # for a layout claim, so a probe line can go stale under its citation the same way a source line can.
    # Upstream .cpp/.hpp names are deliberately NOT targets here: they are unmodified in this tree, so every
    # comparison would be against itself. A vendored-subtree bump is a different event, and when it happens
    # the citations into it need re-auditing wholesale rather than line by line.
    *.cpp) target=$(find "$root/probes-sam" -path '*/vendored' -prune -o -name "$fname" -type f -print 2>/dev/null | head -1)
           [ -n "${target:-}" ] || { unresolved=$((unresolved + 1)); continue; }
           relpath=${target#"$root/"} ;;
    *) continue ;;
  esac
  [ -f "$target" ] || { unresolved=$((unresolved + 1)); continue; }
  key="$fname:$n"
  [ -n "${SEEN[$key]:-}" ] && { dedup=$((dedup + 1)); continue; }
  SEEN[$key]=1

  # Baseline content: absent means the file is new, so there is nothing to have drifted.
  #
  # Automatic mode compares each citation against the commit that authored the *citing* line, and this is the
  # part that makes the gate non-vacuous. Comparing the worktree with HEAD on a clean tree compares every file
  # with itself: drifted=0 is then a tautology, not a measurement. Cat's gate-strength lane arrived through a
  # merge and cited region.rs lines that my later citation commits had shifted; HEAD-vs-worktree saw nothing
  # because both sides of that comparison were the merged tree, and the stage reported a green it had not earned.
  local_rev=$base
  if [ -z "$base" ]; then
    local_rev=$(citing_commit "$where" "$wline")
  fi
  if ! base_line=$(rev_line "$local_rev" "$relpath" "$n"); then
    skipped_files=$((skipped_files + 1)); continue
  fi
  if [ -z "$base_line" ]; then
    # Empty at baseline: either past EOF (out of range, the other gate's job) or genuinely blank there.
    blank=$((blank + 1))
    continue
  fi
  cur_line=$(sed -n "${n}p" "$target")
  checked=$((checked + 1))
  # Report how many comparisons could actually have failed. A citation whose author commit *is* HEAD, in a tree
  # that is otherwise unchanged, degenerates to a self-comparison; counting them keeps that visible in the
  # summary instead of hiding behind a bare drifted=0.
  if [ "$local_rev" != "HEAD" ]; then
    if [ "$local_rev" = "$head_sha" ]; then
      fell_back=$((fell_back + 1))
    else
      pinned=$((pinned + 1))
    fi
  else
    fell_back=$((fell_back + 1))
  fi
  # Compare ignoring leading/trailing whitespace, so reindentation alone is not reported as drift.
  b=$(printf '%s' "$base_line" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')
  c=$(printf '%s' "$cur_line" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')
  if [ "$b" != "$c" ]; then
    echo "DRIFT $key cited-by $where:$wline"
    printf '   was: %s\n' "${b:0:88}"
    printf '   now: %s\n' "${c:0:88}"
    printf '   base: %s (author of the citing line)\n' "$(git -C "$root" rev-parse --short "$local_rev" 2>/dev/null || echo "$local_rev")"
    drifted=$((drifted + 1))
  fi
done < <(collect)

# The arithmetic identity the counters exist to prove. If these ever disagree, a citation left the loop
# through a path nobody named it on, which is exactly the bug class this whole phase has been chasing.
if [ $((checked + dedup + unresolved + blank + skipped_files)) -ne "$seen" ]; then
  echo "cited-drift: FAILED - denominators do not add up: seen=$seen but checked+dedup+unresolved+blank+absent=$((checked + dedup + unresolved + blank + skipped_files))" >&2
  exit 1
fi

echo "cited-drift: $checked cited lines compared; baseline=${base:-per-citation-blame}; non_self_comparisons=$pinned self_or_head=$fell_back drifted=$drifted new_or_absent_files=$skipped_files unresolved_targets=$unresolved blank_at_baseline=$blank dedup=$dedup seen=$seen"
# A run that compared nothing is not a pass. This gate has been silent-through-vacuity twice: once through an
# absolute path in `git show`, once through comparing a clean tree with itself.
if [ "$checked" -eq 0 ]; then
  echo "cited-drift: FAILED - 0 comparisons made, so this says nothing about citation accuracy" >&2
  exit 1
fi
[ "$drifted" -eq 0 ] || { echo "cited-drift: FAILED - update the citing text to the new coordinates" >&2; exit 1; }
exit 0

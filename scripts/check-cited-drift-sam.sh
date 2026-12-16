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
#   scripts/check-cited-drift-sam.sh              # baseline = HEAD, worktree = current files
#   BASE=ea162c3 scripts/check-cited-drift-sam.sh # compare against an earlier commit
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
base=${BASE:-HEAD}
git -C "$root" rev-parse --verify "$base" >/dev/null 2>&1 || {
  echo "cited-drift: bad baseline '$base'" >&2; exit 2;
}

# Collect every `name.rs:NNN` citation, tagged with where it was written. These three trees must agree with
# the scope the header claims: an earlier draft of this file described a probe scan it did not perform, which
# is lesson 20 again - a gate whose reported scope is not its real scope.
collect() {
  grep -rnoE '[A-Za-z_][A-Za-z0-9_-]*\.(rs|md|cpp):[0-9]+' \
    "$root/docs-sam" "$src" "$root/probes-sam" 2>/dev/null \
    | grep -v '/vendored' \
    | sed -e "s|^$root/||"
}

checked=0; drifted=0; skipped_files=0
declare -A SEEN=()

while IFS=: read -r where wline fname n; do
  [ -n "${where:-}" ] || continue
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
          [ -n "${target:-}" ] || continue
          relpath=${target#"$root/"} ;;
    # Our own probes are edited as actively as the sources, and docs cite specific probe lines as evidence
    # for a layout claim, so a probe line can go stale under its citation the same way a source line can.
    # Upstream .cpp/.hpp names are deliberately NOT targets here: they are unmodified in this tree, so every
    # comparison would be against itself. A vendored-subtree bump is a different event, and when it happens
    # the citations into it need re-auditing wholesale rather than line by line.
    *.cpp) target=$(find "$root/probes-sam" -path '*/vendored' -prune -o -name "$fname" -type f -print 2>/dev/null | head -1)
           [ -n "${target:-}" ] || continue
           relpath=${target#"$root/"} ;;
    *) continue ;;
  esac
  [ -f "$target" ] || continue
  key="$fname:$n"
  [ -n "${SEEN[$key]:-}" ] && continue
  SEEN[$key]=1

  # Baseline content: absent means the file is new, so there is nothing to have drifted.
  if ! base_line=$(git -C "$root" show "$base:$relpath" 2>/dev/null | sed -n "${n}p"); then
    skipped_files=$((skipped_files + 1)); continue
  fi
  if [ -z "$base_line" ]; then
    # Empty at baseline: either past EOF (out of range, the other gate's job) or genuinely blank there.
    continue
  fi
  cur_line=$(sed -n "${n}p" "$target")
  checked=$((checked + 1))
  # Compare ignoring leading/trailing whitespace, so reindentation alone is not reported as drift.
  b=$(printf '%s' "$base_line" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')
  c=$(printf '%s' "$cur_line" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')
  if [ "$b" != "$c" ]; then
    echo "DRIFT $key cited-by $where:$wline"
    printf '   was: %s\n' "${b:0:88}"
    printf '   now: %s\n' "${c:0:88}"
    drifted=$((drifted + 1))
  fi
done < <(collect)

echo "cited-drift: $checked cited lines compared against $base; drifted=$drifted new_or_absent_files=$skipped_files"
[ "$drifted" -eq 0 ] || { echo "cited-drift: FAILED - update the citing text to the new coordinates" >&2; exit 1; }
exit 0

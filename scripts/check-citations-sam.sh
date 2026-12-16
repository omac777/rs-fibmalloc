#!/usr/bin/env bash
# Check line citations in the lane docs against the real files.
#
# Why this exists: three documents in phase 4 carried coordinates that were false against the tree
# they described. One cited `mpsc_free.hpp:490-494` in a file that is 162 lines long; one asserted a
# condition that never existed in the commit making the assertion; one cited stale gate.rs line
# numbers after the file grew. All three are one-second checks that nobody ran, so they become a
# script instead of a habit.
#
# Usage:
#   scripts/check-citations-sam.sh [doc ...]        # default: every docs-sam/*.md
#   SHOW=1 scripts/check-citations-sam.sh doc.md    # print the first cited line's content too
#
# Findings, deliberately graded:
#   OUT_OF_RANGE  fatal. A line number past the end of a file that exists. This is the signature of
#                 a fabricated or transposed citation.
#   UNVENDORED    informational. A .hpp/.cpp name not in the vendored tree. Some are real includes
#                 upstream does not vendor here (micron/bits/__pause.hpp and friends), so this tool
#                 refuses to call that fabrication - an unfounded accusation of exactly that kind was
#                 made and retracted this phase.
#   ABSENT        informational. A file we refer to that is not on disk yet, which is normal for
#                 plans describing modules still to be written (arena.rs, run.rs).
#
# To quote a deliberately bad citation while refuting it, put `citation-check:ignore` anywhere on the
# same line; that line is skipped.
#
# Limits, stated so nobody trusts it more than it deserves: it verifies a cited line EXISTS, not that
# it says what the prose claims. Content agreement still takes a human, or SHOW=1 plus reading.
set -uo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
# The vendored tree is a sibling of the *projects* dir, and a repo checkout can be nested any number of levels
# below it: $root/../.. is right for rs-fibmalloc-sam itself but gives a path that does not exist from a linked
# worktree one level shallower (arena-impl-sam, gate-strength-sam). That used to exit 2, which the caller
# treated as a skip, so every lane's "green" citations stage had checked zero citations. Rather than assume a
# depth, search each ancestor for fibmalloc-upstream-sam and take the first hit; if none exists the caller
# still gets exit 2 and says so in its message.
find_upstream() { # prints the absolute path of the first fibmalloc-upstream-sam at or beside any ancestor
  local d=$1 c
  while [ -n "$d" ] && [ "$d" != "/" ]; do
    for c in "$d/fibmalloc-upstream-sam" "$d/../fibmalloc-upstream-sam"; do
      if [ -d "$c" ]; then
        # normalise without cd: this function runs in a command substitution, but a subshell cd that
        # silently failed would print the wrong string, so resolve via the filesystem instead.
        printf '%s\n' "$(readlink -f -- "$c")"
        return 0
      fi
    done
    d=${d%/*}
    [ "$d" = "$1" ] && return 1
  done
  return 1
}
up=${UPSTREAM:-$(find_upstream "$root" || true)}
src=$root/fibmalloc-core/src
tests=$root/fibmalloc-core/tests

[ -n "$up" ] && [ -d "$up" ] || { echo "check-citations: upstream tree not found from $root (set UPSTREAM=...)" >&2; exit 2; }
printf 'check-citations: upstream %s\n' "$up" >&2

# A bare `file.ext:NNN` may be an upstream header, an upstream test or bench, a vendored micron
# relative path, a repo-root config file, or one of our own modules. Try each in turn so the tool
# does not cry wolf about things that genuinely exist.
resolve_candidates() {
  local file=$1 base found
  # A citation that already carries a path (`fibmalloc-core/Cargo.toml:17`) must resolve against the
  # repo root or the upstream root only. Falling through to the basename search would happily match a
  # same-named file elsewhere and range-check the wrong file, which is precisely how this script once
  # reported a false OUT_OF_RANGE for `Cargo.toml` (workspace root, 22 lines) against a citation that
  # meant `fibmalloc-core/Cargo.toml` (26 lines).
  case "$file" in
    */*)
      [ -f "$root/$file" ] && printf '%s\n' "$root/$file"
      [ -f "$up/$file" ] && printf '%s\n' "$up/$file"
      [ -f "$file" ] && printf '%s\n' "$file"
      return 0;;
  esac
  for base in "$up" "$up/src" "$up/tests" "$up/benches" "$up/scripts" "$up/external"; do
    [ -d "$base" ] || continue
    [ -f "$base/$file" ] && printf '%s\n' "$base/$file"
    # Only the subdirectories get a recursive search; scanning "$up" itself recursively would pull in
    # build output and duplicate every hit the specific bases already report.
    [ "$base" = "$up" ] || find "$base" -name "$file" -type f -print 2>/dev/null
  done
  for base in "$src" "$tests" "$root/probes-sam" "$root/scripts" "$root"; do
    [ -f "$base/$file" ] && printf '%s\n' "$base/$file"
    find "$base" -maxdepth 2 -name "$file" -type f -print 2>/dev/null
  done
  return 0
}

# backticked or bare; the errors this exists to catch have appeared in both forms
cite_re='[A-Za-z0-9_.-]+(/[A-Za-z0-9_.-]+)*\.(hpp|h|cpp|cc|cxx|rs|py|toml|txt|sh|md)(:[0-9]+((\+|-|,|–)[0-9]+)*)?'

docs=("$@")
if [ ${#docs[@]} -eq 0 ]; then
  mapfile -t docs < <(find "$root/docs-sam" -name '*.md' | sort)
fi

tmp=$(mktemp -d "${TMPDIR:-/tmp}/citations-sam.XXXXXX") || exit 2
trap 'rm -rf "$tmp"' EXIT

oor=0; unvendored=0; absent=0; scanned=0
for doc in "${docs[@]}"; do
  [ -f "$doc" ] || { echo "skip (no such file): $doc"; continue; }
  rel=${doc#"$root/"}
  lineno=0
  while IFS= read -r line || [ -n "$line" ]; do
    lineno=$((lineno + 1))
    case "$line" in *citation-check:ignore*) continue ;; esac
    printf '%s\n' "$line" | grep -oE "$cite_re" | sort -u > "$tmp/cited" || true
    while read -r cite; do
      [ -n "$cite" ] || continue
      file=${cite%%:*}
      spec=${cite#"$file:"}
      [ "$spec" = "$cite" ] && spec=   # filename only, no line number: nothing to range-check
      scanned=$((scanned + 1))
      # `README.md` and `build.rs` exist on both sides of this project, and a doc that says
      # "README.md:229" may mean upstream's (404 lines) or ours (136). Picking one root by search
      # order made the script report five false OUT_OF_RANGEs against perfectly good citations. So a
      # bare name is checked against EVERY file it could mean, and only counts as a violation when it
      # is out of range in all of them - which is the claim that actually matters, since a fabricated
      # line number fails no matter which file the author meant.
      resolve_candidates "$file" | sort -u > "$tmp/cands"
      if [ ! -s "$tmp/cands" ]; then
        target=
      else
        target=$(head -1 "$tmp/cands")
      fi
      if [ -z "${target:-}" ]; then
        case "$file" in
          *.hpp|*.h|*.cpp|*.cc|*.cxx) echo "UNVENDORED   $rel:$lineno -> $cite"; unvendored=$((unvendored + 1));;
          *) echo "ABSENT       $rel:$lineno -> $cite"; absent=$((absent + 1));;
        esac
        continue
      fi
      [ -n "$spec" ] || continue
      # Range-check against every candidate the name could mean. A violation requires the number to be
      # past the end in ALL of them: that is the statement "this citation cannot be correct whatever the
      # author meant", which is what makes it safe to fail a build on.
      max_lines=0
      while IFS= read -r cand; do
        [ -n "$cand" ] || continue
        c=$(wc -l < "$cand")
        [ "$c" -gt "$max_lines" ] && max_lines=$c
      done < "$tmp/cands"
      for n in $(printf '%s' "$spec" | grep -oE '[0-9]+'); do
        if [ "$n" -gt "$max_lines" ]; then
          echo "OUT_OF_RANGE $rel:$lineno -> $cite ($file has $max_lines lines at most)"
          oor=$((oor + 1))
          break
        fi
      done
      if [ "${SHOW:-0}" = 1 ]; then
        first=$(printf '%s' "$spec" | grep -oE '[0-9]+' | head -1)
        [ -n "$first" ] && printf '   %-30s %s\n' "$cite" \
          "$(sed -n "${first}p" "$target" | sed 's/^[[:space:]]*//' | cut -c1-92)"
      fi
    done < "$tmp/cited"
  done < "$doc"
done

echo "check-citations: $scanned citations; out_of_range=$oor unvendored=$unvendored absent=$absent"
if [ "$oor" -ne 0 ]; then
  echo "check-citations: FAILED ($oor citation(s) point past the end of an existing file)" >&2
fi
exit $((oor > 0))

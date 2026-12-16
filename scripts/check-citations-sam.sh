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
up=${UPSTREAM:-"$root/../../fibmalloc-upstream-sam"}
src=$root/fibmalloc-core/src
tests=$root/fibmalloc-core/tests

[ -d "$up" ] || { echo "check-citations: upstream tree not found at $up (set UPSTREAM=...)" >&2; exit 2; }

# A bare `file.ext:NNN` may be an upstream header, an upstream test or bench, a vendored micron
# relative path, a repo-root config file, or one of our own modules. Try each in turn so the tool
# does not cry wolf about things that genuinely exist.
resolve_target() {
  local file=$1 base found
  for base in "$up/src" "$up/tests" "$up/benches" "$up/scripts" "$up/external"; do
    [ -d "$base" ] || continue
    if [ -f "$base/$file" ]; then printf '%s' "$base/$file"; return 0; fi
    found=$(find "$base" -name "$file" -type f -print -quit 2>/dev/null)
    [ -n "$found" ] && { printf '%s' "$found"; return 0; }
  done
  for base in "$src" "$tests" "$root/probes-sam" "$root/scripts" "$root"; do
    [ -f "$base/$file" ] && { printf '%s' "$base/$file"; return 0; }
    found=$(find "$base" -maxdepth 2 -name "$file" -type f -print -quit 2>/dev/null)
    [ -n "$found" ] && { printf '%s' "$found"; return 0; }
  done
  return 1
}

# backticked or bare; the errors this exists to catch have appeared in both forms
cite_re='[A-Za-z0-9_.-]+\.(hpp|h|cpp|cc|cxx|rs|py|toml|txt|sh)(:[0-9]+((\+|-|,|–)[0-9]+)*)?'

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
      target=$(resolve_target "$file")
      if [ -z "${target:-}" ]; then
        case "$file" in
          *.hpp|*.h|*.cpp|*.cc|*.cxx) echo "UNVENDORED   $rel:$lineno -> $cite"; unvendored=$((unvendored + 1));;
          *) echo "ABSENT       $rel:$lineno -> $cite"; absent=$((absent + 1));;
        esac
        continue
      fi
      [ -n "$spec" ] || continue
      total=$(wc -l < "$target")
      for n in $(printf '%s' "$spec" | grep -oE '[0-9]+'); do
        if [ "$n" -gt "$total" ]; then
          echo "OUT_OF_RANGE $rel:$lineno -> $cite ($file has $total lines)"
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

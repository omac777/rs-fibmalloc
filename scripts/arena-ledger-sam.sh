#!/usr/bin/env bash
# arena-ledger-sam.sh - reproduce the README's phase 4 function ledger.
#
# The README states "N of the 74 non-diagnostic functions in arena.hpp exist
# here". That number was hand-maintained and drifted: the header's commit
# anchor and the ledger were updated independently, so a page could name a
# commit that did not contain work the same page listed as landed. This script
# makes the count reproducible in one command so the claim can be re-measured
# instead of trusted.
#
# Method, matching the README's derivation:
#   1. take two-space-indented top-level member declarations from arena.hpp,
#      i.e. lines that carry a '(' at that indent;
#   2. drop data members and deleted operators (they are listed by hand below);
#   3. normalise upstream's `__`-prefixed spellings to the Rust names and
#      collapse overload sets to distinct names -> 78;
#   4. drop the 4 names inside ABCMALLOC_DOCTOR_HELP -> the 74 denominator;
#   5. count how many of those have an `fn name(` in arena.rs, generic-aware.
#
# Caveat worth knowing before quoting the result: the denominator counts
# *names*, not declarations. `pop`, `ts_pop` and `freeze` are each several
# upstream functions collapsed to one entry, so a port that implements one
# overload shows the whole name as landed. The real gap in declarations is
# larger than the gap in names.

set -euo pipefail

here=$(cd "$(dirname "$0")/.." && pwd)
arena_rs="$here/fibmalloc-core/src/arena.rs"
# Upstream discovery follows the same convention as the citation resolver
# (fibmalloc-sam-tools/src/citation.rs): $UPSTREAM wins, else look for
# fibmalloc-upstream-sam beside the workspace or beside the repo.
if [ -n "${UPSTREAM:-}" ] && [ -d "$UPSTREAM" ]; then
  upstream="$UPSTREAM"
else
  upstream=""
  d=$here
  while [ -n "$d" ] && [ "$d" != "/" ]; do
    for cand in "$d/fibmalloc-upstream-sam" "$d/../fibmalloc-upstream-sam"; do
      if [ -d "$cand" ]; then upstream=$(cd "$cand" && pwd); break 2; fi
    done
    d=$(dirname "$d")
  done
fi
[ -n "$upstream" ] || { echo "no upstream tree (set UPSTREAM)" >&2; exit 2; }
arena_hpp=$(find "$upstream" -name arena.hpp -path '*fibmalloc*' | head -1)
[ -n "$arena_hpp" ] || { echo "no arena.hpp under $upstream" >&2; exit 2; }

[ -f "$arena_rs" ] || { echo "no arena.rs at $arena_rs" >&2; exit 2; }

# step 1+2: declaration lines, minus the data and deleted-operator lines the
# README names by line number.
decl_lines=$(grep -n '^  [^ ].*(' "$arena_hpp" | cut -d: -f1)
skip=" 34 39 61 83 862 864 "
decls=()
for L in $decl_lines; do
  case "$skip" in *" $L "*) continue ;; esac
  decls+=("$L")
done

# step 3: extract the member name, normalise leading underscores away the way
# the port did, and keep distinct names.
names=$(
  for L in "${decls[@]}"; do
    sed -n "${L}p" "$arena_hpp"
  done \
  | grep -oE '[A-Za-z_][A-Za-z0-9_]*\(' \
  | sed 's/($//; s/(//' \
  | sed 's/^__//; s/^_//' \
  | sort -u
)

# step 4: the doctor-gated names, excluded because the shipped profile does not
# compile them.
doctor="doctor_check_struct doctor_tier_kind doctor_walk_blocks is_cached"
ledger=()
for n in $names; do
  case " $doctor " in *" $n "*) continue ;; esac
  case " $n " in " alignas ") continue ;; esac
  ledger+=("$n")
done

# step 5: how many have a matching fn in arena.rs, generic-aware.
landed=0
gaps=""
for n in "${ledger[@]}"; do
  if grep -qE "fn ${n}(<[^>]*>)?\(" "$arena_rs"; then
    landed=$((landed + 1))
  else
    gaps="$gaps $n"
  fi
done

echo "arena.hpp member function names (non-diagnostic): ${#ledger[@]}"
echo "landed in arena.rs: $landed"
echo "remaining: $(( ${#ledger[@]} - landed ))"
echo "gaps:$gaps"

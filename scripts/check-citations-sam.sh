#!/usr/bin/env bash
# Check line citations in the lane docs against the real files.
#
# Why this exists: three documents in phase 4 carried coordinates that were false against the tree
# they described. One cited `mpsc_free.hpp:490-494` in a file that is 162 lines long; one asserted a  # citation-check:ignore
# condition that never existed in the commit making the assertion; one cited stale gate.rs line
# numbers after the file grew. All three are one-second checks that nobody ran, so they become a
# script instead of a habit.
#
# Usage:
#   scripts/check-citations-sam.sh [doc ...]        # default: docs-sam/*.md plus fibmalloc-core/src/*.rs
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
#   QUOTE_MISMATCH informational by default, fatal with FATAL_QUOTES=1. A backticked identifier sitting
#                 beside a single-line citation of a file that exists, where that identifier appears
#                 neither on the cited line nor within 12 lines of it. This is the check `out_of_range`
#                 cannot do: it proves a line exists, never that it says what the prose claims.
#
# Why QUOTE_MISMATCH is not fatal by default, measured rather than assumed. On master def112d restricted to
# docs-sam/*.md it inspected 43 spans and reported 9. Widening the scan to the crate's own sources and
# tokenising C++ expression spans (both below) gives about 2150 citations / 200 spans / 30 mismatches. No exact
# figure is pinned here on purpose: it moved by 7 and then by 2 across the hour it took to write this sentence,
# because the docs being counted cite the sources being edited. A count in a comment is a claim about one tree;
# the number to trust is the one this run prints on its last line, and commit messages carry the exact figure
# for the tree they describe. I read the residual mismatches; most
# are legitimate. `fib_region.hpp:41` names `entry[256]`, the array member inside
# `struct __fib_radix` declared at `:40`, and citing the member while naming the struct is normal. Others
# compare a Rust identifier against an upstream C++ file, which is not a quotation of that line at all. So the
# rule restricts itself to the same-language case and a 12-line allowance, and still reports rather than
# blocks. Until the residual rate is measured at zero it must not fail a build, because a gate that cries wolf
# trains everyone to ignore it - which is part of how the false-green citations stage survived this long.
#
# Scope, stated because the counts depend on it. `docs-sam/*.md` alone was a blind spot wider than the
# coverage: the crate's doc comments carry 384 line-numbered citations that were never range-checked at all
# (chicken found this). Both trees are scanned now, so a lane's numbers will differ from master's by whatever
# that lane has added to either tree - compare like with like, and quote the scope with the count.
#
# Tokenisation is deliberately C++-only, and that choice was measured three times. Dropping any span with
# punctuation meant `madvise(MADV_POPULATE_WRITE)` was never compared, which is how a fabricated macro survived
# in arena.rs. Accepting every identifier in every language took the tree to 324 spans / 82 mismatches, and
# most was junk: `runs.rs` yielded the token `runs`, `config::PAGE_SIZE` yielded `config`, and
# `CLASS_SMALL/MEDIUM/LARGE` yielded `MEDIUM`. Rust citation grammar is paths and prose shorthand, not
# expressions. Constraining SCREAMING_CASE macros to parenthesised position (callee or argument, which is how
# the real defect was written) settled at 202 / 32 and found 8 coordinate errors while losing none of the 24
# findings the wider rule had. Names ending in `_` are skipped as wildcard artefacts (`__default_*`), and one
# surviving finding is a known artefact of its own kind: `version.hpp` resolves to fibmalloc's copy, so
# micron's `version.hpp:14` cannot be confirmed from the vendored tree.
#
# To quote a deliberately bad citation while refuting it, put `citation-check:ignore` anywhere on the
# same line; that line is skipped.
#
# Self-test: run with SELFTEST=1 and the script checks itself against three synthetic cases before doing
# anything else - a fabricated identifier beside a real citation (must be reported), a correct one (must
# not), and one naming an enclosing struct two lines away (must not). This exists because a screen that
# silently matches nothing also silently passes everything, which is the exact failure that made the
# citations stage report green for zero citations checked.
#
# Limits, stated so nobody trusts it more than it deserves. QUOTE_MISMATCH is real content agreement, but
# deliberately narrow: it only inspects a backticked bare identifier beside a single-line citation, so quoted
# expressions, prose paraphrases of code, and citations to a member line inside a named struct all pass
# without being checked. Treat a green run as "no fabricated identifier at a wrong coordinate", never as
# "the prose describes the code". Full agreement still takes a human, or SHOW=1 plus reading.
#
# Performance: the candidate search is memoised per citation string. Without it this script cost 95s per
# pipeline run because `resolve_candidates` spawns several `find` processes for the same handful of filenames
# once per citing line, and it was measured again after folding in the content screen.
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

# Self-test. Runs this same script over the fixture and asserts exact counts, so a regression that makes the
# screen match nothing is caught rather than celebrated. Expected values are properties of the fixture, not
# of the checker's current behaviour: four single-line-anchored identifier spans, of which exactly two are
# wrong (one fabricated symbol, one symbol absent from the file) and two are allowed (one exact match, one
# naming an enclosing struct a line above).
if [ "${SELFTEST:-0}" = 1 ]; then
  fixture=$root/scripts/quote-selftest-sam.md
  [ -f "$fixture" ] || { echo "selftest: missing fixture $fixture" >&2; exit 2; }
  # SELFTEST must not be inherited by the child or it would self-test itself forever.
  st_out=$(SELFTEST=0 bash "$0" "$fixture" 2>/dev/null)
  st_summary=$(printf '%s\n' "$st_out" | tail -1)
  # Six spans and three mismatches are properties of the fixture, worked out from its text before running:
  # four bare-identifier lines (one fabricated, one exact, one allowed by proximity, one absent from file)
  # plus two expression lines (`madvise(MADV_POPULATE_WRITE)` against arena.hpp:172, which must fail because
  # arena.hpp contains no MADV_ spelling, and `defined(ABC_DOCTOR)` against config.hpp:41, which must pass
  # because the macro is defined on that very line). A count that drifted from this prediction means either
  # the screen changed what it accepts or upstream moved under the fixture, and both are worth noticing.
  printf '%s\n' "$st_summary" | grep -q 'quote_spans=6 quote_mismatch=3' || {
    echo "selftest: FAILED, expected quote_spans=6 quote_mismatch=3" >&2
    printf '  got: %s\n' "$st_summary" >&2
    printf '%s\n' "$st_out" | grep QUOTE_MISMATCH | sed 's/^/  /' >&2
    exit 1
  }
  # And the specific names, so a count that happens to add up from the wrong lines still fails.
  printf '%s\n' "$st_out" | grep -q 'QUOTE_MISMATCH.*__fib_totally_made_up' || {
    echo "selftest: FAILED, fabricated symbol was not reported" >&2; exit 1; }
  printf '%s\n' "$st_out" | grep -q 'QUOTE_MISMATCH.*__fib_class_demand' && {
    echo "selftest: FAILED, a correct citation was reported" >&2; exit 1; }
  printf '%s\n' "$st_out" | grep -q 'QUOTE_MISMATCH.*__fib_radix' && {
    echo "selftest: FAILED, the proximity allowance did not apply" >&2; exit 1; }
  # The two expression cases: this is the tokenisation contract. A span wrapped in punctuation must reach
  # comparison, and must not be reported when its identifier is genuinely on the cited line.
  printf '%s\n' "$st_out" | grep -q 'QUOTE_MISMATCH.*MADV_POPULATE_WRITE' || {
    echo "selftest: FAILED, fabricated macro inside an expression was not compared" >&2; exit 1; }
  printf '%s\n' "$st_out" | grep -q 'QUOTE_MISMATCH.*ABC_DOCTOR' && {
    echo "selftest: FAILED, a real macro inside an expression was reported" >&2; exit 1; }
  echo "selftest: ok, QUOTE_MISMATCH reports fabrications (bare and inside expressions), tolerates correct, nearby, and real macros"
  exit 0
fi

# A bare `file.ext:NNN` may be an upstream header, an upstream test or bench, a vendored micron
# relative path, a repo-root config file, or one of our own modules. Try each in turn so the tool
# does not cry wolf about things that genuinely exist.
resolve_candidates_uncached() {
  local file=$1 base found
  # A citation that already carries a path (`fibmalloc-core/Cargo.toml`) must resolve against the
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

# The candidate set depends only on the filename, and the docs cite the same dozen files thousands of times,
# so memoise it. An empty value is cached as the sentinel below rather than treated as "not yet computed",
# otherwise absent files would still pay full search cost on every line that mentions them.
declare -A RESOLVE_CACHE=()
NO_CANDIDATES='<'
resolve_candidates() {
  local file=$1
  if [ -n "${RESOLVE_CACHE[$file]+set}" ]; then
    [ "${RESOLVE_CACHE[$file]}" = "$NO_CANDIDATES" ] || printf '%s\n' "${RESOLVE_CACHE[$file]}"
    return 0
  fi
  local out
  out=$(resolve_candidates_uncached "$file" | sort -u)
  if [ -z "$out" ]; then
    RESOLVE_CACHE[$file]=$NO_CANDIDATES
    return 0
  fi
  RESOLVE_CACHE[$file]=$out
  printf '%s\n' "$out"
}

# backticked or bare; the errors this exists to catch have appeared in both forms
cite_re='[A-Za-z0-9_.-]+(/[A-Za-z0-9_.-]+)*\.(hpp|h|cpp|cc|cxx|rs|py|toml|txt|sh|md)(:[0-9]+((\+|-|,|–)[0-9]+)*)?'

docs=("$@")
if [ ${#docs[@]} -eq 0 ]; then
  # Scope was `docs-sam/*.md` only, which left a blind spot wider than the coverage: the crate's own doc
  # comments carry 384 line-numbered citations and none of them were range-checked. A `.rs` file is just
  # another citing document, and a comment in a header is more likely to be read than a plan file. Both
  # trees are scanned now.
  mapfile -t docs < <( { find "$root/docs-sam" -name '*.md'; find "$root/fibmalloc-core/src" -name '*.rs'; } | sort )
  # An empty list here means the tree does not look like this project (wrong root, stripped worktree, or a
  # docs directory that failed to check out). Reporting `0 citations` and exiting 0 in that state is a
  # green result produced by checking nothing, which is the exact defect this script was rewritten to
  # remove, and it recurred a third time within an hour of the fix - a copy of this script run from a
  # scratch directory printed `0 citations` at rc 0 because its `$root` held no docs at all. Exit 2 so the
  # caller has to say citations_checked=0 rather than implying a pass.
  if [ ${#docs[@]} -eq 0 ]; then
    echo "check-citations: no citing documents found under $root; nothing to check (this is a skip, not a pass)" >&2
    exit 2
  fi
fi

tmp=$(mktemp -d "${TMPDIR:-/tmp}/citations-sam.XXXXXX") || exit 2
trap 'rm -rf "$tmp"' EXIT

oor=0; unvendored=0; absent=0; scanned=0
quote_spans=0; quote_mismatch=0
is_cxx() { case "$1" in *.hpp|*.h|*.cpp|*.cc|*.cxx) return 0 ;; *) return 1 ;; esac; }
# A backtick cannot be written inline in a case pattern without inviting command substitution.
BT='`'
for doc in "${docs[@]}"; do
  [ -f "$doc" ] || { echo "skip (no such file): $doc"; continue; }
  rel=${doc#"$root/"}
  lineno=0
  while IFS= read -r line || [ -n "$line" ]; do
    lineno=$((lineno + 1))
    case "$line" in *citation-check:ignore*) continue ;; esac
    quote_row=
    # Table rows are skipped: a cell's identifier is not a quotation of the row's single coordinate.
    # Leading whitespace is trimmed rather than matched with a wildcard, because a pattern loose enough to
    # allow indentation would also skip any prose line that merely contains a pipe character.
    trimmed=${line#"${line%%[![:space:]]*}"}
    case "$trimmed" in "|"*) ;; *"$BT"*) quote_row=$line ;; esac
    printf '%s\n' "$line" | grep -oE "$cite_re" | sort -u > "$tmp/cited" || true
    # The span check is only sound when one citation anchors the line. Two or more means the backticked
    # identifiers may belong to any of them, and a table row names a whole group of lines. Counted with
    # builtins over an array, because a `grep -c` here would add one subprocess per document line and this
    # script was already measured at 61s mostly spent in process spawn.
    if [ -n "${quote_row:-}" ]; then
      mapfile -t cite_arr < "$tmp/cited"
      nnum=0
      for _c in "${cite_arr[@]}"; do case "$_c" in *:[0-9]*) nnum=$((nnum + 1)) ;; esac; done
    else
      nnum=0
    fi
    while read -r cite; do
      [ -n "$cite" ] || continue
      file=${cite%%:*}
      spec=${cite#"$file:"}
      [ "$spec" = "$cite" ] && spec=   # filename only, no line number: nothing to range-check
      scanned=$((scanned + 1))
      # `README.md` and `build.rs` exist on both sides of this project, and a doc that cites one by bare
      # name may mean upstream's or ours, which differ in length by a few hundred lines. No lengths are
      # written down here, on purpose: an earlier revision pinned ours at a specific count and it went
      # stale the moment the file gained a docs index entry, and a stale number in a comment is worse
      # than none because it reads as verified. Picking one root by search order was the actual bug, and
      # it reported false OUT_OF_RANGEs against perfectly good citations. So a bare name is checked
      # against EVERY file it could mean, and only counts as a violation when it is out of range in all
      # of them - which is the claim that actually matters, since a fabricated line number fails no
      # matter which file the author meant.
      # Not a pipeline: a pipe would run the function in a subshell and its cache writes would vanish when
      # the subshell exited, so every line would pay the full search again. The wrapper already sorts and
      # dedups, hence no `sort` here either.
      resolve_candidates "$file" > "$tmp/cands"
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
      # --- QUOTE_MISMATCH -------------------------------------------------------------
      # Content agreement for the one case where a line-numbered citation and a backticked identifier
      # clearly belong together. Runs only when the whole line has exactly one numbered citation and that
      # citation names a single line, since otherwise it is guesswork which coordinate an identifier came
      # from. Deliberately narrow, and stated as such at the top of this file.
      if [ -n "${quote_row:-}" ] && [ "$nnum" = 1 ] && [ -n "$spec" ]; then
        case "$spec" in
          *[-,+–]*) ;;   # a range or list anchors several lines; not a single-line quotation
          *)
            first=$(printf '%s' "$spec" | grep -oE '[0-9]+' | head -1)
            rest=$quote_row
            while :; do
              inner=${rest#*"$BT"}
              [ "$inner" != "$rest" ] || break
              span=${inner%%"$BT"*}
              rest=${inner#*"$BT"}
              [ -n "$span" ] || continue
              [ "$span" = "$cite" ] && continue
              # Tokenise spans for C++ targets only. Requiring a bare identifier upstream meant
              # `madvise(MADV_POPULATE_WRITE)` was never compared, so a fabricated macro inside a call - the
              # defect this screen was written to find, and the one chicken's pre-fix arena.rs actually
              # contained - passed invisibly. Tokenising with parameter expansion only, because a grep per
              # token is what made the un-memoised version slow. The first accepted token that cannot be
              # found is reported once: the backtick is a single claim, so one line must not yield two.
              #
              # Measured, and the measurement is why this is C++-only. Tokenising Rust spans too took the
              # tree from 128 spans / 24 mismatches to 324 / 82, and almost all of that was junk: `runs.rs`
              # yielded the token `runs`, `config::PAGE_SIZE` yielded `config`, and `CLASS_SMALL/MEDIUM/LARGE`
              # yielded `MEDIUM`. Rust citation grammar is paths and prose shorthand, not expressions, so the
              # old bare-identifier rule stays there and only the language that actually motivated the change
              # gets the wider net.
              if is_cxx "$target"; then
                # An expression span (one holding punctuation) quotes code; a bare one usually just names a
                # thing being discussed. That distinction is load-bearing: our Rust constants are SCREAMING_CASE
                # too, so accepting a bare `FIB_GUARD` or `SHEET_ALIGN` against a C++ line flagged prose saying
                # "it is *not* FIB_GUARD, `config_fib.hpp:40` gives ..." as a fabrication. Writing a call is a
                # claim to be quoting code; naming a constant is not.
                expr_span=
                case "$span" in *[!A-Za-z0-9_]*) expr_span=1 ;; esac
                tok=$span
                while [ -n "$tok" ]; do
                  lead=${tok%%[A-Za-z0-9_]*}
                  tok=${tok#"$lead"}
                  [ -n "$tok" ] || break
                  id=${tok%%[!A-Za-z0-9_]*}
                  tok=${tok#"$id"}
                  [ ${#id} -ge 4 ] || continue
                  # A token ending in `_` is a join artefact of a wildcard in prose, not a symbol claim:
                  # `__default_*` tokenises to `__default_` and `MEMBARRIER_CMD_*` to `MEMBARRIER_CMD_`, and
                  # neither string is a name anybody could find on a line. Skipping them keeps the writer's
                  # intent ("the __default_ family") from reading as a fabrication.
                  case "$id" in *_ ) continue ;; esac
                  case "$id" in
                    __*) ;;
                    [A-Z]*[A-Z0-9]_*[A-Z0-9]*)
                      # all-caps with an underscore, and only in parenthesised position - as a callee or an
                      # argument. Writing `madvise(MADV_POPULATE_WRITE)` is a claim to be quoting code, and
                      # that is the defect this exists for. Looser forms were measured and rejected: bare
                      # `DIRECT_CACHE_BINS == 8` and `!RUN_BATCH` name a *concept* the cited line relates to
                      # rather than quoting it, and `pub const CLASS_DEMAND: [usize; FIB_CLASSES]` is Rust
                      # written against a C++ line. Note the macro is the ARGUMENT there, so `lead` (the
                      # characters consumed before this token) must end in `(`; testing only what follows
                      # would have missed the exact case that motivated the change.
                      [ -n "${expr_span:-}" ] || continue
                      case "$lead${tok:0:1}" in *\(* | *\)* ) ;; *) continue ;; esac
                      case "$id" in *[a-z]*) continue ;; esac ;;
                    *) continue ;;
                  esac
                  quote_spans=$((quote_spans + 1))
                  if sed -n "${first}p" "$target" | grep -Fqw -- "$id"; then continue; fi
                  lo=$(( first - 12 )); [ "$lo" -lt 1 ] && lo=1
                  hi=$(( first + 12 )); [ "$hi" -gt "$max_lines" ] && hi=$max_lines
                  # Nearby counts: citing a member line while naming the enclosing struct is normal prose.
                  if sed -n "${lo},${hi}p" "$target" | grep -Fqw -- "$id"; then continue; fi
                  note=in_file
                  grep -Fqw -- "$id" "$target" || note=absent_from_file
                  echo "QUOTE_MISMATCH $rel:$lineno -> $cite [$id] in \`$span\` not on or near that line ($note)"
                  quote_mismatch=$((quote_mismatch + 1))
                  break
                done
                continue
              fi
              # Rust and other targets: the original bare-identifier rule, unchanged.
              case "$span" in *[!A-Za-z0-9_]*) continue ;; esac
              [ ${#span} -ge 4 ] || continue
              case "$span" in __*) continue ;; esac
              id=$span
              quote_spans=$((quote_spans + 1))
              if sed -n "${first}p" "$target" | grep -Fqw -- "$id"; then continue; fi
              lo=$(( first - 12 )); [ "$lo" -lt 1 ] && lo=1
              hi=$(( first + 12 )); [ "$hi" -gt "$max_lines" ] && hi=$max_lines
              if sed -n "${lo},${hi}p" "$target" | grep -Fqw -- "$id"; then continue; fi
              note=in_file
              grep -Fqw -- "$id" "$target" || note=absent_from_file
              echo "QUOTE_MISMATCH $rel:$lineno -> $cite [$id] not on or near that line ($note)"
              quote_mismatch=$((quote_mismatch + 1))
            done
            quote_row=
          ;;
        esac
      fi
      if [ "${SHOW:-0}" = 1 ]; then
        first=$(printf '%s' "$spec" | grep -oE '[0-9]+' | head -1)
        [ -n "$first" ] && printf '   %-30s %s\n' "$cite" \
          "$(sed -n "${first}p" "$target" | sed 's/^[[:space:]]*//' | cut -c1-92)"
      fi
    done < "$tmp/cited"
  done < "$doc"
done

echo "check-citations: $scanned citations; out_of_range=$oor unvendored=$unvendored absent=$absent quote_spans=$quote_spans quote_mismatch=$quote_mismatch"
if [ "$oor" -ne 0 ]; then
  echo "check-citations: FAILED ($oor citation(s) point past the end of an existing file)" >&2
fi
# quote_mismatch gates only when asked for, until its residual false-positive rate is measured at zero.
if [ "${FATAL_QUOTES:-0}" = 1 ] && [ "$quote_mismatch" -ne 0 ]; then
  echo "check-citations: FAILED ($quote_mismatch quote(s) not matching the cited line)" >&2
  exit 1
fi
exit $((oor > 0))

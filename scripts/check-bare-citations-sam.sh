#!/usr/bin/env bash
# Range-check and *display* the bare `:NNN` citations the filename-qualified citation gate cannot see.
#
# Why this exists. The retired cited-line drift gate collected with
#   grep -rnoE '[A-Za-z_][A-Za-z0-9_-]*\.(rs|md|cpp):[0-9]+'
# and `check-citations-sam.sh:201` (used at `:243`) with a regex that also requires a filename extension.
# Neither the retired drift gate nor `check-citations-sam.sh` can see a bare `:NNN`. Measured on
# `fibmalloc-core/src/arena.rs` as landed: 797 bare `:NNN`
# against 169 citations carrying both a filename and a line number, so 83% of that file's citations are in a
# form no gate parses. (A looser count of filename *mentions* gives 207, but 38 of those have no line number
# to check.) Drift also could not collect `.hpp` even qualified, because its extension set was
# `rs|md|cpp`, which excludes 56 of the 169 numbered citations (54 `.hpp`, 2 `.h`). Verified by injection
# rather than by reading (citation-check:ignore): in a synthetic tree, a probe line citing an impossible
# qualified line gave OUT_OF_RANGE, while the next line citing the same number bare gave nothing and was not
# counted.
# The drift script admitted both limits in its own header, and retired with them: it could not see a bare
# continuation at all. See lesson 30a,
# `docs-sam/fibmalloc-phase4-ordering-sam.md`.
#
# What it checks and what it does not. Existence only: does some file exist that could hold the cited line.
# Whether that line *says* what the prose claims is a judgement, which is what --show is for: it prints the
# citing text beside the target text so the comparison happens from evidence in one pass instead of from
# recall. A clean run means "no citation points outside every file this document could mean", not "the
# citations are correct".
#
# Bare resolution. A bare `:NNN` inherits the most recent filename at or before it, which is the convention
# `arena.rs` states for itself at `:31`. That inheritance is a guess, so a bare cite that misses its anchor is
# not called an error: it is retried against every file the document cites by name, and reported as
# ANCHOR_MISS (not fatal) when another cited file holds it. Only a line number no cited file can hold is a
# RANGE_FAIL. Reporting anchor misses as failures produced 61 spurious rows in an earlier draft of this
# script, which is the crying-wolf failure `check-citations-sam.sh:38` warns about.
#
# Limits, stated because a gate that hides its own coverage is worse than no gate:
#   - a `:NNN` before any filename appears in the file is UNANCHORED (counted, not silently skipped);
#   - `HH:MM` is skipped by requiring the colon not to follow a digit;
#   - ANCHOR_MISS recovery can mask a citation that is in range somewhere but meant for a different file,
#     which is why --show prints both the anchor and the file that actually holds the line;
#   - existence only, as above.
#
# Usage:
#   scripts/check-bare-citations-sam.sh                        # arena.rs: summary + every problem
#   scripts/check-bare-citations-sam.sh --from 2118 --to 2140   # one block, with resolved target text
#   scripts/check-bare-citations-sam.sh --show                 # every citation in the file
# Exit: 0 clean, 1 problems found, 2 usage or environment error.

set -u
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)

# Same discovery order as check-citations-sam.sh:101, so the two tools cannot resolve different trees.
find_upstream() {
  local d=$1 c
  while [ -n "$d" ] && [ "$d" != "/" ]; do
    for c in "$d/fibmalloc-upstream-sam" "$d/../fibmalloc-upstream-sam"; do
      [ -d "$c" ] && { printf '%s\n' "$(readlink -f -- "$c")"; return 0; }
    done
    d=${d%/*}
  done
  return 1
}
up=${UPSTREAM:-$(find_upstream "$root" || true)}
if [ -z "$up" ] || [ ! -d "$up" ]; then
  echo "check-bare-citations: upstream tree not found from $root (set UPSTREAM=...)" >&2
  exit 2
fi

exts=" hpp h hh cpp cc cxx rs md toml txt sh py yml yaml json "
# Nothing is read out of `check-citations-sam.sh` any more. An earlier revision extracted that file's `cite_re=`
# and exited 2 on an empty extraction, making this gate depend on that script while never using its value: no line
# below expands `CITE_RE`, and the patterns are not equivalent (port doc 4.2). A/B on the live corpus at `0fa47c9`:
# a corrupt `cite_re='BROKEN(((X'` gave a byte-identical run, and deleting that file leaves this sweep at rc 0.
# Token patterns live inline in the two awk passes below, passed via `-v` because gawk 5.4.1 mis-parses an
# anchored alternation inside a program with a bracket class containing `/`. A `tok_re` variable here was passed to
# nothing and is gone. The second awk's pattern also matches a bare `:NNN`, which is the whole point of this gate;
# the `exts` list above is what restricts a name to a citable file.

scanned=0; sum_total=0; sum_bad=0; any_bad=0
show=0; lo=1; hi=0; files=(); ranged=0; explicit=0
while [ $# -gt 0 ]; do
  case "$1" in
    --show|-s) show=1; shift ;;
    --from) [ $# -ge 2 ] || { echo "--from needs a value" >&2; exit 2; }; lo=$2; ranged=1; shift 2 ;;
    --to)   [ $# -ge 2 ] || { echo "--to needs a value" >&2; exit 2; }; hi=$2; ranged=1; shift 2 ;;
    --file) shift; [ $# -ge 1 ] || { echo "--file needs a value" >&2; exit 2; }; files+=("$1"); explicit=1; shift ;;
    -h|--help) sed -n '1,50p' "$0"; exit 0 ;;
    *) files+=("$1"); explicit=1; shift ;;
  esac
done
# Default to tracked *landed* sources and docs, not one file. Naming arena.rs alone was a bug in an earlier
# draft: the summary then read as a repo-wide pass while the other files that carry citations were never
# opened, which is the silent-undercoverage failure lesson 20 is about. Measured: 34 of the 42 files this
# sweep opens have at least one filename-qualified citation. A caller who names files gets the zero-citation
# guard below; a sweep skips files that legitimately have nothing to check.
#
# probes-sam is deliberately NOT in the fatal set, and that is a stated scope limit rather than an oversight.
# It is the quarantine area created by c54f1eb to keep recovered work from being lost, and its citations were
# written against a different upstream reading: arena-recovered-sam.rs has seven `config_fib.hpp` citations,
# two of them past that file's 127 lines (`:263` -> :160-163, `:331` -> :143), and at least one of the five
# in range points at the wrong construct - `:329` cites `config_fib.hpp:97` for a claim about claims
# scrubbing, and that line is `inline u32 __oom_budget{};`. Making recovery scratch a build failure would
# block landed work on notes that are scheduled to be rewritten. Name the file to check it.
if [ ${#files[@]} -eq 0 ]; then
  while IFS= read -r f; do files+=("$root/$f"); done < <(
    git -C "$root" ls-files -- 'fibmalloc-core' 'docs-sam' 'scripts' \
      | grep -E '\.(rs|md|sh|toml)$' | grep -v '^probes-sam/' || true)
fi
[ "$hi" -gt 0 ] || hi=2147483647
# A whole-file dump of every resolved citation is 965 rows nobody reads, so --show is opt-in there. When the
# caller has named a range they are looking at a specific block, which is the intended workflow: write a block,
# run --from/--to over it, read the rows. So a range implies showing.
[ "$ranged" = 1 ] && show=1

declare -A LINES=() BEST=()   # name -> longest line count and the path that gave it, keyed both by basename
                                # and by any directory-qualified path as written (parent shell only)

# Longest line count over EVERY path a citation could mean, upstream first then ours - the candidate order of
# check-citations-sam.sh:151. Taking only the first match was a bug in an earlier draft: a basename that
# exists twice is valid against the longer copy, and the existing gate likewise accepts a citation if any
# candidate is in range. Also returns the longest candidate path for --show. Prints `<name>\t<len>\t<path>`,
# or nothing when no candidate resolves.
# It used to cache by assigning to associative arrays, but callers need it in a command substitution to
# capture its output, and a subshell's assignments are discarded, so nothing was ever remembered: every later
# lookup saw the name as unresolved on a tree where both gates were green. Caching therefore happens in the
# caller, once per name. I am not restating the counts that produced here; they were read off a draft I have
# since rewritten, and an exact number I cannot reproduce is worse than a mechanism I can.
resolve_name() {
  local f=$1 base rel=${1#fibmalloc-upstream-sam/} m=0 l best="" p
  local -a cands=()
  case "$rel" in */*)
    [ -f "$root/$rel" ] && cands+=("$root/$rel")
    [ -f "$up/$rel" ] && cands+=("$up/$rel")
    [ -f "$rel" ] && cands+=("$rel")
    f=${rel##*/}
    ;;&
  *)
    for base in "$up" "$up/src" "$up/tests" "$up/benches" "$up/scripts" "$up/external" \
                "$root/fibmalloc-core/src" "$root/fibmalloc-core/tests" "$root/probes-sam" "$root"; do
      [ -f "$base/$f" ] && cands+=("$base/$f")
    done
    ;;
  esac
  # A path written with directory segments is an explicit statement about which file is meant, and the
  # basename lookup below cannot honour that: `Cargo.toml` resolves to whichever `Cargo.toml` is longest,
  # which is not the one the author named. So an exact-path hit wins outright, and only an unqualified
  # basename is allowed to fall through to the candidate search.
  if [[ "$1" == */* ]]; then
    for p in "$root/$1" "$up/$1" "$1"; do
      [ -f "$p" ] || continue
      printf '%s\t%s\t%s\t%s\n' "$f" "$(wc -l < "$p")" "$p" "$1"
      return 0
    done
  fi
  for p in "${cands[@]:-}"; do
    [ -n "$p" ] && [ -f "$p" ] || continue
    l=$(wc -l < "$p")
    if [ "$l" -gt "$m" ]; then m=$l; best=$p; fi
  done
  [ "$m" -gt 0 ] || return 0
  printf '%s\t%s\t%s\t%s\n' "$f" "$m" "$best" "$1"
}

tmp=$(mktemp -d "${TMPDIR:-/tmp}/bare-cite-sam.XXXXXX") || exit 2
trap 'rm -rf "$tmp"' EXIT

for src in "${files[@]}"; do
  [ -f "$src" ] || { echo "check-bare-citations: no such file: $src" >&2; exit 2; }
  name=${src#"$root/"}

  : > "$tmp/cited_len"   # per-file: it is the recovery set, and a leftover name from a previous file would
                          # let a bad citation in this one be "recovered" against a file that one cites
  # Pass 1: every dotted name the file contains (cited or merely mentioned), resolved once each, in THIS shell
  # so the tables survive. ~40 names per file, so the cost is bounded and the subshell trap is avoided.
  # The token may carry directory segments (`fibmalloc-core/Cargo.toml:27`). An earlier version of this
  # regex had no `/` in its character class, so it matched the tail of such a path as a bare filename and
  # resolved `fibmalloc-core/Cargo.toml:27` against the 24-line root `Cargo.toml`, reporting a true citation
  # as RANGE_FAIL. Keying by basename hid the collision because two manifests share one basename.
  awk -v exts="$exts" -v tokre='[A-Za-z0-9_+/.-]*[.][A-Za-z]+(:[0-9]+)?' '
    { rest = $0
      while (match(rest, tokre)) {
        tok = substr(rest, RSTART, RLENGTH); f = tok; sub(/:.*/, "", f)
        dot = index(f, "."); ext = substr(f, dot + 1)
        if ((" " exts " ") ~ (" " ext " ")) print f
        rest = substr(rest, RSTART + RLENGTH)
      } }' "$src" | sort -u > "$tmp/names"
  while IFS=$'\t' read -r f m p written; do
    [ -n "${f:-}" ] || continue
    # The basename entry keeps the longest candidate, which is what bare `:NNN` resolution needs (unchanged
    # behaviour). The as-written entry is separate, so `fibmalloc-core/Cargo.toml:27` is checked against the
    # manifest the author actually named even when another file shares its basename.
    if [[ "$written" == */* ]] && { [ -z "${LINES[$written]+x}" ] || [ "$m" -gt "${LINES[$written]}" ]; }; then
      LINES[$written]=$m; BEST[$written]=$p
    fi
    if [ -z "${LINES[$f]+x}" ] || [ "$m" -gt "${LINES[$f]}" ]; then
      LINES[$f]=$m; BEST[$f]=$p
    fi
    printf '%s\t%s\n' "$f" "$m" >> "$tmp/cited_len"
  done < <(while IFS= read -r f; do resolve_name "$f"; done < "$tmp/names")

  # Pass 2: emit every citation-shaped token in document order, one per line, prefixed with its line number.
  # A single awk invocation (rather than a pipeline per line) keeps this fast enough to run before every land.
  # Time-of-day strings are blanked first so `07:36` is not read as a citation for line 36.
  awk -v lo="$lo" -v hi="$hi" -v tokre='[A-Za-z0-9_+/.-]*[.][A-Za-z]+(:[0-9]+)?|:[0-9]+' '
    /citation-check:ignore/ { next }        # prose *about* a bad citation is not a citation to check
    {
      gsub(/[0-9][0-9]?:[0-9][0-9](:[0-9][0-9])?/, " ")     # HH:MM and HH:MM:SS
      line = $0
      rest = line
      off = 0
      while (match(rest, tokre)) {
        tok = substr(rest, RSTART, RLENGTH)
        prev = (RSTART == 1) ? (off == 0 ? " " : substr(line, off, 1)) : substr(rest, RSTART - 1, 1)
        if (NR >= lo && NR <= hi) printf "%d\t%s\t%s\n", NR, tok, (prev ~ /[0-9]/ ? "PREDIGIT" : "")
        off = off + RSTART + RLENGTH - 1
        rest = substr(rest, RSTART + RLENGTH)
      }
    }
  ' "$src" > "$tmp/tokens" || exit 2

  total=0; bad=0; unanch=0; novend=0; recovered=0; ctx=""
  while IFS=$'\t' read -r lineno tok predigit; do
    [ -n "${tok:-}" ] || continue
    # A token containing a dot is a filename (qualified or a bare mention); one without is a bare :NNN.
    # Written as a case pattern rather than `[ "$tok" = "${tok#.}" ]`, because in glob context `.` matches any
    # single character, so that test is true for every token and would route bare cites into the file branch.
    case "$tok" in
      *.*)
        ;;
      *)
        # bare :NNN
        [ -z "$predigit" ] || continue          # preceded by a digit: not a citation
        num=${tok#:}
        case "$num" in ""|*[!0-9]*) continue ;; esac
        total=$((total + 1))
        if [ -z "$ctx" ]; then
          unanch=$((unanch + 1))
          printf 'UNANCHORED %s:%s bare :%s (no filename earlier in the file)\n' "$name" "$lineno" "$num"
          continue
        fi
        # Table lookup in this shell: pass 1 already resolved every dotted name the file contains.
        if [ -n "${LINES[$ctx]+x}" ] && [ "$num" -le "${LINES[$ctx]}" ] && [ "$num" -gt 0 ]; then
          if [ "$show" = 1 ]; then
            p=${BEST[$ctx]}
            printf '%5s  BARE %-16s -> %-28s | %s\n' "$lineno" "$ctx:$num" "${p#"$root/"}" "$(sed -n "${num}p" "$p")"
          fi
          continue
        fi
        # Anchor misses it. Retry against every file this document cites by name.
        hit=$(awk -F'\t' -v n="$num" '$2+0 >= n {print $1; exit}' "$tmp/cited_len")
        if [ -n "${hit:-}" ]; then
          recovered=$((recovered + 1))
          if [ "$show" = 1 ]; then
            p=${BEST[$hit]}
            printf '%5s  BARE %-16s -> %-28s | %s   [ANCHOR_MISS: %s holds %s lines]\n' \
              "$lineno" "$ctx:$num" "${p#"$root/"}" "$(sed -n "${num}p" "$p" 2>/dev/null)" \
              "$ctx" "${LINES[$ctx]:-0}"
          fi
          continue
        fi
        if [ -z "${LINES[$ctx]+x}" ]; then
          novend=$((novend + 1))
          [ "$show" = 1 ] && printf 'UNVENDORED %s:%s bare :%s (anchor %s unresolvable)\n' "$name" "$lineno" "$num" "$ctx"
          continue
        fi
        bad=$((bad + 1))
        printf 'RANGE_FAIL %s:%s BARE :%s (anchor %s and no other cited file holds it)\n' "$name" "$lineno" "$num" "$ctx"
        continue
        ;;
    esac
    # Dotted: a filename (possibly with directory segments), optionally qualified with :NNN.
    f=${tok%%:*}
    ext=" ${f##*.} "
    # An unrecognised extension is C++ member syntax (`r.capacity`, `w.tree`), not a file. Treating it as one
    # silently re-anchors every later bare cite, which produced 537 bogus unvendored rows in an earlier draft.
    case "$exts" in *"$ext"*) ;; *) continue ;; esac
    ctx=$f
    [ "$tok" != "$f" ] || continue              # named but not cited: re-anchor only, does not count
    num=${tok##*:}
    total=$((total + 1))
    if [ -z "${LINES[$f]+x}" ]; then
      novend=$((novend + 1))
      [ "$show" = 1 ] && printf 'UNVENDORED %s:%s cites %s:%s\n' "$name" "$lineno" "$f" "$num"
    elif [ "$num" -gt "${LINES[$f]}" ] || [ "$num" -le 0 ]; then
      bad=$((bad + 1))
      printf 'RANGE_FAIL %s:%s QUAL %s:%s (max candidate length %s)\n' "$name" "$lineno" "$f" "$num" "${LINES[$f]}"
    elif [ "$show" = 1 ]; then
      p=${BEST[$f]}
      printf '%5s  QUAL %-16s -> %-28s | %s\n' "$lineno" "$f:$num" "${p#"$root/"}" "$(sed -n "${num}p" "$p")"
    fi
  done < "$tmp/tokens"
  printf 'check-bare-citations: %s in %s; range_fail=%d unanchored=%d unvendored=%d anchor_miss=%d\n' \
    "$total" "$name" "$bad" "$unanch" "$novend" "$recovered"
  printf '  existence only, not correctness\n'
  # A scan that found nothing is a broken scan, not a clean file. This is the exit-0-having-examined-nothing
  # failure the other gates had (lesson 20) and this script must not reproduce: an awk or regex regression would
  # otherwise look like success.
  # Only when a caller named the file. A sweep over every tracked source includes files that carry no
  # citation at all - lib.rs, sync.rs, test_lock.rs, region_test.rs, va_test.rs, and
  # check-topology-footprint-sam.sh - and a zero there is correct, not a broken scanner.
  if [ "$total" -eq 0 ] && [ "$explicit" = 1 ]; then
    printf 'check-bare-citations: ZERO citations in %s, the scanner is not working\n' "$name" >&2
    exit 2
  fi
  scanned=$((scanned + 1)); sum_total=$((sum_total + total)); sum_bad=$((sum_bad + bad))
  # Not `|| exit 1`. Doing that aborted the sweep at the first failing file, so the files after it were never
  # opened and the aggregate line never printed: a repo-wide run reported 35 of 42 files and looked like a
  # partial pass rather than an incomplete one. Record the worst case and finish the list.
  [ "$bad" -eq 0 ] || any_bad=1
done
printf 'check-bare-citations: %s file(s) scanned, %s citation(s), %s range failure(s)\n' \
  "$scanned" "$sum_total" "$sum_bad"
# A sweep that opened its whole file list and found nothing is the same silent-success failure as an empty
# single-file run, just at aggregate scale: an awk or tokenizer regression yields zero citations
# repo-wide. Guarded on scanned rather than on ${#files[@]}, because zero files opened is also exit 2.
[ "$scanned" -gt 0 ] || { printf 'check-bare-citations: opened no files\n' >&2; exit 2; }
[ "$sum_total" -gt 0 ] || { printf 'check-bare-citations: ZERO citations across %s files\n' "$scanned" >&2; exit 2; }
[ "$any_bad" = 1 ] && exit 1
exit 0

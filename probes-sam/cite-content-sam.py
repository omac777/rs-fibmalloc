#!/usr/bin/env python3
r"""Screen code citations for CONTENT agreement, not just line-range existence.

Why this exists: `scripts/check-citations-sam.sh` verifies a cited line EXISTS. It cannot tell whether the
line still says what the surrounding prose claims. That gap is not theoretical - in this lane's `arena.rs`
a comment justified the width of `window * 0x9e3779b9u` by citing arena.hpp lines whose text did not
support it, another named a libc macro that appears nowhere in the header, and a third gave a line number
that belonged to a function signature rather than the comment being quoted. All three were in range and
passed the existing checker, and the files had already been reported green.

Method, deliberately narrow so the output is worth reading:
  - look only at lines carrying exactly ONE bare `:NNN` citation, because a line citing a range or several
    sites cannot be attributed to one target without parsing prose;
  - look only at backticked text that contains code punctuation (`(`, `)`, `=`, `;`, `{`, `}`, `->`), since
    prose in backticks is not a quote of the source;
  - require the quoted text to appear verbatim on the cited line;
  - when it does not, report whether it appears within +/-6 lines, which distinguishes an off-by-N slip
    from a citation pointing at unrelated code.

Yield measured on this lane, the reason to run it rather than trust re-reading: it currently reports 65
quotes screened and 18 candidates on `arena.rs` + `arena_test.rs`. Those 18 are mostly false positives (the
quoted text spanning two citations, naming a Rust idiom instead of C++, or citing a second file such as
fib_runs.hpp). The counts move as the files are edited, which is the point - run it, do not quote a stale
number.

What it actually caught, measured rather than asserted, because the title of the commit that added this file
claimed it "found the last three defects" and that was wrong by a factor of three. The three defects were a
false 32-bit-multiply justification in `hint_index`, a libc macro name that appears nowhere in the header, and
a `:64` that should have been `:66`. Re-running this screen against the pre-fix file - this lane's commit
"Correct three false claims I made in comments, and two bad citations", at its parent - flags exactly ONE of
the three, the macro: it reports the quoted
`madvise(MADV_POPULATE_WRITE)` against a cited line whose text is `populate_write = false;`. The other two
are invisible to this method by construction, and the boundary matters more than the hit rate:

  - The multiply claim sat on a line carrying NO bare `:NNN` at all; the prose cited the range and `:74` on
    OTHER lines. A screen keyed on the citation sitting on the same line as the quote cannot see it. That
    defect came from reasoning about C++ integer promotion, then was settled by compiling a
    `sizeof(uintptr_t{} * 0x9e3779b9u) == 8` static assert into `probes-sam/chunk-layout-sam.cpp`.
  - The `:64` slip sat in `arena_test.rs`, on a line whose only backticked span IS the citation itself; the
    quoted C++ comment text is inside double quotes, which this screen does not parse. It surfaced from
    re-reading the cited line while checking something else.

So this is a cheap net for verbatim-quote drift, not a completeness argument. Its blind spots are plain-prose
claims with no same-line citation, double-quoted prose, and multi-citation lines, which are not rare here:
counting lines that carry at least one bare `:NNN`, `arena.rs` has 106 multi-citation ones out of 232 (46%)
and `arena_test.rs` 8 out of 26 (31%), so the single-citation filter needed to attribute a quote at all
discards nearly half the citing lines in the module.

Not wired into the gate, and NOT redundant with the QUOTE_MISMATCH stage that master `dde58f4` added, for
reasons measured rather than assumed. Three differences, in order of how much they matter:

  1. Reach. The checker extracts citations with `cite_re`, which requires a FILENAME before the colon. Per
     line, `arena.rs` has 232 lines carrying a bare `:NNN` and of those 205 have no filename-qualified
     citation on them at all (94 lines are qualified, 27 carry both); `arena_test.rs` is 26 bare-only out of
     26. Proven by injection: a single line holding both a qualified and a bare out-of-range reference yields
     exactly one `OUT_OF_RANGE`, for the qualified form, and the citation count rises by one rather than two.
     Most of this module's citations are outside the shipped stage's text entirely.
  2. What counts as a quote. `dde58f4` takes a span only if it is a bare identifier (`case "$span" in
     *[!A-Za-z0-9_]*) continue ;; esac`) and only if the name's namespace matches the target's language: for
     a C++ target it keeps names beginning `__` and drops the rest, so that prose citing an upstream line
     while naming the Rust type it became is not blamed. `madvise(MADV_POPULATE_WRITE)` fails the first test
     on its parentheses, and bare `MADV_POPULATE_WRITE` fails the second for want of a `__` prefix. Measured
     on the pre-fix `arena.rs`: the shipped checker reports `quote_spans=42 quote_mismatch=11` with no mention
     of the macro, and rewriting that span to the bare identifier leaves both counts byte-identical, which
     shows it is filtered before comparison rather than compared and passed. Mine asks only whether the quoted
     expression appears on the cited line, so it catches the one case the shipped rule cannot see.
  3. Defaults. The shipped stage is docs-only unless files are named explicitly, while this screen defaults
     its targets to the two arena sources and its header to `src/arena.hpp`, so the arena module is covered
     with no arguments.

The shipped stage is fatal under `FATAL_QUOTES=1` and has a `SELFTEST=1` fixture asserting 4 spans and 2
mismatches, neither of which this file has, so the answer is both rather than one: it gates, this screens.
Kept in the repo rather than a scratch directory so every claim above can be re-run.

Separate, bigger gap found while checking whether this even applies to the lane's own files:

  The gate invokes the checker with NO arguments (`"$PROJECT_DIR/scripts/check-citations-sam.sh" > "$CITE_LOG"`
  in `run-gates-sam.sh`), and with no arguments the checker falls back to docs only: `docs=("$@")` is followed
  by `mapfile -t docs < <(find "$root/docs-sam" -name '*.md' | sort)`. That scope is intentional - the usage
  block documents "default: every docs-sam/*.md" and the gate stage comment calls it "Doc citations", because
  the stage was added after three phase-4 *documents* shipped false references. The gap is the consequence,
  not the design: nothing in the pipeline checks a citation inside `fibmalloc-core/src/*.rs`, so the gate's
  pass line reporting 1609 citations with `out_of_range=0` says nothing about this lane's 152 source
  citations. Proven, not inferred: appending a deliberately impossible out-of-range arena.hpp comment to
  `arena.rs` left the default invocation reporting the full docs count with `out_of_range=0`, while the same
  checker handed the file explicitly reported `OUT_OF_RANGE` against the injected line, `out_of_range=1`, and
  exited 1. The injection was then reverted and `git status` confirmed clean. Re-verified rather than copied
  forward at each rebase, because these figures have already moved twice, once for `f0b395b` and once for
  `def112d` adding documents.

  Two consequences. (1) Source citations need the explicit form, which is what this lane uses:
  `bash scripts/check-citations-sam.sh fibmalloc-core/src/arena.rs \
      fibmalloc-core/src/arena_test.rs probes-sam/chunk-layout-sam.cpp`
  which gives 169 citations, out_of_range=0, unvendored=21 (dropping the probe file gives 152 for the two
  `src` files alone, and `arena.rs` by itself gives 131). (2) A lane that quotes the gate's citation count as
  evidence for its own `.rs` files is quoting a number that does not include them. Any commit message in this
  repo that does that, including ones written in this lane, should be read as covering docs only.

  The worktree-skip problem described in an earlier revision of this file is FIXED, and was fixed by someone
  else, so it is recorded here as closed rather than repeated as open. Two bugs compounded: the old
  one-level `$root/../../` guess did not resolve from a linked worktree at this nesting depth, and
  `run-gates-sam.sh` then mapped exit 2 to `CITE_RC=0`, so a run that checked nothing printed `citations=0`
  exactly as a clean run does. Master `f0b395b` replaced the guess with the `find_upstream` walk, which feeds
  `up=${UPSTREAM:-$(find_upstream "$root" || true)}` and only reaches the `exit 2` branch when the tree is
  genuinely absent, and it made the skip loud: the gate scrapes the summary line into `CITE_CHECKED`, prints
  `citations -> SKIPPED, vendored upstream tree absent; NO citation was checked` and appends
  `CITATIONS SKIPPED` to the summary, and both the `=== assertions:` line and `PIPELINE_COMPLETE` carry
  `citations_checked=N` beside `citations=N`, so a skip reads `citations=0 citations_checked=0` against a real
  clean pass of `citations_checked=1609`. Verified here: the explicit form above now resolves the vendored
  tree with `UPSTREAM` unset, which it did not before.

  Also verified while re-checking, because a claim in an earlier draft of this paragraph was wrong: the
  checker does NOT read its document list from stdin. `docs=("$@")` falls back to the `find` above and nothing
  else consumes stdin - the inner `while read -r cite` drains the per-line grep output held in `$tmp/cited`.
  A default scan just takes about 86 seconds, measured 86s wall, because the loop spawns several subprocesses
  per line and then per citation. That cost, not a block, is what looked like a hang.

  One more defect, found by observing a run rather than reading for it, and NOT fixed here because `scripts/`
  is another lane's file set: the citation stage can be killed, and the gate reports a kill as a content
  violation. Observed once under a full gate run - the invocation printed `Killed` for the checker's pid and
  the very next line said `citations -> VIOLATION, out-of-range citation(s)`, with the assertions line reading
  `citations=1 citations_checked=0`. That message was false in both halves: the log held ZERO `OUT_OF_RANGE`
  lines, and `citations_checked=0` came from scraping `tail -1` of a log whose last line was an `UNVENDORED`
  notice rather than a summary. Cause: the `else` arm of the exit-code dispatch treats every nonzero rc except
  2 as a violation, and a signal death returns 128+signum, so rc=137 (SIGKILL) is indistinguishable from rc=1
  (a real out-of-range). The killer was not identified: no `timeout`, `pkill` or `killall` appears anywhere in
  `scripts/`, no cgroup memory limit exists here, 52 GB was available with 780 GB of disk free, and a clean
  standalone re-run of the same command on the same tree finished rc=0 in 92s, after which a full gate re-run
  passed with a nonzero `citations_checked`. So this is one intermittent external kill plus one definite
  reporting defect, and the reporting defect is the durable one: a stage that was murdered is announced as
  having found faults, which sends whoever reads it hunting for citations that do not exist. Distinguishing
  signal death from a real violation is a few lines in the caller and belongs to the gate lane.

Usage:  UPSTREAM=/path/to/fibmalloc-upstream-sam python3 probes-sam/cite-content-sam.py [file ...]
        (defaults to fibmalloc-core/src/arena.rs and arena_test.rs; header defaults to src/arena.hpp)
Exit status is 0 always: this is a review aid, and an empty candidate list is not proof of correctness.
"""

import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
UP = os.environ.get("UPSTREAM", os.path.join(ROOT, "..", "fibmalloc-upstream-sam"))
HEADER = os.environ.get("HEADER", "src/arena.hpp")
TARGETS = sys.argv[1:] or ["fibmalloc-core/src/arena.rs", "fibmalloc-core/src/arena_test.rs"]

header_path = os.path.join(UP, HEADER)
if not os.path.exists(header_path):
    sys.exit(f"cite-content: header not found at {header_path} (set UPSTREAM=...)")
lines = open(header_path).read().split("\n")

bare = re.compile(r"(?<![\w./]):(\d{1,4})\b")
quote = re.compile(r"`([^`]{4,70})`")
code_punct = re.compile(r"[()=;{}]|->")
filename = re.compile(r"\.(hpp|rs|cpp|md|py|toml|txt|sh|h)\b")

checked = 0
candidates = []
for rel in TARGETS:
    path = rel if os.path.isabs(rel) else os.path.join(ROOT, rel)
    if not os.path.exists(path):
        sys.exit(f"cite-content: no such file: {path}")
    for no, text in enumerate(open(path).read().split("\n"), 1):
        if "cite-content:ignore" in text:
            continue
        nums = bare.findall(text)
        if len(nums) != 1:
            continue  # multiple citations on one line cannot be attributed reliably
        n = int(nums[0])
        if n > len(lines):
            candidates.append((rel, no, n, "OUT_OF_RANGE", []))
            continue
        for m in quote.finditer(text):
            s = m.group(1)
            if not code_punct.search(s) or filename.search(s):
                continue
            core = s.replace("{ }", "").strip().rstrip(".").strip()
            checked += 1
            if core in lines[n - 1]:
                continue
            near = [
                j + 1
                for j in range(max(0, n - 7), min(len(lines), n + 6))
                if core in lines[j]
            ]
            candidates.append((rel, no, n, core, near))

print(f"screened {checked} single-citation code quotes against {HEADER}")
print(f"candidates to review by eye: {len(candidates)}\n")
for rel, no, n, core, near in candidates:
    print(f"{rel}:{no}  cites :{n}  quotes {core!r}")
    body = lines[n - 1].strip() if n <= len(lines) else "<beyond end of file>"
    print(f"     {HEADER}:{n}: {body[:78]}")
    if near:
        print(f"     *** verbatim at {near}, i.e. off-by-{near[0] - n}")
print("\nAn empty list is not proof: this only sees quotes with code punctuation on single-citation lines.")

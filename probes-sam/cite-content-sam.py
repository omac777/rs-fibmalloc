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
fib_runs.hpp), but three were real defects that had already been committed and reported green: a wrong
justification for the multiply width in `hint_index`, a libc macro name that appears nowhere in arena.hpp,
and a `:64` that should have been `:66`. So read every candidate; the ratio is roughly one real problem per
six flags. The counts move as the files are edited, which is the point - run it, do not quote a stale number.

Not wired into the gate. phase4-gate and phase4-gate-strength both already modify
scripts/check-citations-sam.sh, so folding this in is the coordinator's merge-order call, not this lane's.
It is committed rather than left in a scratch directory so the claims above can be reproduced.

Separate, bigger gap found while checking whether this even applies to the lane's own files:

  `scripts/run-gates-sam.sh:248` invokes `check-citations-sam.sh` with NO arguments, and with no arguments
  that script scans only `docs-sam/*.md` (`check-citations-sam.sh:73-75`, the `docs` array is built from
  `find "$root/docs-sam" -name '*.md'`). That scope is intentional - `:11` documents "default: every
  docs-sam/*.md" and the gate stage comment at `run-gates-sam.sh:242` calls it "Doc citations", because the
  stage was added after three phase-4 *documents* shipped false references. The gap is the consequence, not
  the design: nothing in the pipeline checks a citation inside `fibmalloc-core/src/*.rs`, so the gate's
  `citations -> ok 1571 out_of_range=0` says nothing about this lane's 152 source citations. Proven, not
  inferred: appending a deliberately impossible `arena.hpp:99999` comment to `arena.rs` left the default
  invocation reporting `1571 citations; out_of_range=0`, while `check-citations-sam.sh
  fibmalloc-core/src/arena.rs` on the same file reported `OUT_OF_RANGE fibmalloc-core/src/arena.rs:1149 ->
  arena.hpp:99999 (arena.hpp has 1565 lines at most)` and exited 1. The injection was then reverted;
  `git status` clean.

  Two consequences. (1) Source citations need the explicit form, which is what this lane uses:
  `UPSTREAM=... bash scripts/check-citations-sam.sh fibmalloc-core/src/arena.rs \
      fibmalloc-core/src/arena_test.rs probes-sam/chunk-layout-sam.cpp`
  which gives 169 citations, out_of_range=0 (dropping the probe file gives 152 for the two `src` files
  alone). (2) A lane that quotes the gate's citation count as evidence for its own `.rs` files is quoting a
  number that does not include them. Any commit message in this repo that does that, including ones written
  in this lane, should be read as covering docs only.

  Also unfixed here on purpose: `run-gates-sam.sh:252-254` maps exit 2 (upstream tree absent) to `CITE_RC=0`
  and the assertion line still prints `citations=0`, so skip and pass are indistinguishable in the summary.
  In a linked worktree the script's `UPSTREAM` guess at `check-citations-sam.sh:32`
  (`$root/../../fibmalloc-upstream-sam`) does not resolve, which means every lane's green run in a worktree
  has been printing `citations -> SKIPPED` with a zero that reads like a pass.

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

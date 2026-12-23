# Retiring the harness: run-gates, check-citations, footprint, and the scripts under `scripts/`

This document records the plan to rewrite the gate harness in Rust with **no capability lost**,
and the measurements that make "no capability lost" checkable rather than a claim.

It is a working document. Sections 1 to 4 are measured facts captured on the commit named below.
Section 5 is the plan. Each time a stage of the plan lands, a numbered finding is appended here
rather than an earlier one being edited, in the same style as
[`fibmalloc-arena-lane-sam.md`](fibmalloc-arena-lane-sam.md).

## 0. Point of this harness

The repository carries prose everywhere: README, `docs-sam/`, module comments, probe comments.
Prose goes stale silently. A gate that fails when a citation no longer resolves is the only
mechanism that makes prose trustworthy. So the harness is not a build convenience, it is the
thing that keeps the documentation honest, and rewriting it must not weaken that.

## 1. What the harness is today

Measured on the tree where `rs-fibmalloc` is at `8c58f81`.

### 1.1 The runner

`scripts/run-gates-sam.sh`, 478 lines. It runs sixteen reported checks. The order below is the
order they appear in a real run's output, which is not the order of the file's header comment.
Thirteen get a `--- stage` header; `fmt`, `orphan-modules`, and `pins` are inline verdicts that
still feed the assertions line. The `quotes` list is check 12's output, not a separate run.

| # | check | what it decides | lives where today |
|---|---|---|---|
| 1 | `test` | dev-profile tests | `mitts test -v --workspace --all-targets -j 4 -- --test-threads=1` |
| 2 | `clippy` | lints | `mitts clippy -v --workspace --all-targets -j 4 -- -D warnings` |
| 3 | `release` | release build | `mitts build -v --workspace --release -j 4` |
| 4 | `clippy-cold` | lints provably ran | fresh `CARGO_TARGET_DIR`, counts `Checking` lines |
| 5 | `doc` | no source doc warnings | `cargo doc --workspace --no-deps`, counts `^warning` |
| 6 | `fmt` | drift only, never fatal | `cargo fmt -p fibmalloc-core -- --check` |
| 7 | `linker-evidence` | no gcc driver reached rustc; clang + wild present | cold verbose `cargo build`, greps `-fuse-ld=wild`, `-C linker=clang` |
| 8 | `linker-banner` | backend identity from the linked binary | `readelf --sections`, `readelf --string-dump .comment` |
| 9 | `footprint` | static tables emitted once at expected size | `fib-topology-sam` (was `scripts/check-topology-footprint-sam.sh`, retired 2026-12-19) |
| 10 | `feature-run-batch` | `--all-features` compiles and passes | `cargo test --all-features` |
| 11 | `citation selftest` | the quote screen catches a fabrication | `fib-quote-sam --selftest` |
| 12 | `citations` | resolvable, in range, plus the quote screen | `fib-quote-sam --full` |
| 13 | `bare citations` | bare names resolve to exactly one file | `fib-bare-sam` |
| 14 | `orphan-modules` | every file under `src` reachable from `lib.rs` | inline in the runner |
| 15 | `pins` | 8 cited files match their pinned line counts | inline in the runner |
| 16 | `coordination` | one ball per lane, set up to `SET_MAX`, `collisions`, `stale_lanes` | `scripts/locks-sam.sh board` |

Checks 1 to 5, 7, 8, 10, and 16 are orchestration around a real binary (`cargo`, `readelf`, `git`,
`ar`, `objdump`). Checks 6, 9, and 11 to 15 carry *logic* a Rust port has to reproduce; 9 and 13
still live in shell scripts, while 11 and 12 were retired into the `fib-quote-sam` port.

The runner also does three things a naive port would drop:

* It keeps a per-stage exit code, duration, and log path, so a killed stage is distinguishable
  from a failing one (exit 137 for OOM, 143 for TERM).
* It prints one `=== assertions: ... ===` line with every counter, then a
  `PIPELINE_COMPLETE ...` line in key=value form. Both are consumed downstream.
* It treats a stage's exit code as insufficient evidence by itself. `cargo doc` exits 0 even
  when it emits warnings, so stage 5 counts `^warning` lines instead of trusting the code.
  The comment at the doc stage says this outright, and it is the single most important property
  to carry over.

### 1.2 The checkers, and how much Rust already exists

| shell / python | lines | Rust engine | lines | state |
|---|---|---|---|---|
| `check-citations-sam.sh` | 422 | `quote.rs` + `citation.rs` | 1384 + 2675 | quote screen ported to `quote.rs`, byte-exact; `citation.rs` adds drift + shift |
| `check-bare-citations-sam.sh` | 316 | `bare.rs` + `fib-bare-sam` | 1639 + 459 | retired: deleted, runner execs `fib-bare-sam` |
| `check-topology-footprint-sam.sh` | 69 | `topology.rs` + `fib-topology-sam` | 702 + 172 | retired: deleted, runner execs `fib-topology-sam`, see 2.3 |
| `gen-mutate-rounds-sam.py` | 837 | `mutate_rounds.rs` | 2834 | generated *by* the python today |
| `mutate-*.py` | 2417 | `mutate.rs` | 2315 | retired already |
| `locks-sam.sh` | 462 | none | - | needs a port |
| `gen-rlib-dis-sam.sh` | 96 | none | - | probe aid, not a gate |
| `arena-ledger-sam.sh` | 97 | none | - | analysis aid, not a gate |

`bare.rs` and `mutate.rs` already describe themselves as Rust replacements for retired shell
pieces, so this is a continuation of an existing direction, not a new one.

## 2. Measured behaviour, which is the thing to preserve

A baseline run is kept outside the tree at `target/.harness-baseline-sam/` in the parent
workspace: `bare.txt`, `footprint.txt`, `citations-full.txt`, `runner.txt`, plus the two quote
captures `quote-full-sam.txt` and `quote-show-sam.txt` used by the gates in 2.2.1. The important
numbers, as captured on 2026-12-18:

```
check-citations:     3270 citations; out_of_range=0 unvendored=376 absent=85 quote_spans=445 quote_mismatch=104
check-bare-citations: 44 files scanned, 6251 citations, 0 range failures
fib-citation-sam:     files=69 lines=15182 clusters=2061 coords=2858 anchored=1259 unanchored=802
                      compared=2724 unvendored=80 external=14 anchor_miss=462 soft=556 hard=0 drift=0
```

These are not one set of numbers expressed twice. The shell counts "citations" as one thing,
the Rust engine counts clusters and coordinates as two, and the bare checker counts a third
thing again. **Do not try to make the counts equal.** Parity has to be proven per finding
for the concrete cases in section 3, not by totals.

The citation line above has been overtaken twice since, by work on the tree rather than by work on
the screen: a later clean run from `rs-fibmalloc`, which is where `run-gates-sam.sh` stands, gave
3357 citations with 122 absent, and the capture now on disk gives 3374 with 128. Citations rose
because the tree gained documents and source comments, and `absent` rose for the same reason plus
the CWD effect in 4.3. What has *not* moved across any of the three captures is the quote screen's
verdict: `quote_mismatch=104` is identical in all of them. That stability is the
property the gates were built on, and it is why they pinned that one number as an absolute and treated
the span and inventory numbers as floors. The pin has since been replaced: `104` turned out to be
reachable by no tree at all, because the capture was taken from a dirty working tree and stamped no
revision, and the absolute count also punished repairs, since removing a bad citation removes a
verdict. `fibmalloc-sam-tools/tests/quote_gate_sam.rs` now derives its expectation claim by claim from the capture,
which is checked in at `fibmalloc-sam-tools/tests/data/quote-full-sam.log`. See 5.2.1.

### 2.1 The most important fact in this document

The runner's verdict on the committed tree, captured before any of the ports below landed:

```
=== assertions: no-gcc/wild=0 clippy-cold=0 doc=1 features=1 fmt=0 footprint=1 banner=0
    citations=0 citations_checked=3270 cite_selftest=0 cite_selftest_ran=1 bare_citations=0
    bare_checked=6251 bare_files=44 orphan=0 pins=0 coordination=0 coordination_ran=1
    collisions=0 stale_lanes=2 ===
GATES: FAILED
```

The five Rust gate suites all pass on this same commit (the suite set later grew to seven; see G12 and 2.5 for
the current figures):

```
citation_gate_sam   27 passed, 0 failed, 1 ignored
bare_gate_sam       33 passed, 0 failed
disasm_gate_sam     13 passed, 0 failed
topology_gate_sam   12 passed, 0 failed
mutate_gate_sam     82 passed, 0 failed
```

So there are three live failures the Rust suites do not see. This is the reason the rewrite
must be a port and not a reimplementation from the current Rust API: if we deleted the shell
first, we would lose the only checks that catch these.

The three, each verified separately against its own log:

1. **`doc=1`** `source_warnings=10`, counted from `^warning` lines. Predominantly
   `public documentation for <item> links to private item`, at
   `fibmalloc-core/src/arena.rs:442`, `:3917`, `:3920`, `:4296`, plus one
   `unresolved link to \`64\``. `cargo doc` exits 0 regardless, which is exactly the trap
   the runner's comment warns about.
2. **`features=1`** `cargo test --all-features` gives `370 passed; 5 failed`:
   `allocate_tier_boundaries_are_exclusive_then_inclusive`,
   `cache_slot_purges_a_trimming_window_the_free_empties`,
   `cache_slot_returns_a_slot_to_its_run_without_touching_the_window`,
   `small_grants_the_first_slot_of_a_new_run_and_lists_it`,
   `take_slot_hands_out_every_slot_and_unlinks_the_run_when_none_remain`.
   Default features give 376 passing, so this is specific to the batch-magazine
   `__fib_magazine<true>` profile that no other stage exercises.
3. **`footprint=1`** see 2.3; this one was a defect in the shell script, not a code defect, and it
   is the one of the three that the port *resolved* rather than reproduced: scanning every member
   finds the four tables and the stage now reports `footprint=0` on the same unchanged build.

`pins`, `orphan-modules`, and `coordination` pass; `doc=1` and `features=1` above were still open
when this was written, and `stale_lanes=2` is reported and not treated as a failure. The verdict
quoted here is deliberately the pre-port one, because the three live failures are what justified
porting rather than reimplementing. It is not the current output of the runner.

### 2.2 The quote screen: was shell-only, now ported and byte-exact

The retired `check-citations-sam.sh` extracted every backticked identifier near a citation and asked whether
that identifier appears on or near the cited line. It reported 104 misses over 445 checked spans,
and it was **informational**, never failing the run:

```
quotes -> 104 backticked identifier(s) not on or near the cited line (informational).
```

`citation.rs` has `anchors`, `with_anchor`, `without_anchor`, and `Kind::AnchorMiss`, but the
implementation at the anchor check differs in ways that matter:

| | shell quote screen | Rust `AnchorMiss` |
|---|---|---|
| token source | backticks on the line that holds the citation | every balanced backtick span in the file |
| proximity | cited line *plus the following few* | only within the cited range `lo..=hi` |
| applies to | single-line citations too | only citations that have a range |
| severity | informational | counts toward soft findings |
| current count | 104 | 462 |

Anchor counts differ by 4.4x, so neither is a superset of the other. The Rust engine misses
single-line citations because a single coordinate has no following-line window to search; the
shell misses whole-file backtick spans that are not adjacent to a citation.

This gap is load-bearing in a specific way. The shell has a self-test, `scripts/quote-selftest-sam.md`,
fed by check 11, which asserts that the screen reports fabricated names and stays quiet on correct,
nearby, and real-macro cases. Two of its six fixture lines exist only to prove the screen
*widened* correctly after it was found to drop any span containing punctuation, so a fabricated
macro inside a call went unreported. That self-test is a behavioural specification with a proven
bug history. Port the screen to match the specification, then keep check 11 as a Rust test. Do not
declare `AnchorMiss` equivalent to it without running the fixture through both.

#### 2.2.1 Where the port actually landed

The screen now exists as `fibmalloc-sam-tools/src/quote.rs` with a CLI at
`src/bin/fib-quote-sam.rs` and a gate at `tests/quote_gate_sam.rs`. It is a *separate* engine from
`citation.rs`'s `AnchorMiss`, deliberately: the two count different things (see the table above) and
folding them would destroy the only property that makes either checkable. `AnchorMiss` remains a
soft finding in the coordinate audit; the quote screen is the port of the shell's screen.

Equivalence is proven at the strongest level the interface allows. From `rs-fibmalloc`, which is
where the runner stands:

| comparison | shell | Rust | result |
|---|---|---|---|
| stdout, no `SHOW` | 615 lines | 615 lines | byte-identical |
| stderr | upstream header | upstream header | byte-identical |
| merged `> log 2>&1`, as the runner captures | the same line count with `SHOW=1` | the same line count with `--show` | byte-identical |
| summary line | six numbers | six numbers | identical |
| screen counters on the captured tree | `quote_spans=445 quote_mismatch=104` | same | identical |
| wall clock | 237 s | 0.57 s | ~415x |

Only the last two rows are stable claims. The first four assert a *relation* between two programs, and that is
what the port guarantees; the number of lines and the citation totals inside those lines are properties of a
growing corpus that includes this document, so writing them down here moves them. That is the reason 5.2.1
exists and the reason the whole-tree gates check invariants and the live shell rather than absolutes. The two
quote-screen counters are the exception: they held at 445 and 104 across every edit made while writing this
section, because the prose being added cites C++ coordinates the screen does not check.

Three gates hold the byte-level claim, and they are deliberately split by how durable each comparison is.
`fixture_parity_sam` runs the shell's own fixture, which is static, so it can be pinned byte for byte.
`full_tree_parity_sam` checks invariants over the live whole-tree run: the two durable screen counters,
coverage floors on the inventory counters, agreement between the summary numbers and the events they
summarise, and the field names parsed back out of the summary text.
`full_tree_output_matches_captured_shell_log_sam` and `full_tree_show_output_matches_captured_shell_log_sam`
diff against captures, but only over the quote screen's own durable output, because the rest of a capture is
citation inventory. Reordering is caught by `show_placement_rule_rejects_a_reorder_and_accepts_the_shell_shape_sam`,
which plants both the correct and the hoisted ordering, and by the two captured `SHOW` logs, whose rows encode
the shell's placement; the live-shell byte parity they carry is now fixed, not running, since the oracle left.

Three things had to be true before any of that could hold, and each was a defect found by measurement
rather than by reading:

1. **The citation regex does not accept every dotted path.** A line mentioning
   `target/.harness-baseline-sam/` was being read as citing `target/.h`, which inflated the citation
   count by one and produced a spurious `ABSENT`. Measured against `grep -oE` directly: the extension
   dot must be preceded by at least one name character *within its own path segment*, so `/.h:1` and
   `.h:1` yield nothing while `a.b.h:1` and `a..h:1` both yield a citation. Fixing the segment guard
   is what took the totals from 3358/123 to 3357/122.

2. **Ordering is `sort -u`'s, not byte order's, and it is load-bearing.** The first sorted candidate
   decides *which file a coordinate is compared against*, and the sorted doc list decides print order.
   Byte order and the ambient `en_US.UTF-8` collation disagree on two names that differ only in case,
   and they disagreed on 8 of 615 output lines on this tree. `sort -u` puts
   `atomic.hpp:10` before `__backoff.hpp:9`; `LC_ALL=C sort -u` puts them the other way round. So the
   screen resolves the locale from `LC_ALL`, then `LC_COLLATE`, then `LANG`, maps the POSIX spelling
   to a BCP-47 tag (`en_US.UTF-8` to `en-US`; a codeset or modifier is dropped rather than silently
   half-honoured), and runs ICU's collation algorithm with `AlternateHandling::Shifted`. That agrees
   with `sort -u` on every one of the corpus's 378 multi-citation lines, and on the specific tie classes
   byte order gets wrong (byte order diverges on 29 of them): the gate
   `sort_unique_matches_live_sort_over_the_corpus_sam` re-runs the comparison against the live `sort`
   on every run, so the claim stays a measurement rather than a number that can go stale. The
   `icu_collator` and `icu_locale` dependencies are pinned with `=` because a
   minor collation change would move a verdict silently, which is the worst possible failure for a
   gate. `C`, `POSIX`, and `C.UTF-8` still take plain byte order, because that is what `sort` does
   there, and a fallback to byte order is available for a locale with no collation data.

   One divergence from glibc is known and deliberately not patched. Where two names are equal once
   punctuation is ignored, glibc ranks the punctuated spelling first (`a-b.hpp` before `ab.hpp`) while
   ICU ranks on the unshifted spelling. It cannot be fixed with a byte-order tiebreak, because glibc is
   not using byte order either (`axyz` sorts before `a-z-y-x` there). No such pair occurs anywhere in
   the current corpus, so it is recorded rather than guessed at.

3. **The C++ token walk's `lead` is the *immediate* preceding punctuation run, not the span prefix.**
   The shell recomputes `${tok%%[A-Za-z0-9_]*}` on whatever is left after earlier tokens were consumed.
   Taking the whole prefix instead makes an earlier `(` look like it belongs to a later token, so
   `pow2(NEXT_SIZE) and DIRECT_CACHE_BINS` reads as if `DIRECT_CACHE_BINS` were in argument position and
   the screen reports a fabrication against prose that merely names a macro. This was a real bug in the
   port, not in the shell: measured with a faithful re-run of the shell's own walk, the last token's lead
   is a single space. `cxx_tokens` now returns the run, and a gate pins the whole walk.

#### 2.2.2 A hole the port exposed: the failing verdict had no test

`out_of_range` is the only count the shell can fail a build on without an opt-in flag (`exit $((oor > 0))`,
the last line of the script). It is also the only verdict the port had no test for, for the simple reason
that the live corpus never produces it: no citation names a resolved file with a coordinate past the end of
*every* candidate, so `out_of_range=0` in every capture ever taken and no fixture covered it either. A branch
that has never run can be wrong in either direction and nothing would notice, and "wrong in the reporting
direction" is the interesting one: an unreported out-of-range coordinate is precisely the defect this check
exists to catch, which is how the retired `mpsc_free.hpp:490-494` citation survived (citation-check:ignore; see the header of
`citation.rs`, and note that the `absent` verdicts *do* name files that cannot be found at all, so the zero
here is about resolved files only).

Two gates now plant it. `out_of_range_needs_the_number_past_every_candidate_sam` puts two files of
different length under one basename and requires that only a number past *both* is reported, which is the
`max_lines` over all candidates rather than over the chosen one - the subtlety that makes the check safe to
fail a build on, since it only ever asserts "wrong whatever the author meant". It also pins that one citation
with two bad numbers reports once, matching the shell's `break`. And
`out_of_range_renders_with_single_space_after_the_tag_sam` pins the one place the output tags are not
uniformly padded: `ABSENT` is followed by seven spaces because the script pads to twelve columns, while
`OUT_OF_RANGE` is fourteen characters and gets exactly one literal space. A uniform padding rule there would
read better and break the byte diff.

The shell's `SHOW=1` block sat *after* the quote screen's closing `fi`, so a cited-line
row follows the verdict for its own citation rather than preceding it. The port reproduces that placement,
and it also reproduces the empty-tail case: the range check is satisfied by the largest candidate but
`sed -n "${first}p"` reads the chosen one, so `abc_rigor.hpp:128` prints a padded citation, one space, and
nothing. Trailing whitespace on that row is part of the interface, because the runner captures it.

### 2.3 Capability the Rust has and the shell never had: the `cgu.0` assumption

`check-topology-footprint-sam.sh` extracted exactly one object and only ever looked for `cgu.0`:

```sh
OBJ=$(find "$WORK" -name '*-cgu.0.rcgu.o' | head -1)
```

Current release builds put the topology tables in `cgu.1`. The script therefore found zero
copies of each table and reported `footprint=1`. The invariant it was written to protect never
actually got checked on this build, and the reading that made the verdict wrong is the same one
that made a cross-codegen-unit duplication invisible: a table duplicated into two objects can
only be found by looking in both of them.

`topology.rs` is strictly better here. It scans **every** object in the rlib, and its `Table`
tracks a `Vec<Found>` so that `copies()` counts, `objects()` distinguishes two copies in one
object from one copy in two objects, and `sizes_diverge()` catches copies that are not the same
table. It checks the real invariant:

```
TOPOLOGY = 10300, LAYOUTS = 280, RANKS = 512, YIELDS = 338, each in exactly one object
```

Finding: for footprint, preserve the *invariant*, not the script. The script was wrong. This is
the one stage where "equivalent output" would have meant reproducing a bug, which is why the
port is held against raw ELF ground truth rather than against the script's own log: the retired
file was deleted once `topology_single_object_scan_misses_tables_the_whole_archive_finds_sam`
pinned the difference from both sides of the comparison.

### 2.4 The two tools do not agree on what counts as a failure

This is a parity requirement, not a cosmetic one. The shell checker's last lines are:

```sh
if [ "${FATAL_QUOTES:-0}" = 1 ] && [ "$quote_mismatch" -ne 0 ]; then ... exit 1; fi
exit $((oor > 0))
```

So `check-citations-sam.sh` fails **only** on out-of-range coordinates. `absent` and
`quote_mismatch` are reported but do not move the exit code unless `FATAL_QUOTES=1` is set, and the
runner does not set it. `fib-citation-sam` instead documents `exit: 0 clean, 1 hard findings,
2 audit did not run`, where a hard finding is a different set of kinds. Current state, same tree:

| | shell | rust |
|---|---|---|
| exit | 0 | 0 (soft 556, hard 0) |
| fails on | `out_of_range` only | hard kinds |
| `absent` / `unresolved` | 102, informational | 0 unresolved, and `unvendored` 80 is soft |
| quote screen | 104, informational unless `FATAL_QUOTES=1` | `anchor_miss` 462, soft |

The counts differ for a structural reason. `absent` means the cited *file* could not be found at
all. All 21 lines this document adds name a file that lives in the parent workspace's
`fibmalloc-sam-tools` crate, and the checker's search bases are `$up` and its subdirectories, then
`$root/fibmalloc-core/src`, `$root/fibmalloc-core/tests`, `$root/probes-sam`, `$root/scripts`,
`$root`. Every one is inside `rs-fibmalloc` or inside upstream, and `fibmalloc-sam-tools` is a
sibling of `rs-fibmalloc`, so a bare name like `citation.rs` cannot resolve from any working
directory. `citation.rs` resolves fine in `fib-citation-sam`, through `TOOLS_DIR`:

> So the crate is scanned, from here, as a directory outside the root.

Confirmed by running both on the same name: `fib-citation-sam --show citation.rs` resolves to
`fibmalloc-sam-tools/src/citation.rs` unambiguously, where the shell prints
`ABSENT`. Baseline already had 13 such lines from other documents, so this is established practice,
not a new mistake, and the Rust engine is strictly more correct here. Path-qualified citations into
that crate behave differently again, see 4.3.

Port consequence: the new runner must carry the *severity* of each finding across, not just its
existence. Keeping the shell's numbers while promoting `absent` to a failure would break a green
tree; keeping them while demoting `out_of_range` would silently lose the one thing the stage was
built to catch.

### 2.5 Nothing in the gate harness runs the Rust suites, lints their crate, or formats it

`run-gates-sam.sh` sets `PROJECT_DIR` to its own parent and `cd`s there, so `--workspace` on the
test, clippy and clippy-cold stages resolves the `rs-fibmalloc` workspace. Measured with
`cargo metadata --no-deps` from that directory: the only path member is `fibmalloc-core`. The tools
crate lives in the parent workspace, which `rs-fibmalloc/Cargo.toml` does not list.

So at capture, for all three quality stages the tools crate was invisible:

| stage | command | reaches |
|---|---|---|
| test | `cargo test --workspace --all-targets` | `fibmalloc-core` only: 376 + 11 + 11 = 398. The other 230 across seven gate suites never run |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | `fibmalloc-core` only |
| clippy-cold | same in a fresh target dir | `fibmalloc-core` only |
| fmt | `cargo fmt -p fibmalloc-core -- --check` | one named package, by design |

A second defect sits in the same stage, independent of scope. The runner extracts its display count
with `head -1`, so it reports the first test binary only: the baseline prints `test counts: 376
passed` for a workspace that ran 398. The number is display-only and cannot cause a false green,
because the stage's verdict comes from the exit code, but it is an undercount stated as fact, and it
is the same `head -1` habit the `--all-features` stage had before this port began summing across
binaries. Measured cold from `rs-fibmalloc` on 2026-12-18: three result lines, 376, 11, 11.

That the tools crate is outside every quality stage was confirmed by running the lint it would be
inside if it were not: `cargo clippy -p fibmalloc-sam-tools --all-targets -- -D warnings` failed on
`repo.rs` and on the manifest, and passes now only because both were fixed during this work. A stage
that has never seen a crate is a stage whose silence proves nothing about it.

This is the strongest argument for the port existing. The suites are the only thing that currently
catches the doc and feature failures in 2.1, and they are a manual habit rather than a gate. The
Rust runner must therefore run both workspaces, or it inherits a harness that reports green while
the checks it depends on sit unexecuted.

The corollary for the order in 5.2: adding `fibmalloc-sam-tools` to the lint and test scope is a
change that can fail a currently-green stage, so it belongs with the runner port, stated openly,
not smuggled into a script deletion commit.

*Resolved in the runner's gate stages, 2026-12-19.* `run-gates-sam.sh` gained three stages after the
coordination block - `gate_tests`, `gate_clippy`, and `gate_fmt`. One `find_tools` lookup locates the tooling
crate from either workspace and all three share it, so the stages cannot disagree about which tree they
checked. An absent crate is a violation for the two fatal stages rather than a silent zero. Measured from the
dirty tree on this date: `gate_tests` reports 245 passed, 0 failed (all seven suites minus the one HEAD-sensitive
drift test, skipped by name so a mid-repair lane cannot deadlock on the gate that is supposed to verify its
edits); `gate_clippy` is cold in a throwaway target dir and reports 31 units checked, which is what makes its
rc=0 mean "linted clean" rather than "nothing ran"; `gate_fmt` reports 14 drift hunks across `src/repo.rs` and
`src/runner.rs`. Both summary lines carry `gate_tests`/`gate_tests_ran`/`gate_tests_passed`/`gate_clippy`/
`gate_clippy_ran`/`gate_fmt`, appended after every pre-existing field so a positional parser keeps its offsets.
`gate_tests` and `gate_clippy` are fatal and each has a did-it-run guard, so a stage that executed nothing
cannot certify a pass. `gate_fmt` is a report, matching `fmt`, because the reformat belongs in its own
commit; it prints 0 when the crate is absent, and that reads as *unknown* rather than *clean* by way of
`gate_tests_ran=0`, which is the shared signal that no tooling crate was found. The Rust mirror is `Verdicts`
in `src/runner.rs`, and `shell_and_rust_agree_on_the_summary_field_set_sam` parses the live script so the two
sides cannot drift on the field set. The table above stands as the captured defect; the stages are the fix.

## 3. Parity gaps to close, and the test that closes each

Ordered by risk. For each, the acceptance test is a concrete case, because a totals match would
pass while the checks still differed (see section 2).

| # | gap | close it with |
|---|---|---|
| G1 | `--all-features` and doc-warning stages exist only in shell | a Rust stage per section 5.2, asserting the counters, not the exit code | done 2026-12-19 |
| G2 | quote screen vs `AnchorMiss` | run `quote-selftest-sam.md` through the Rust engine; require all six fixture verdicts to match the shell's |
| G3 | no Rust `locks-sam.sh` equivalent | port `board`, `claim`, `release`, plus the `stale_lanes` rule |
| G4 | no Rust `pins` stage | port the 8-file cited-line-count check |
| G5 | no Rust `orphan-modules` stage | port the module-graph reachability check |
| G6 | `cite_re` and `tokre` are different grammars, `CITE_RE` is a presence check only | adopt `bare.rs`'s nom grammar as the single one, then confirm it accepts every string the corpus currently cites |
| G7 | `gen-mutate-rounds-sam.py` generates `mutate_rounds.rs` | replace self-generation with a checked-in Rust generator or drop the step |
| G8 | footprint shell is buggier than Rust | delete shell outright, keep `topology.rs`, record why | done 2026-12-19 |
| G9 | shell fails on `out_of_range` only; Rust fails on hard kinds | port the severity map explicitly; assert per-kind exit behaviour, not totals |
| G10 | shell resolution depends on the caller's CWD (4.3) | bind every path to the resolved repo root, and add a Rust test that runs one fixture citation from two directories and requires the same verdict |
| G11 | the two summary lines disagree on field spelling (4.4) | reproduce the split byte-for-byte, pin it in a test, and unify only as a separate deliberate change |
| G12 | no gate runs the Rust suites, and none lints or formats their crate (2.5) | the new runner must run `fibmalloc-sam-tools` too, so the suites that currently catch the real failures are actually gating | done 2026-12-19 |
| G13 | the regeneration path for `mutate_rounds.rs` is already broken, and it is the path two places tell you to run (4.5) | port the generator against the real output path, or retarget those two instructions, before deleting the Python | done 2026-12-19 |

## 4. Defects found while investigating

### 4.1 A README coordinate that does not exist

README claims:

> The token pattern in `check-bare-citations-sam.sh` has no `/` in it

Line 160 is empty (158 is a `printf`, 159 a `}`, 160 blank, 161 the `mktemp` call). The real token
pattern is awk `tokre`, at `:176` and `:201`, and it does contain `/`. So the sentence contradicts
the code it points at. The same paragraph describes a qualified-path citation failure as current, but
`98f6c1b` (*fix(gates): resolve directory-qualified citations by path, not basename*) is an ancestor
of HEAD and fixed it. Fix the coordinate, the claim about `/`, and the tense together when the shell
is retired, rather than repointing at `:176` and keeping a sentence that is still wrong.

*Resolved at the bare retirement.* The README bullet no longer asserts the no-slash defect as current: it now
names `98f6c1b` and the Rust resolver as the fix, in past tense. The shell checker is gone, and every reference
to it in the scanned corpus is now a bare filename with no line number - including the two coordinates this
section once quoted - because the citation engine counts a `file.sh:NNN` into a deleted file as a hard
`Unresolved`, and that is the convention the earlier citation retirement set: `check-citations-sam.sh` survives
as 66 filename mentions, none of them carrying a line number. The historical line numbers stay in the prose
below as plain text (158, 176, 201), where they still say which code was wrong without claiming the file exists.

### 4.2 `CITE_RE` is extracted and then never used for scanning

`check-bare-citations-sam.sh` references `CITE_RE` exactly three times, verified by grep:

| line | role |
|---|---|
| 69 | assignment, by extracting `cite_re=` out of `check-citations-sam.sh` |
| 70 | `[ -n "${CITE_RE:-}" ]` guard, so an empty extraction exits 2 |
| 311 | a comment |

It never reaches a `grep` or `awk` argument. The scanning uses awk `tokre` at lines 176 and 201. So
`CITE_RE` is a **presence assertion**, not a shared grammar: the bare script proves the ranged script
has a pattern, then uses a different one. Concretely, the two are not equivalent:

```sh
# check-citations-sam.sh  cite_re
cite_re='[A-Za-z0-9_.-]+(/[A-Za-z0-9_.-]+)*\.(hpp|h|cpp|cc|cxx|rs|py|toml|txt|sh|md)(:[0-9]+((\+|-|,|–)[0-9]+)*)?'
# check-bare-citations-sam.sh  tokre (lines 176/201)
tokre='[A-Za-z0-9_+/.-]*[.][A-Za-z]+(:[0-9]+)?'
```

`cite_re` whitelists 11 extensions and accepts `+`, `,`, and U+2013 span separators; `tokre` accepts
any extension after a dot and only `:` plus one dash form. That also settles 4.1's technical claim:
`tokre` **does** contain `/`, so README's "has no `/` in it" is wrong about the pattern it names.

`bare.rs` does not inherit the split, it supersedes both: it parses the structure with nom (`token`,
`coord_list`, `gap`) and reserves regex for three small screens, because a regex cannot express that a
dash pair is one range while a second bare `:NNN` is a continuation, or that a descending pair is
reversed. G6 therefore resolves to a decision, not a port: pick `bare.rs`'s grammar as the single
citation grammar, then confirm it accepts everything the corpus currently cites, since `cite_re`'s
broader extension list and `tokre`'s broader shape are not the same set of accepted strings.

`fed by check 11` above refers to the `citation selftest` row of the table in 1.1, and `check 12` to
the `citations` row; the numbering is the table's, not the shell script's.

### 4.3 The checker's verdict depends on the caller's working directory

`resolve_candidates_uncached` handles a path-qualified citation (`fibmalloc-sam-tools/src/citation.rs`)
by trying three bases:

```sh
*/*)
  [ -f "$root/$file" ] && printf '%s\n' "$root/$file"
  [ -f "$up/$file" ] && printf '%s\n' "$up/$file"
  [ -f "$file" ] && printf '%s\n' "$file"
  return 0;;
```

The third test has no prefix, so it resolves against the process working directory. Neither
`check-citations-sam.sh` nor `run-gates-sam.sh` changes into `$root`; the runner cds to
`PROJECT_DIR` and calls the checker from there, while `$root` is derived independently from
`dirname $0`. So the *same tree* produces different findings depending on where the operator
happened to be standing.

Two runs, and they differ in *both* variables, which is worth stating plainly because it is why the
reconciliation below took an hour rather than a glance: the first was captured before this document
existed and from `rs-fibmalloc` (what the runner does), the second after it was added and from the
parent workspace.

| run | tree state | invoked from | `absent` |
|---|---|---|---|
| baseline | without this document | `rs-fibmalloc` | 85 |
| verify | with this document | parent workspace | 104 |

Splitting the delta: this document adds 21 (`85 + 21 = 106`), and CWD removes 2, giving 104. The two
that vanish are path-qualified, so they hit the unprefixed branch:

```
ABSENT  docs-sam/fibmalloc-gate-strength-sam.md:381 -> fibmalloc-sam-tools/tests/disasm_gate_sam.rs
ABSENT  docs-sam/fibmalloc-arena-lane-sam.md:1927   -> fibmalloc-sam-tools/src/citation.rs
```

Both are reported from `rs-fibmalloc` and absent from the parent workspace run, while the citing
lines are byte-identical in both (checked with `sed -n '381p'` and `sed -n '1927p'`). Confirmed by
file existence: `fibmalloc-sam-tools/tests/disasm_gate_sam.rs` exists at that relative path from the
parent workspace and not from `rs-fibmalloc`.

So the two failure modes are separate and only one is CWD-dependent: a **bare** name in that crate
can never resolve from anywhere, while a **path-qualified** name resolves only from the parent
workspace. Reconciling 104 against 85 took this investigation, which is itself evidence the counter
is not a stable baseline for a parity check.

Second, the exit code is unaffected here because resolution only ever *adds* candidates and the
range check requires a number to be past the end in **all** of them. That is the safe direction for
false positives and the unsafe direction for missed ones: if a path resolves to a same-named file
with more lines than the file the author meant, a fabricated coordinate can pass. The script already
knows this failure mode, which is why the `*/*` branch exists at all:

> Falling through to the basename search would happily match a same-named file elsewhere and
> range-check the wrong file, which is precisely how this script once reported a false OUT_OF_RANGE

The CWD fallback reintroduces a narrower version of exactly that, bounded to identical relative paths.

`fib-citation-sam` does not have this problem: it resolves a repo root once, from `FIBMALLOC_REPO` or
by walking up, and derives every other path from it. The port must keep that, and a Rust gate should
assert resolution is CWD-independent rather than trusting it.

### 4.4 The two summary lines spell the same field differently

`run-gates-sam.sh` emits the clippy-cold status under two names:

```sh
say "=== assertions: no-gcc/wild=$NOGCC_RC clippy-cold=$COLD_RC ..."    # hyphen
say "PIPELINE_COMPLETE test=$TEST_RC clippy=$CLIPPY_RC release=$RELEASE_RC linker=$NOGCC_RC clippy_cold=$COLD_RC ..."
```

Verified against a real run's output: the assertions line contains `clippy-cold=0` and the
PIPELINE line contains `clippy_cold=0`, for one variable. The linker status is spelled a third
way across the pair (`no-gcc/wild=` versus `linker=`) and `test`, `clippy`, `release` appear only in
the PIPELINE form.

This matters to the port because PIPELINE_COMPLETE is described as parsed downstream and nothing in
this tree enumerates the parsers. So the runner reproduces the split exactly, and
`summary_lines_keep_the_original_field_spelling_split_sam` pins it. Unifying the spelling is a
real improvement but a deliberate interface change, and it should be made by someone who has
checked what reads those lines, not smuggled in by a port. The test fails if anyone normalises it
by accident.

The script also asserts the opposite of what it does, one line above its own two `say` calls:

```sh
# ... Both lines now carry the identical field set.
```

They do not. Diffing the field keys emitted by a real run gives 20 on the assertions line and 24 on
the PIPELINE line, with only 18 in common:

| key | where |
|---|---|
| `clippy-cold=` | assertions only; PIPELINE writes `clippy_cold=` for the same value |
| `no-gcc/wild=` | assertions only; PIPELINE writes `linker=` for the same value |
| `test=`, `clippy=`, `release=` | PIPELINE only |
| `assertions=` | PIPELINE only, and only on failure |

So of the six PIPELINE-only keys, two (`clippy_cold=`, `linker=`) are renamings of values the
assertions line already carries, and four (`test=`, `clippy=`, `release=`, `assertions=`) are
information the assertions line does not have. The claim probably held for the `fmt`/`banner`
addition that comment was written for, and stopped being true as PIPELINE grew. Worth correcting
while this is open, and worth recording that a comment in these scripts is not evidence: the format
strings are.

### 4.5 The generator for `mutate_rounds.rs` wrote to a path that does not exist (fixed)

`mutate_rounds.rs` is a checked-in catalogue, 377 mutants over 12 rounds, and two places tell the
reader to regenerate it with the Python. `mutate_gate_sam.rs` panics with "Regenerate with
scripts/gen-mutate-rounds-sam.py after edits to arena.rs", and the catalogue's own header says it was
"Generated by `scripts/gen-mutate-rounds-sam.py`".

It could no longer do that. Resolved the way the script resolved it, before the fix:

```text
OUT = rs-fibmalloc/fibmalloc-core/src/tools/mutate_rounds.rs
OUT exists        : False
parent dir exists : False
```

The live catalogue is `fibmalloc-sam-tools/src/mutate_rounds.rs`, declared from that crate's
`lib.rs`. `src/tools/` is a leftover of the same move that produced the `absent` counts discussed in
2.4. Following the instruction raised `FileNotFoundError` at `OUT.write_text`, near the end of a run
that had already read and verified everything else.

The original diagnosis here was partly wrong on two points, and running the script proved it. First, it
claimed `ARENA_REL` and `TEST_REL` were also un-retargeted; they are not. The generator edits
`fibmalloc-core/src/arena.rs` and `arena_test.rs` *as its mutation targets*, which is correct, because
the whole point is to catalogue mutants against the live allocator source. Only `OUT` (the catalogue it
emits) moved to the sibling crate. Second, it said the script "rewrites `arena.rs` in place between
mutants" and so was deliberately left unexecuted. That is also wrong: the only writes are
`OUT.write_text` and a `rustfmt` on `OUT`. `arena.rs` is read, not written, and the `// mutated:` marker
the script looks for is a guard that aborts if *another* lane has a sweep mid-flight, not evidence this
script mutates. So running it was always safe; the caution was invented, and it kept the dead path alive.

Retargeting `OUT` alone was not enough, because two more defects were behind it. The `rustfmt` call passed
`--config-path rs-fibmalloc/rustfmt.toml`, which sets `use_small_heuristics = Max`. The tools crate has no
such file, so the checked-in catalogue is default-rustfmt (2834 lines); formatting with the library config
collapsed the regenerated file to 2702 lines of denser wrapping, which meant a correct regeneration still
showed a 132-line phantom diff and failed `gate_fmt`. And the final `print(OUT.relative_to(REPO))` raised
`ValueError`, because `OUT` now lives in the sibling crate, outside `REPO`. Both are fixed: the rustfmt
run is bare, and the print uses the absolute path.

Proof of the fix, not of the claim. The retargeted script was run against the live tree: it wrote 377
mutants, the catalogue came back byte-identical to its pre-run copy (`sha256 352cd11d`, `cmp` clean, `git
diff` empty), and `arena.rs` / `arena_test.rs` hashes were unchanged before and after. Regeneration is now
idempotent, which is the property the comment claimed but the wrong config path silently broke.

G13 is the broken-path trap, and it is closed: the instruction now runs. G7 (`gen-mutate-rounds-sam.py`
generates the catalogue, against the no-more-Python rule) stays open, because making this path *work* is
not the same as retiring the Python that works it.

### 4.6 A vacuity guard written as `grep -c ... || echo 0` cannot fire

Found while adding the `gate_clippy` stage, and it applies to the pre-existing `clippy-cold` stage too. The
file warns against exactly this at `run-gates-sam.sh:78`, and then both lint-unit counters were written that
way anyway:

    cold_linted=$(grep -cE "^ *Checking " "$COLD_LOG" || echo 0)

`grep -c` prints the `0` itself *and* exits nonzero when it matched nothing, so the `||` branch runs on top
of output grep already produced. The assignment captures both: `"0\n0"`. The guard below it then fails in
the one situation it exists for:

    [ "0\n0" -eq 0 ]   # bash: integer expression expected -> the test is false -> no violation

A silent error makes `[` evaluate false, so "nothing was checked" was reported as checked-and-clean. This
is the checked-nothing defect in its purest form: the guard, not the check, was the thing that never ran.
The fix is what `run-gates-sam.sh:80` already does for the error and warning counts - `|| true` keeps the
number grep printed, and `${var:-0}` covers the case where nothing was printed at all:

    GCLIPPY_UNITS=$(grep -cE '^ *Checking ' "$GCLIPPY_LOG" 2>/dev/null || true)
    GCLIPPY_UNITS=${GCLIPPY_UNITS:-0}

Both sites are fixed. Verified by extracting the guard: on a log with no `Checking` line it now fires, on a
log with two it counts 2 and stays silent, and the old form is shown above doing neither. `clippy-cold`
reports `units_checked=1` before and after the change, which is expected rather than suspicious: the workspace
has one lintable member, and the fallback branch is only reached at zero matches, so a nonzero count cannot
be affected by the fix. Measured behaviour is otherwise unchanged.

Only two sites had it, and one of them (`cold_linted`) predates G12. The pattern is easy to miss because it
is not a syntax error and is not wrong most of the time: it fails only in the zero-match case, which is the
rare branch. The `grep -c` quirk is already spelled out at `run-gates-sam.sh:78`, yet the two counters written
after it, `cold_linted` and `GCLIPPY_UNITS`, ignored it, which is the case for running the lint rather than
reading it.

### 4.7 `cargo test` fails fast per target, so one failing suite hides the suites behind it

The first run of `gate_tests` proved the stage works and immediately showed it was under-reporting. A quote
parity test failed, and the stage said `202 passing` rather than `245 passing`, because cargo stops starting
test binaries after the first target fails. The log had five `Running tests/...` lines instead of seven: the
suites that exercise the runner contract and the footprint gate never executed, and nothing in the stage said
so. `GATE_PASSED` was a true count of the tests that ran and a false count of the tests that gate.

Two changes, and both are needed because they fail in different directions. `--no-fail-fast` makes the run
complete, so a failure in one suite no longer suppresses the evidence from six others; that is what makes the
`4 failed of 202 passing` line list all seven suites' verdicts instead of truncating. The binary-count guard
makes an incomplete run a violation rather than a smaller pass, which covers what `--no-fail-fast` cannot:
a crate that fails to compile starts zero binaries, and a stage that only sums `test result:` lines reports
`0 passed, 0 failed` and looks like a build problem rather than a checked-nothing problem.

The total-based floor that already existed almost caught this and did not: 202 clears a floor of 200. A floor
sized to a test total is also self-defeating, since it has to be re-tuned every time a test is added and
degrades into a number chosen to pass. The binary count is a lower bound of seven instead. Masking can only
ever reduce it, so a bound is enough to catch the failure mode, and adding an eighth suite cannot produce a
false violation; it just means the bound and the prose below both want raising, which is the right way for a
new gate to announce itself.

Verified against both logs on disk: the masked run counts 5 and is refused, the complete run counts 7 and
reports `ok, 245 passed, 0 failed, 7/7 binaries`. Extracting the pattern against real cargo output mattered
more than it sounds like it should - the first version anchored on `Running <path>/tests/...` and matched
nothing, because cargo prints `Running tests/x.rs`. That version would have reported 0 of 7 on every run,
which fails loudly rather than silently, but only because the guard was checked against real output instead of
against an assumption about the format. A guard written against a guessed log format is the checked-nothing
bug in a new costume.

### 4.8 The doc stage counted rustdoc's own summary as a warning

The doc stage's real check was `grep -cE '^warning'`, and rustdoc closes a run with
`warning: \`fibmalloc-core\` (lib doc) generated 9 warnings`. That line starts with `warning` like every
finding does, so nine source warnings counted as ten. The shell reported `source_warnings=10` for the log
reproduced at 2.1, and the fixture at `tests/data/doc-warnings-sam.log` still holds all ten lines.

The count was not merely high by one, it was the wrong shape. The invariant the stage asserts is "zero", and a
counter that includes the summary can only reach it if rustdoc omits the line altogether. Measured on the
cleaned tree, it does: a `cargo doc` with nothing to report emits no `generated 0 warnings` roll-up and the
`^warning` count is genuinely 0. That omission is what let the doc stage go green after the nine real warnings
were fixed, and it is not a documented guarantee, so the corrected counter does not rely on it.

The stage now excludes the roll-up before counting, and `count_source_doc_warnings` in the runner module is
the same rule in Rust, pinned by three tests: that the fixture's nine-plus-one yields nine, that a clean
zero-count roll-up yields zero, and that a *real* warning whose text happens to contain the phrase is not
swallowed. `count_doc_warnings` is kept returning ten, because it is the shell-parity figure and the
comparison at 5.2 is against the recorded shell run, and the two counters differing by exactly the roll-up
line is itself the assertion.

This is a divergence under the 2.3 exception clause, not a parity bug in the port: the retired shell was
provably measuring one more warning than existed, and the invariant the stage is for is "the crate's own
docs produced nothing to fix".

### 4.9 The `--all-features` stage read its verdict from the exit code alone

The retired stage branched on cargo's exit status and printed the first `N passed` figure it found, which has
two weaknesses that the `gate_tests` stage at 4.7 already documents for the default profile and that apply
here too.

It had no `--no-fail-fast`, so a batch-profile failure in the library stopped the integration targets from
starting. The log would then carry the five failures and nothing else, and the stage could not say whether
`gate_test` and `mpsc_test` agreed. It also took the *first* passed figure rather than a sum, so on a
multi-target run it printed one binary's count under a label that reads as a total.

The stage now runs `--no-fail-fast`, sums every `test result:` line, and guards on the count of those lines:
`fibmalloc-core` is one lib target, two integration targets (`gate_test`, `mpsc_test`), and a doc-test, so a
complete sweep is exactly four result lines - 371 + 11 + 11 + 0 = 393 under `--all-features`. Fewer than four
means a target never started and the sweep is partial. A binary count is the right floor for the reason 4.7
gives: it can only fall, so adding a suite cannot manufacture a violation, whereas a floor sized to a
passing-test total has to be re-tuned whenever a test is added. `FeatureRun::incomplete` is the same guard in
Rust, pinned against a four-target log, a masked one-target log, and an empty one.

## 5. The port

### 5.1 Rule

**Port, prove, delete.** A script may be removed only after a Rust test proves the same input
produces the same verdict, and only in a commit whose message names the proof. Section 2.3 is the
exception clause: where the shell is provably wrong, port the invariant and record the divergence
here rather than matching the bug.

### 5.2 Order and progress

Step 1 is landed. `runner.rs` plus `tests/runner_gate_sam.rs` carry the shell runner's decision
logic, and the gate is built on the runner's own output rather than on invented input:

| piece | state | proof |
|---|---|---|
| doc warning count | ported | `count_doc_warnings` returns 10 on the real `fib-doc-sam.log` extract (shell parity, roll-up included); `count_source_doc_warnings` returns the 9 real findings and is what the doc stage uses now (4.8) |
| `--all-features` result batch | ported | parses to 370 passed / 5 failed on the real shell log, 3 binaries summing correctly on a multi-binary case, and `incomplete` catches a partial sweep (4.9); the current tree sums 393 passed / 0 failed across 4 binaries, so the sum (393) exceeds the lib binary alone (371) and the old first-match figure would have under-reported it |
| pins manifest, drift, `wc -l` semantics | ported | newline count, not line count, matching `wc -l` on a file with no trailing newline |
| orphan module detection | ported | catches an undeclared file, accepts `pub(crate)`, scoped and path-attribute declarations |
| killed versus failed | ported | 137 to SIGKILL, 143 to SIGTERM, and a nonzero exit that is not a signal stays a failure |
| both summary lines | ported | byte-for-byte against the real `=== assertions: ... ===` and `PIPELINE_COMPLETE ...` |
| fatal versus reported-only fields | ported | `fmt` and `gate_fmt` drift cannot fail a run, and perturbing each of the 17 fatal fields alone does |
| quote screen (gap G2) | ported, byte-exact | `quote_gate_sam`: fixture verdicts, whole-tree invariants, and the capture diffs over durable output (byte parity against the live shell was established before retirement and is now preserved transitively); see 2.2.1 |
| subprocess orchestration | not ported | needs the `fib-gates-sam` binary, step 4 |
| locks, arena ledger, generator | not ported | steps 2 and 3, gaps G3, G13 |

27 tests in `runner_gate_sam`, and the crate holds 251 test attributes across all seven suites: 250 pass,
0 fail, 1 ignored (`survey_drift_sam`, a survey of historical drift volume, not a pass/fail). The runner's
`gate_tests` stage executes 249 of them, that total minus `gate_drift_against_head_sam`, which belongs to
the coordinated commit rather than to a dirty-tree repair.

1. Land the two missing stages first, `doc` and `feature-run-batch`, as Rust, because they are
   the only checks catching three real failures right now. Highest value, lowest risk. Done.
2. Port the quote screen against the `quote-selftest-sam.md` fixture, keeping check 11's assertions.
   Done, and it went further than the step asked: the whole `:331-408` screen is ported, not just the
   fixture-visible part, and parity is proved against the live shell rather than only the fixture.
   See 2.2.1.
3. Port `locks-sam.sh` board, then `pins`, then `orphan-modules`. Self-contained, no parity debate.
4. Build `fib-gates-sam`, a Rust runner that runs all sixteen checks in the same order, emits the
   same `=== assertions: ... ===` and `PIPELINE_COMPLETE ...` shapes, keeps per-stage log paths,
   exit codes and durations, and preserves the killed-versus-failed distinction.
5. Compare old and new on the same tree. Record both in this document. Done for the quote screen.
6. Delete the shell and python, and repair the 17 line citations plus 135 filename mentions
   counted in 5.4. Done for `check-citations-sam.sh`; see 5.2.1 for how the couplings were cleared.

### 5.2.1 What retiring the citation script depended on

The quote screen was equivalent, so it was never the correctness blocker. Two things were, and both
were about the *shape* of the retirement rather than the port:

- **The script was its own oracle.** `SELFTEST=1` re-ran it over `quote-selftest-sam.md` and asserted
  the fixture counts and the specific names (`check-citations-sam.sh`). The port reproduces
  all of it as `fixture_parity_sam`, so this dependency disappeared with the script; it is listed
  because deleting the script silently deletes a test if the port had not covered it.
- **The corpus contains the harness.** `default_docs` screens `docs-sam/**.md` and
  `fibmalloc-core/src/**.rs`, and those are the files a port writes to. Editing this document moves
  the totals: adding 15 citations to section 2 moved the first line from 3357 citations with 122 absent
  to 3372 with 129 while leaving `quote_spans=445 quote_mismatch=104` untouched. So any
  whole-tree gate that pins absolute totals is a gate that fails on documentation work, which trains
  people to skip it. `citation_gate_sam` already reached that conclusion and made its drift count
  `#[ignore]` for exactly this reason.

  This was handled by stating the quote gates as invariants that hold under corpus growth (the verdict
  set derived claim by claim from the capture, the inventory counters floored, and every summary number
  required to equal the count of the events it claims to summarise), plus, before retirement, byte parity against the
  *live* shell on a bounded four-document subset that ran on every invocation, with a full-tree live diff
  kept as a survey.
  The subset existed because a whole-tree shell run measures 4 m 11 s on this box against 0.57 s for the
  port, so comparing against the live oracle had to be scoped to be affordable in a suite; one `SHOW=1`
  run of the subset yields both the plain and the merged log, since dropping the indented `SHOW` rows
  reproduces the plain stream exactly.

  That live-shell comparison was `full_tree_live_parity_sam` (and a byte-comparison selftest gate), and it
  passed before retirement: the merged `SHOW` log and the canonicalised upstream header were byte-identical
  to the running shell's. With the script retired, both live-oracle gates retired in the same commit, which
  is what the non-skip rule requires: a gate whose oracle is gone must go with it, not persist as a silent
  skip. Byte parity is now preserved transitively, not live, through the captured shell log
  (`full_tree_output_matches_captured_shell_log_sam`), tracked at `fibmalloc-sam-tools/tests/data/` since
  the `target/` copy was neither committed nor revision-stamped, with `full_tree_show_output_...` recast as
  the oracle-free placement and row-fidelity check it always mostly was, plus the `fixture_parity_sam`
  oracle on the retired script's selftest fixture and the port's own `fib-quote-sam --selftest` negative
  controls. The runner builds the port in a `quote-build`
  stage, runs `fib-quote-sam --selftest` at `run-gates-sam.sh:470` and `fib-quote-sam --full` at
  `run-gates-sam.sh:514`, and no citation checker is invoked from a shell anywhere in the harness.

  A coupling found during that rewiring appeared to block deleting `check-citations-sam.sh`, and an earlier
  revision of this section described it wrongly, so the correction is worth keeping. It was true that
  `check-bare-citations-sam.sh` read `cite_re` out of that file and exited 2 when the extraction came back empty,
  and that deleting the file therefore turned a live gate into a skip. It was not true that the two tools shared a
  grammar through it: 4.2 had already established that nothing expands `CITE_RE` after the guard. So it was a
  presence assertion dressed as a shared pattern, and the fix is to delete four dead lines rather than to retire
  the bare stage along with the ranged one. Proven by A/B on the live corpus rather than by reading: a deliberately
  corrupt `cite_re='BROKEN(((X'` produced a byte-identical run, and with the extraction gone a faithful `git rm`
  leaves the sweep at rc 0 reporting 44 files and 6269 citations, where the present tree reports 45 and 6276. The
  same test on a second dead variable, `tok_re`, is why the comment now names the two awk passes instead.

  The three coupling steps that had to be handled before `check-citations-sam.sh` could go, in order of how
  likely each was to bite:

  1. `live_shell_subset_parity_sam` in `fibmalloc-sam-tools/tests/quote_gate_sam.rs` asserted the shell script
     exists and was *not* `#[ignore]`d, so it ran in the default `cargo test` and removing the file would have
     failed the suite. Its assert message said so deliberately, and the instruction in it was honoured exactly:
     the gate retired in the same commit that removed the script, and its live-oracle dependents
     (`full_tree_live_parity_sam`, the byte-comparison selftest gate) went with it rather than softening into
     a skip. The non-live coverage (`fixture_parity_sam`, the captured-log gates, `full_tree_parity_sam`, the
     port selftest) stays.
  2. The lane worktrees carry their own unwired copies. `mutate-head-sam` and `mutate-verify-sam` each still exec
     the shell checker from their own `scripts/run-gates-sam.sh`, from a revision that predates the rewiring, and
     their runners are 478 lines against master's 623, so the stage moved. They are separate trees, so nothing
     breaks today, and they will need the same rewiring when they merge. No coordinates are quoted for them here on
     purpose: a bare `:NNN` in this file resolves against the master runner and would name the wrong line.
  3. Deleting the file drops citations and files from the bare sweep's own count, because the sweep scans
     `scripts` and the ranged screen scans `docs-sam` and `fibmalloc-core/src`. That is correct behaviour, not a
     regression, but it means the reported totals move when the script goes, which is worth stating so nobody
     reads it as a broken scanner. The captured `--full` baseline and the pinned screen counters are re-captured
     from the port after the deletion for exactly this reason.

### 5.3 On "no more shell or python"

`engine_never_shells_out_sam` in `mutate_gate_sam.rs` asserts the engine spawns no `sh` and no
scripts, justified by the retired shell gates being able to invoke arbitrary things. A runner that
drives `cargo`, `git`, `readelf`, `ar`, and `objdump` must still spawn real binaries.

The durable rule is therefore: **no `.sh` or `.py` file in the harness, and no dependency on one.**
Subprocess use of build and binutils tools is expected. If the intent is also to stop invoking any
subprocess, say so, because that removes `cargo` and `git` from the design and changes what a gate
can do.

The rule also constrains how the port is performed, not only what it leaves behind. An inline
`python3 - <<'PY'` heredoc creates no file and leaves no artifact, so it satisfies the letter of the
rule while contradicting its purpose: the point of retiring the interpreter is that no step in this
project's lifecycle should need one. So the working rule adopted here, stricter than the stated one:
no shell or Python mutates a repo file, even once, even to move a heading between sections. Edits go
through structured file-editing tools. Shell stays read-only, for measuring bytes already on disk.

### 5.4 Citations that deletion will orphan

`SCAN_EXTS` in `citation.rs` includes `sh` for a documented reason:

> `.sh` is included because the gate scripts carry citations in their own comments, and retiring one
> invalidated two of them before this scanner found it.

The same hazard applies in reverse, and it is bigger than it first looks. Measured on this tree:

| reference kind | count | where |
|---|---|---|
| `script.sh:NNN` citations | 17 | 13 in README, 2 in `fibmalloc-phase4-ordering-sam.md`, 1 in `fibmalloc-arena-lane-sam.md`, 1 here |
| plain filename mentions, no line | 135 | docs-sam plus README |
| citations *inside* the scripts being deleted | 5 | comments in `check-citations-sam.sh` and `check-bare-citations-sam.sh` |

Deleting a file invalidates every line citation that named it, and turns every prose mention into a
reference to something that does not exist. The 135 is the number to plan around, not the 17, because
a mention costs a search-and-reread rather than a gate failure. Each deletion commit must retarget
those references at the Rust engine or record the removal here. This is measured, not speculative:
the comment above is a scar from exactly this mistake already happening once.

## 6. Out of scope until decided

* `arena-ledger-sam.sh` (97 lines) and `gen-rlib-dis-sam.sh` (96 lines). Neither is run by the
  runner. They are analysis aids, so they are in the same destination but not on the critical path.
* The Python under `probes-sam/`. Whether "no more python" covers the probe scripts changes the size
  of this job substantially.
* The seven gate suites in the parent workspace (`fibmalloc-sam-tools/tests/{citation,bare,disasm,topology,mutate,quote,runner}_gate_sam.rs`),
  each a `cargo test` target. There is no dispatcher script for them, and none is needed: the runner's
  `gate_tests` stage now invokes the crate directly (see G12), so the suites gate the build instead of
  depending on someone remembering to run them. Their replacement of ad-hoc `mitts test` invocations remains
  the subcommand surface `fib-gates-sam` should present.
* Fixing the three failures in section 2.1. Those are code and documentation defects, and they are
  independent of the harness rewrite. This document only guarantees they stay visible.

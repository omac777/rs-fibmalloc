# Test harness and gates

Extracted from the README 2026-12-21 06:05 (sections Tests, Gates, Harness language, Known open defect) so the
front page can stay about capability. This is the operator's manual for proving the port.

## Running things, fast

All counts below were measured on this board (Milk-V Titan, riscv64), not quoted from another machine. Build and
timing rules (isolated `CARGO_TARGET_DIR` for cold runs, mitts cache on NVMe) are in
`fibmalloc-build-sam.md`. The one-command full pipeline is `./scripts/run-gates-sam.sh` from the library root.

## Tests

All counts measured on this board, not quoted from a log.

| Target | release | debug |
|---|---|---|
| `fibmalloc-core` unit tests | 396 passed, 0 failed | 398 passed, 0 failed |
| `tests/gate_test.rs` | 11 passed, 0 failed | 11 passed, 0 failed |
| `tests/mpsc_test.rs` | 11 passed, 0 failed | 11 passed, 0 failed |
| doc tests | 0 | 0 |

The 2-test release/debug difference is not a skip or a failure: `arena_test.rs` has exactly two
`#[cfg(debug_assertions)]` tests (`window_of_rejects_a_direct_region`, `direct_of_rejects_a_window_region`)
that assert the narrowing guards panic on a mismatched region tag. Those guards compile away in release, so
the tests cannot pass there. 398 `#[test]` attributes in `fibmalloc-core/src` name real tests; a 399th grep
hit at `arena.rs:7036` is prose about the convention, not a test, and the release binary runs 396 of them (the
remaining two are the debug-only narrowing tests above).
Running the same suite with the `run-batch` feature gives 390 passed, 0 failed in release and 392 passed, 0 failed
in debug. The 6-test drop is compile-time, not failure: six tests carry `#[cfg(not(feature = "run-batch"))]`
because they assert the default LIFO magazine (`arena_test.rs:7777`, `:7803`, `:7856`, `:7891`, `:7921`) or that
batching is off (`runs_test.rs:565`), and the feature selects the bitmap specialisation instead. The fifth arena
name is `take_slot_refuses_a_run_that_has_no_vacancy`: its setup drains a run by repeated `take_slot` calls, and
under `run-batch` the first call adopts the whole word into the magazine (`runs.rs:792`) and clears the run's bitmap,
so the loop exhausts the bitmap with slots still cached and the assert fires as setup, not as the refusal it means
to observe; `batch_refill_adopts_a_whole_word_only_when_empty` (`runs_test.rs:439`) covers that adoption instead.
`-- --list` confirms the drop: 398 names in the default debug build, 392 there, none added.

The seven Rust gate suites live in the workspace repository, not here, and all pass against this commit:
`citation_gate_sam` 27 passed / 1 ignored, `bare_gate_sam` 38, `disasm_gate_sam` 13, `topology_gate_sam` 16,
`mutate_gate_sam` 82, `quote_gate_sam` 60, `runner_gate_sam` 27 - 263 passed, 0 failed, 1 ignored. The library
workspace runs 420 in debug (398 + 11 + 11) and 418 in release (396 + 11 + 11), so a run across both repos
is 683 passed, 0 failed, 1 ignored in debug and 681 in release; the two integration binaries and the gate
suites are 11, 11 and 263 in either profile, so the whole gap is the lib target's 2 cfg-gated tests.
## Gates

```sh
MITTS=/path/to/patched/mitts ./scripts/run-gates-sam.sh
```

Runs test, clippy, a cold clippy pass, `cargo doc`, a rustfmt drift check, a
release build, the rlib footprint check, the linker-driver evidence check, and
a linker-banner check that reads `Linker: Wild <version>` straight out of the
`.comment` section of the linked test binary.

It also builds and tests every non-default feature profile. That matters more
than it sounds here, because `run-batch` selects a different *type* for the run
magazine, not just a different code path, so a profile can be broken while every
default-feature stage above stays green.

Five properties of the harness are worth knowing if you reuse it:

* The citation audit does not guess which file an ambiguous name means. A bare basename like `README.md` or
  `Cargo.toml` denotes more than one real file here, because the local tree and the sibling upstream tree
  share names. Range-checking is ambiguity-tolerant by design - a coordinate fails only when it is impossible
  for *every* candidate - but content comparison cannot be, and an early version of the drift check took the
  first candidate under the repository root and reported the others as drift. It did this to a correct
  citation, proposing to move an upstream line number onto a line of our own README; following that advice
  would have edited a true citation into a false one, which is the worst thing a checker can do to a corpus
  whose only purpose is to be trusted. Now a coordinate diff only when the citation identifies one file: a
  unique in-tree candidate is diffed, an `(upstream)` or `(local)` marker written immediately after the
  cluster is honoured, and a genuinely ambiguous one is skipped. Skipping is *counted*, as `drift_skips` in
  the summary, so a rule widened far enough to stop checking anything reads as lost coverage rather than as a
  clean tree. The tests carry a control for this: the same fixture, same edited target, marker removed, must
  still report drift; without it, "found nothing" and "stopped looking" are the same green.
* The root README is part of the scanned corpus. It states gate counts, phase status and defect numbers, all
  of which are claims about lines in other files, yet it was not audited, because the scan list names
  directories and `README.md` is a file. Adding it took two attempts: routing it through the directory walker
  silently scanned nothing, since that walker starts at depth 1 and a plain-file root has no entries below it.
  The only thing that caught this was the file count, which stayed at 65 until the walker was bypassed and
  moved to 66. The lesson is that a coverage claim needs a number next to it that would move if the coverage
  were not real.

* The stages that have to prove something about a compiler invocation delete
  their target directory first. A populated directory is a cache hit that prints
  no `rustc` command line, which would let a zero count read as either a
  violation or a clean pass when in fact nothing ran.
* The feature-profile stage runs under plain `cargo` with its own throwaway
  target directory, not through mitts in the shared one. Mitts can restore a
  cached build, and a restored build says nothing about whether the alternate
  profile compiles. Plain cargo is the stricter check; the stages that need
  mitts' link timing are the ones that use it.
* The patched mitts has to be first on `PATH`, not just named by `$MITTS`. When
  mitts wraps a link to time it, it substitutes itself as the linker driver and
  resolves itself by `PATH` lookup, so a stale `mitts` on `PATH` silently takes
  over the link step. The gate prints which binary it resolved to.

## Known open defect

One real defect is open and unexplained, and it is deliberately not hidden. `bare_gate_sam` aborts
rarely with an allocation request for 1,125,899,906,842,633 bytes, i.e. 2^50 + 9. It does not reproduce on
every run, no cause has been established, and no guard has been weakened and no assertion relaxed to make
the suite green around it. Recorded in `docs-sam/fibmalloc-tools-workspace-sam.md`.

It is unrelated to the arena release-test defect that was open until `9deb4c3`. That one (`whole_refuses_a_rank_past_the_tables`,
failing only in release) turned out to live entirely in a test helper: `drain_windows()` called
`discard_window()` without the `evict()` that every production teardown path performs, leaving the window's
`hot` pointer aimed at unmapped memory. Production `discard_window()` not clearing `hot` is faithful to
upstream, since upstream `purge()` is `evict()` + `discard_window()` and every real caller evicts first. An
earlier commit in this repository attributed a supposed mpsc owner-handoff hang to the same cause; **no such
hang was ever recorded**, that attribution was inference written as observation, and it has been retracted in
both repositories. The defect above is still open precisely because that retraction means nothing here has
explained it.
## Harness language

**Rust everywhere: no python, and no shell as a checker.** Gate logic belongs in Rust test cases that call
real Rust APIs, so the checker is the same language as the code it audits and its own logic is testable
rather than shell-quoted. This is a correctness rule, not a style preference: a checker in a second language
is a second place for a defect to live, and these shell checkers have already produced one misreport that is
documented in the runner itself - `run-gates-sam.sh:544-549` records that a checker killed by a signal
returned rc=137, which the old `else` arm mapped onto "out-of-range citation(s)", sending a lane hunting for
violations that did not exist in the log.

The migration is partly done and this README states which part:

* **Rust, and load-bearing:** the seven gate suites in `fibmalloc-sam-tools`
  (`citation_gate_sam`, `bare_gate_sam`, `disasm_gate_sam`, `topology_gate_sam`, `mutate_gate_sam`,
  `quote_gate_sam`, `runner_gate_sam`). These replaced `check-citations-sam.sh`,
  `check-bare-citations-sam.sh`, `check-cited-drift-sam.sh`, `check-topology-footprint-sam.sh`,
  `gen-rlib-dis-sam.sh`, and the `mutate-*.py` harnesses. Three of those replacements are also what the runner
  now *executes*: the citation screens run in `fib-quote-sam`, the bare sweep in `fib-bare-sam`, and the
  topology footprint in `fib-topology-sam`, so `check-citations-sam.sh`, `check-bare-citations-sam.sh`, and
  `check-topology-footprint-sam.sh` have left the runner entirely and their files are gone.

  The footprint retirement is the clearest case for the rule, and it is not only a change of language.
  `check-topology-footprint-sam.sh` extracted the built rlib and inspected only the first `*-cgu.0.rcgu.o`, but
  this build emits all four pinned tables into the *other* codegen unit, so the script saw zero copies of every
  table and reported a failure on a build that was correct: a stale shell screen was turning a green release red.
  The same blind spot hid the defect the gate exists to catch, because a table duplicated *across* codegen units
  cannot be seen by reading one object. `fib-topology-sam` scans every member, which is the only reading that
  finds that duplication at all. The false failure is pinned by
  `topology_single_object_scan_misses_tables_the_whole_archive_finds_sam`, which builds both codegen shapes from
  raw ELF rather than depending on the deleted script, so the evidence outlives the file.

  Two implementations of one rule are a defect rather than a conservative belt-and-braces choice, because they can
  disagree and nobody then knows which one the build is reporting on. Here they disagreed by failing a correct
  build, and the shell was the wrong one. The same reasoning is why `gen-rlib-dis-sam.sh` still being called by
  nothing is worth cleaning up rather than leaving as a harmless spare.
* **Shell, called by the runner, and not a checker:** `locks-sam.sh`, which is lane-claim coordination rather than
  an audit and has no Rust equivalent yet. It is listed in the `FAIL` loop alongside the gate return codes, but it
  reports which lane owns which file, so it does not duplicate any rule a Rust gate enforces.
* **Shell, called by nothing:** `gen-rlib-dis-sam.sh`, whose census `disasm_gate_sam.rs:1` says it replaced.
* **Python, dead:** 14 `mutate-*.py` / `gen-mutate-rounds-sam.py` / `cite-content-sam.py` files are still
  committed, 12 under `scripts/` and 2 under `probes-sam/`. Nothing calls them - `run-gates-sam.sh` contains
  zero references to `.py` - because `83227dc` moved mutation into the Rust `mutate_gate_sam`. They are waiting
  to be removed.

  They cannot simply be deleted, because `py` is a checkable target extension: a citation pointing into a
  deleted file turns a green gate red. The citation count is worth stating exactly, because the obvious way to
  read it is wrong. 42 coordinate citations in the scanned corpus name a `.py` file, and they do **not** all
  name ours. 15 of them point into 8 of our committed files, in `docs-sam/fibmalloc-arena-lane-sam.md` and in
  `mutate.rs`; those 8 files need their coordinates migrated to the Rust replacement before they can go. The
  other 27 name upstream's own scripts, of which `check.py` accounts for 18 alone, and we never held those
  files - they resolve against the sibling upstream tree, so deleting anything in our tree cannot affect them.
  The remaining 6 of our 14 dead files are cited by nothing and can be removed at any time.

  The citations that do block deletion are the record of which upstream shell or Python step each Rust
  mutation replaced, which is what makes them worth migrating rather than dropping along with the file.
* **Shell that is legitimately shell:** `run-gates-sam.sh` itself is a stage runner. It invokes `mitts` and
  collects pass/fail into an evidence log. Deleting the checkers it calls shrinks it; whether the runner
  should also become a Rust binary is an open question, not a decided one.

## The vertical-slice suite (added 2026-12-21)

`fibmalloc-core/tests/uc_slice_test.rs`: one small scenario test per user-visible promise (UC-01..UC-09),
mapped 1:1 to the C++ examples and tests catalogued in `../../API-SPEC-sam.md` §2 and its Appendix A. Run:

```sh
CARGO_TARGET_DIR=/mnt/rust-ramdisk/target-fibmalloc-sam mitts test --offline --release --test uc_slice_test -v
```

Measured 05:51: 8 passed, 0 failed, 1 ignored (UC-09 teardown, blocked on the reclaim/remote units; see the
implementation-status doc). The suite serialises through its own process-wide mutex because `src/test_lock.rs`
is `pub(crate)` and unreachable from an integration test while the crate is `no_std`.

## Lane coordination

`scripts/locks-sam.sh` is the file-ownership board (claims stored in the git common dir, visible from every
worktree): `acquire <path> [note]`, `release [<path>]`, `list`, `conflicts`. Owner identity is the worktree
directory name, overridable with `OWNER=<name>`. It is advisory but load-bearing: two agents editing
`arena.rs` at once produced a lost review in this project's history. A worker report that does not paste its
`LOCKED:` line and board row does not have a claim.

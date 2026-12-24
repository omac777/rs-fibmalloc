# Test harness and gates

Extracted from the README 2026-12-21 06:05 (sections Tests, Gates, Harness language, Known open defect) so the
front page can stay about capability. This is the operator's manual for proving the port.

## Running things, fast

All counts below were measured on this board (Milk-V Titan, riscv64), not quoted from another machine. Build and
timing rules (isolated `CARGO_TARGET_DIR` for cold runs, registry cache on NVMe) are in
`fibmalloc-build-sam.md`. The one-command full pipeline is `./scripts/run-gates-sam.sh` from the library root.

## Tests

All counts measured on this board, not quoted from a log.

| Target | release | debug |
|---|---|---|
| `fibmalloc-core` unit tests | 420 passed, 0 failed | 422 passed, 0 failed |
| `tests/gate_test.rs` | 11 passed, 0 failed | 11 passed, 0 failed |
| `tests/mpsc_test.rs` | 11 passed, 0 failed | 11 passed, 0 failed |
| `tests/resize_exhaustion_sam.rs` | 1 passed, 0 failed | 1 passed, 0 failed |
| `tests/uc01_sizes_test.rs` | 7 passed, 0 failed | 7 passed, 0 failed |
| `tests/uc02_realloc_test.rs` | 9 passed, 0 failed | 9 passed, 0 failed |
| `tests/uc_slice_test.rs` | 9 passed, 0 failed | 9 passed, 0 failed |
| `fibmalloc` (facade) unit tests | 21 passed, 0 failed | 21 passed, 0 failed |
| facade `tests/` (5 binaries) | 29 passed, 0 failed | 29 passed, 0 failed |
| `fibmalloc-abi` | 0 (no test targets) | 0 |
| doc tests | 0 | 0 |

The library workspace is therefore ~~520 passed, 0 failed, 0 ignored in debug~~ **540 passed, 0 failed, 0 ignored in debug** across 13 test binaries plus two doc-test targets, and ~~518~~ **538 in release**: ~~470~~ **472** from `fibmalloc-core` and ~~50~~ **68** from the facade, measured 16:54Z at the current tree with `cargo test --workspace`.

**[16:54Z, dromedary: that line was stamped 05:14Z and had gone stale in both of its numbers, which is why the figures are struck through rather than replaced silently. Only part of the movement belongs to row 5. The core figure rose by exactly 2, which accounts cleanly: `push_zeroed_commits_the_whole_grant_not_just_the_request` in `src/arena_test.rs` and `uc10_zeroed_grant_is_cleared_across_its_committed_extent` in `tests/uc_slice_test.rs`. The facade figure rose by 18, and row 5's UC-10 files are 7 tests of that (1 scenario + 6 matrix cases); the other 11 are not mine to attribute, so they are left unexplained rather than claimed. Also note the counts are of `test result:` summaries over 18 targets in the three-member workspace, so a reader who sums "13 binaries plus two doc-test targets" will not reach 540 by hand from the table above.]

The 2-test release/debug difference is not a skip or a failure: `arena_test.rs` has exactly two
`#[cfg(debug_assertions)]` tests (`window_of_rejects_a_direct_region` at `:7070`,
`direct_of_rejects_a_window_region` at `:7088`) that assert the narrowing guards panic on a mismatched region tag.
Those guards compile away in release, so the tests cannot pass there. 422 `#[test]` attributes in
`fibmalloc-core/src` name real tests and `-- --list` reports exactly 422 names in debug; a 423rd grep hit at
`arena.rs:7240` is prose about the convention, not a test.
Running the same suite with the `run-batch` feature gives 414 in release and 416 in debug. The 6-test drop is
compile-time, not failure: six tests carry `#[cfg(not(feature = "run-batch"))]` because they assert the default LIFO
magazine or that batching is off - `small_grants_the_first_slot_of_a_new_run_and_lists_it` (`arena_test.rs:7786`),
`take_slot_hands_out_every_slot_and_unlinks_the_run_when_none_remain` (`:7812`),
`take_slot_refuses_a_run_that_has_no_vacancy` (`:7864`),
`cache_slot_returns_a_slot_to_its_run_without_touching_the_window` (`:7900`),
`cache_slot_purges_a_trimming_window_the_free_empties` (`:7930`), and `batching_is_off_in_the_default_profile`
(`runs_test.rs:578`). The feature selects the bitmap specialisation instead. `take_slot_refuses_a_run_that_has_no_vacancy`
needs the separate note: its setup drains a run by repeated `take_slot` calls, and under `run-batch` the first call
adopts the whole word into the magazine (`runs.rs:792`) and clears the run's bitmap, so the loop exhausts the bitmap
with slots still cached and the assert fires as setup, not as the refusal it means to observe;
`batch_refill_adopts_a_whole_word_only_when_empty` (`runs_test.rs:452`) covers that adoption instead.
`-- --list` confirms the drop: 422 names in the default debug build, 416 there, none added (measured as a set
difference, not inferred from the count).

The eleven Rust gate suites live in the workspace repository, not here, and all pass against the commit this
version of the file was measured on: `bare_gate_sam` 39, `citation_gate_sam` 36 passed / 1 ignored,
`disasm_gate_sam` 13, `topology_gate_sam` 16, `mutate_gate_sam` 90, `mutate_alloc_sam` 7, `mutate_free_sam` 11,
`mutate_resize_sam` 8, `quote_gate_sam` 86 passed / 1 ignored, `register_gate_sam` 15, `runner_gate_sam` 27 -
**348 passed, 0 failed, 2 ignored**, identical in debug and in release (both profiles list the same 37 citation
test names). With the tooling crate's own 13 unit tests and `fib-fast-sam`'s 3, that crate is **364 in either
profile**. `-- --list` in each profile is the check, not a count comparison: the suite totals do not move with
opt-level because none of these tests are `cfg`-gated on it.

The gate runner prints **363** for the same crate. The missing test is `gate_drift_against_head_sam`, excluded by
the runner at `run-gates-sam.sh:783`, and its own comment gives the reason: that test compares every cited line in
the working tree against its blob at `HEAD`, so it fails on any uncommitted edit that moves a cited line, which is
the ordinary state of a lane mid-repair. Making it fatal would mean the gate that validates an edit can only be
passed by committing the edit first. It is not a weak test and should be run explicitly before committing, where
`HEAD` equals the tree and it compares every coordinate instead of none. So 363 (runner, drift excluded) and 364
(drift included) are both correct and do not contradict each other.

A run across both repos is therefore **884 passed, 0 failed, 2 ignored in debug** and **882 in release**.

## Gates

```sh
CARGO_TARGET_DIR=/mnt/rust-ramdisk/target-fibmalloc-sam ./scripts/run-gates-sam.sh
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
  target directory rather than the shared one, so no cache of any kind can stand
  in for a real compile of the alternate profile. That is the stricter check.
  There is no wrapper on the link path any more: cargo honours the linker
  settings in `.cargo/config.toml`, and the linker-evidence stage reads them
  directly out of a cold verbose build and the artifact's `.comment`, which is
  the same proof the old PATH-precedence rule reached indirectly. The runner
  prints which `cargo` it resolved to, so a stale wrapper still shows up.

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
documented in the runner itself - `run-gates-sam.sh:563-568` records that a checker killed by a signal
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
* **Shell that is legitimately shell:** `run-gates-sam.sh` itself is a stage runner. It invokes `cargo` and
  collects pass/fail into an evidence log. Deleting the checkers it calls shrinks it; whether the runner
  should also become a Rust binary is an open question, not a decided one.

## The vertical-slice suite (added 2026-12-21)

`fibmalloc-core/tests/uc_slice_test.rs`: one small scenario test per user-visible promise (UC-01..UC-09),
mapped 1:1 to the C++ examples and tests catalogued in `../../API-SPEC-sam.md` §2 and its Appendix A. Run:

```sh
CARGO_TARGET_DIR=/mnt/rust-ramdisk/target-fibmalloc-sam cargo test --offline --release --test uc_slice_test -v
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

## Crust and ABI test authoring (added 2026-12-23)

Three integration binaries under `fibmalloc/tests` were written across `0797855`..`a77967c`, and twelve things were
learned writing them and then re-verifying the results after `c9316e5` showed the release runs were not trustworthy.
Every line coordinate below was read back from the file in the session that wrote this section,
and each cited line contains the expression it is offered as a witness for.

- **`GlobalAlloc` has no `realloc_zeroed` on this toolchain.** Measured by compile-only probe against
  `rustc 1.103.0-nightly (bd0fb336e 2026-12-21)`: a file calling `GlobalAlloc::realloc_zeroed` fails with E0782 while
  the byte-identical file calling `realloc` builds clean. The four members the trait does have are the ones our impl
  provides: `alloc` at `fibmalloc/src/lib.rs:666`, `dealloc` at `fibmalloc/src/lib.rs:670`, `realloc` at
  `fibmalloc/src/lib.rs:678`, `alloc_zeroed` at `fibmalloc/src/lib.rs:694`. So a zeroed-growth promise cannot be made
  through the global allocator at all: no path in the `realloc` family zeroes (`write_bytes` appears in the
  alloc-side helpers only), and the reachable spelling is `alloc_zeroed` for the new size plus a copy of the kept
  prefix. Do not write a test or a doc asserting otherwise.

- **An inherent method shadows the trait method, so the trait call has to be qualified.** `impl Allocator` defines
  inherent `alloc` (`fibmalloc/src/lib.rs:549`), inherent `alloc_zeroed` (`fibmalloc/src/lib.rs:555`), inherent
  `dealloc` (`fibmalloc/src/lib.rs:576`) and inherent `realloc` (`fibmalloc/src/lib.rs:604`), where the inherent
  `realloc` takes `new: Layout` and the trait one takes `new_size: usize`. A plain
  `Allocator::realloc(..)` therefore tests a *different function* than the one `std` calls, silently. The expression
  form is the only way to reach the trait: `GlobalAlloc::realloc(&ALLOC, p, layout, new_size)`, as used at
  `fibmalloc/tests/global_allocator_sam.rs:275`.

- **One test binary is one process, so a coarse allocator mutation can kill the harness instead of the test.** The
  global-allocator suite installs the allocator at file scope (`fibmalloc/tests/global_allocator_sam.rs:13`), which
  routes libtest's own `String` and `Vec` traffic through the mutated code. A whole-function mutation - `alloc_zeroed`
  delegating to `alloc`, or `realloc` dropping the copy - can abort during setup or while the report is printed, and
  the failure then names no assertion and reads like an infrastructure fault. Mutate one token at a time, and require
  the panic message to be the intended one before recording a kill.

- **A zeroing test must dirty the extent it recycles, or it can pass for free.** Freshly mapped pages already read
  zero, so "every byte is 0" on a brand-new grant is vacuous; the first draft of one such test survived a mutation that
  removed the zeroing entirely. The witnesses that hold do it in sequence: `fibmalloc/tests/abi_interpose_sam.rs:873`
  writes `0xA5` across the block, the block is freed, `fibmalloc/tests/abi_interpose_sam.rs:875` re-requests the same
  shape, and the assert message reports whether the reuse actually happened. Keep the reuse in the message, because a
  later edit that stops recycling turns the test green-but-weak rather than red.

- **`cfree` is not exported by this host's glibc.** `nm -D --defined-only /lib64/lp64d/libc.so.6` returns no match,
  so declaring it in the test's `unsafe extern "C"` block makes the *test binary* fail to link - which looks like a
  defect in the ABI crate and is not. Resolving it by lookup instead (`fibmalloc/tests/abi_interpose_sam.rs:666`) is
  both buildable and a stronger claim: it shows the preloaded artifact answers a real symbol lookup.

- **`LD_PRELOAD` does not interpose a direct call to a weak glibc symbol in the release profile.** This host's
  `libc.so.6` exports `memalign`, `valloc`, `pvalloc`, `malloc_trim` and `mallopt` as WEAK, and in a release build
  the RISC-V linker statically binds a direct `extern "C"` call to that definition, so the linked test binary
  carries zero `R_RISCV_JUMP_SLOT` relocations for them and the preload never sees the call. A debug build does
  emit the jump slot, which is the whole debug-green/release-red trap: measured on this host, a release child
  calling `memalign(24, 48)` directly got a live glibc pointer where the artifact returns null, so the assertion
  that reads "the artifact refuses a non-power-of-two alignment" was testing glibc. `dlsym(RTLD_DEFAULT, name)`
  resolves through the global scope in load order and so does reach the preload, which is why the obsolete family
  is resolved that way (`fibmalloc/tests/abi_interpose_sam.rs:697` onward) instead of declared. The test is only
  honest in the profile the gate runs, so run it under `--release` before claiming interposition coverage - and
  check which artifact it loaded while you are there, because running it under `--release` turned out not to be
  enough on its own, see the next bullet.

- **A `--release` test can preload a debug artifact and still print green.** The harness had this defect until
  `c9316e5`, and it could have masked both traps below without either showing up as a failure, because it is a bug
  in the *test* rather than in the code under test:
  `searched_dirs` appended `$CARGO_TARGET_DIR/debug` before `.../release` in a hardcoded `["debug", "release"]`
  loop, and the nested fallback ran `cargo build -p fibmalloc-abi` with no `--release`, so a release test either
  picked up a leftover debug cdylib or manufactured one. Every assertion still runs and still passes, and the only
  thing lost is the profile the gate asked for, which is precisely a silent invalidation. The tell is not the test
  output but the target dir: a release run that creates `debug/libfibmalloc_abi.so` and leaves `release/` without
  one is lying. Fix is one predicate, `own_profile()` from `cfg!(debug_assertions)`, used both to filter the
  searched directories and to add `--release` to the fallback build.

  Two things this taught that are worth keeping separately. First, I added a second guard that re-checked the
  chosen path against the profile and then deleted it: `FIBMALLOC_ABI_SO` returns before the search by design, and
  every other candidate already came from a directory filtered by that same predicate, so the check could not fire.
  A validation that is unreachable reads as defence and contributes nothing. Second, the substitution is not
  detectable from a passing result, so the only honest evidence is the path and its mtime - record both when you
  report a run. Do not talk yourself into thinking the two builds are equivalent: the ABI crate has no
  `debug_assert` and no `cfg(debug_assertions)` of its own (measured: 0 occurrences in `fibmalloc-abi/src/lib.rs`),
  but the cdylib statically links the facade and the core, and the shipped sources carry 92 (`arena.rs` 88,
  `tree.rs` 4) plus 3 in the facade - `arena_test.rs`'s 67 do not count, being test-only and not linked in. The two
  artifacts also differ in size, 4901800 bytes debug against 4702144 release. Whether any of that is observable
  through these particular witnesses is a question I did not answer; it is not a licence to load whichever build the
  search happens to find.

  Consequence, stated because it affects claims already committed: any release run made through the harness before
  `c9316e5` is unusable as release evidence about the artifact, because that harness could substitute a debug
  cdylib without saying so and I recorded no artifact path for those runs. Whether `c945839`'s release-green
  actually loaded a debug build is not something I can establish after the fact - I did not capture the path at the
  time, which is the gap this bullet exists to close. The debug-profile findings in that commit stand on their own,
  since the weak-symbol binding and the LLVM fold were each observed in the profile they are claimed for.

- **LLVM folds an inline `.is_null()` on a direct allocator call in release, so the assertion is erased.** rustc
  gives a direct `extern "C" fn calloc` the allocator non-null contract, and at `-O` the comparison disappears
  before the call is emitted: `--emit=llvm-ir` reduces a probe body of `calloc(usize::MAX, 2).is_null()` to a bare
  `ret i1 false` with no `call @calloc` at all. The overflow assertion therefore became an unconditional release
  panic while a debug build kept the real call, and the same fold turned the `!seed.is_null()` reuse checks into
  `assert!(true)`. Caught by an in-process contradiction rather than by reading: the child printed
  `calloc(MAX,2) -> 0x0` on one line and panicked on the next, which is only possible if the two spellings
  compiled differently. Binding the result to a `let` also defeats it; resolving through a function-pointer
  variable does both that and the weak-symbol problem above, which is why `calloc` goes through `dlsym` here even
  though it is a strong export. `aligned_alloc` and `posix_memalign` are not affected: the IR keeps a real
  comparison for them (`dereferenceable_or_null`), measured in the same probe run.

- **The ABI crate cannot be unit-tested in place.** `fibmalloc-abi/Cargo.toml:16` declares
  `crate-type = ["staticlib", "cdylib"]` and `:20` sets `test = false`, and the comment between them gives the reason:
  compiling that source as a test binary installs strong `malloc`/`free` in the process running the suite, so the
  harness allocator is replaced by the code under test. Coverage therefore links the built artifact and drives a child
  process under `LD_PRELOAD`, gated on a marker env var so that a plain `cargo test` cannot report interposition when
  nothing was preloaded.

- **An ABI mutation is only evidence if the artifact is newer than the source.** Rebuild the shared object and check
  the mtime ordering against `fibmalloc-abi/src/lib.rs` before reading a survivor as an equivalence - a stale
  `.so` made a killed mutant look alive in this lane. Build into a scratch `CARGO_TARGET_DIR` so another lane's timing
  run is not moved, and restore the source in the same command that reads the result, confirming the md5 against a
  saved copy and that `git status` is clean for that path. One trap inside that trap: a scratch target directory
  carries two copies of the artifact, `debug/deps/libfibmalloc_abi.so` and `release/libfibmalloc_abi.so`, and they
  are not the same build - so verify the *exact path* `LD_PRELOAD` receives, and when a result contradicts a mutation
  you can see in the source, suspect a second `cargo build` you did not intend to run before you suspect the test.

- **Discriminating inputs are chosen by what the arithmetic folds to, not by what looks extreme.** Three from this
  cycle. `calloc(usize::MAX, 2)` passes vacuously against a wrapping multiply, because `MAX - 1` is still far too large
  to allocate and the implementation refuses it for the wrong reason; `calloc(2^32, 2^32)` wraps to exactly 0, which
  the size clamp then turns into a live block, so only the second separates a checked multiply from any other
  arithmetic. `pvalloc` at the top of the address space is the `checked_add` probe for the same reason: a wrapping
  round-up folds to 0 and the clamp resurrects it. And `valloc` versus `pvalloc` needs a *strict* inequality on usable
  size, measured at 4096 against 8192 for a 1025-byte request, because "at least a page" is true of both and therefore
  cannot fail.

Two alignment guards remain documented as equivalences rather than gaps, and the mechanism is recorded so a future
survivor is not misread as missing coverage: removing either the zero test or the power-of-two test from
`aligned_alloc` or `memalign` leaves every assertion passing, because the shared helper builds a layout at
`fibmalloc-abi/src/lib.rs:129` and `from_size_align` there rejects the same inputs through the same error path. The
third arm in `posix_memalign`, the multiple-of-pointer-size test at `fibmalloc-abi/src/lib.rs:333`, is *not*
equivalent, since a layout of alignment 4 is well-formed: its witness is the `rc == 22` assertion a few lines after the
sub-pointer call in the child body, and it was verified by deleting that arm and observing both the child's panic and
the parent test's FAILED status.

A third equivalence sits in `realloc`, and it is the kind a doc-only claim would have missed. The explicit
zero-size arm in the ABI wrapper (`fibmalloc-abi/src/lib.rs:200`, which calls `free` at `:204` and returns null at
`:205`) is removable with every assertion in `fibmalloc/tests/abi_interpose_sam.rs` still passing, measured in the
release profile by replacing its condition with `false`. A mutant that removes it does not stop at the refusal: the
wrapper falls through to a layout built at `fibmalloc-abi/src/lib.rs:207` and hands the work to the facade at
`fibmalloc-abi/src/lib.rs:215`.

The facade does the same thing on its own. `realloc_from_ptr` is declared at `fibmalloc/src/lib.rs:437`, tests
`new.size() == 0` at `:441`, calls `dealloc_in` at `:443`, and returns null at `:444`, and `Allocator::realloc_ptr`
delegates to it at `:590`. So the wrapper arm is a short-circuit, not the mechanism, and the child's `realloc(b, 0)`
witness still saw release semantics with the arm deleted: the assertion that appears to pin the wrapper actually
pins the facade. That is a survivable mutant, not a blind test, because the facade states the same contract in its
own comment at `fibmalloc/src/lib.rs:364` ("A zero `new.size()` frees and returns a dangling pointer"), so the
behaviour is specified rather than accidental. The lesson is the order of work: a survivor is only an equivalence
once the code below it has been read, and reading it here was the difference between "this guard is untested" and
"this guard is redundant with a documented one".

- **A mutant that does not compile is not a kill, and the stale-artifact trap is where you find out.** Every
  verdict above was re-measured after `c9316e5` against a release cdylib whose mtime matched the run, because
  the harness defect meant earlier release numbers could have come from a debug artifact. Six claims, six
  results: `calloc` `checked_mul` -> `wrapping_mul` FAILED at `fibmalloc/tests/abi_interpose_sam.rs:865`; the
  `posix_memalign` word arm at `fibmalloc-abi/src/lib.rs:333` FAILED at `:819`; the `realloc(p, 0)` arm at
  `:200` passed 5/5, so the equivalence stands; `aligned_alloc` `:262` and `memalign` `:275` both passed 5/5
  with the power-of-two test deleted, so those two equivalences stand too; and `alloc_zeroed` -> `alloc` at
  `:176` FAILED at `:879` with the report `1234 of 4096 bytes from calloc(64,64) are not zero (extent reused:
  true)`. The seventh attempt is the one worth remembering: my first `pvalloc` mutant replaced the
  `checked_add` at `fibmalloc-abi/src/lib.rs:301` and left the `.map` behind, which is not a one-token swap:
  `wrapping_add` returns `usize` where the arm matches on `Option`, so the mutant does not typecheck. Three tests
  went FAILED and the panic text was a rustc `E0599`, not an assertion. Had I recorded "FAILED, therefore killed"
  I would have logged a kill that measured a syntax error. Two mechanisms saved it: the harness compares the
  artifact against the source mtime (`fibmalloc/tests/abi_interpose_sam.rs:127`) so a stale `.so` cannot answer
  for new source, and I read the panic text instead of the status line. The corrected mutant keeps the `Option`
  shape and removes only the refusal, and it dies honestly at `:803` with
  `pvalloc served a size at the top of the address space instead of refusing it`. A mutant must preserve the
  types its neighbours match on; if it changes the shape of an expression as well as its arithmetic, you are
  testing whether rustc is installed.

## Row 5 breadth at core altitude (added 2026-12-24)

> **Superseded in part, 2026-12-24 19:45Z.** This section was written while `Arena::push_zeroed` zeroed through a
> raw `write_bytes`. That function now forms a `&mut [u8]` instead, which makes the checker claims below true of
> the *old* shape only. The conclusion `So the mutant survives miri`, the caveat `deliberately not taken in this
> commit`, the heading `Why no in-repo round can claim that kill yet`, and `B stays ½` are all superseded by
> `## Row 5 closed at checker altitude`, which records what was measured after the change. The analysis of the raw
> shape is kept because it is why the change was made, and the control table below is still the evidence for how
> miri treats each shape.

Row 5's `B` was credited ½ with all of its breadth evidence at the crust: `ZEROED_EDGE` judged width through
`fibmalloc/tests/uc10_calloc_matrix_sam.rs`, and nothing measured how the *core* battery discriminates. That is
now measured rather than assumed, and one earlier explanation of the surviving mutant turned out to be wrong.

**The matrix.** `fibmalloc-core/tests/uc10_zeroed_test.rs` enters `Arena::push_zeroed` directly, with no facade,
no ABI, and no `Layout` in the path. Seven cases:

- `every_rung_clears_its_committed_extent_after_reuse`
- `zeroed_grant_width_matches_the_plain_grant_width`
- `object_array_totals_clear_their_grant_whole`
- `mass_zeroed_grants_stay_zero_distinct_and_writable`
- `zeroing_a_grant_leaves_live_neighbour_grants_intact`
- `no_grant_is_a_null_pointer_with_a_nonzero_length`
- `degenerate_zeroed_requests_answer_the_empty_chunk`

Baseline debug: **7 passed, 0 failed** (`cargo test -p fibmalloc-core --test uc10_zeroed_test`).

**Measured core extents** (debug, RISC-V Fedora, from a throwaway probe that was then deleted; the assertions in
that file are the durable record). Request `n`, then the committed extent, which `push` and `push_zeroed` agreed
on at every rung:

| n | 1 | 8 | 64 | 200 | 400 | 1024 | 4096 | 8192 | 65536 |
|---|---|---|---|---|---|---|---|---|---|
| extent | 32 | 32 | 64 | 224 | 416 | 1024 | 4096 | 8192 | 86016 |

Four requests are answered exactly (`64, 1024, 4096, 8192`), so at those rungs there is no byte past the request
to read and the ladder alone cannot separate a grant-width clear from a request-width clear. Five are answered
wider (`1, 8, 200, 400, 65536`), which is what makes the width mutants killable here. These differ from the
crust's `usable_size` numbers for the same ladder (24/88/216/408/1272/8184/12280/86008), because `usable_size`
reads the tagged run bookkeeping rather than the grant.

**The sweep.** `ZEROED_CORE_MATRIX` re-applies the same five core edits judged by this matrix, run as
`FIBMALLOC_MUTATE_FULL=1 FIBMALLOC_MUTATE_ROUND=zeroed-core-matrix cargo test -p fibmalloc-sam-tools --test
mutate_zeroed_sam zeroed_core_matrix_full_sweep -- --nocapture`. Measured, dev profile:

```text
killed=4 survived=1 bad=0 skipped=0 restored=yes
baseline: SURVIVED (tests ran, 7 ok)
GAP null guard dropped
```

`grant not cleared`, `clear the request not the grant`, `clear half the grant` and `grant source returns empty`
die here. The runner names the target (`--test uc10_zeroed_test`) for the reason already recorded above: cargo
stops at the first failing target and the classifier sums the summaries it can see, so an unnamed battery can
report a clean total for a binary that never started.

**The survivor, and a correction to why it survives.** The earlier note in `docs-sam/lessons-python-harness-sam.md`
said a throwaway miri probe "settled it" by rejecting `write_bytes(null, 0, 0)`. The probe output quoted there is
real but was misattributed. Re-measured 2026-12-24 on `miri 0.1.0 (bd0fb336e8 2026-12-21)`, `rustc 1.103.0-nightly`:

- A **literal** null (`let p: *mut u8 = core::ptr::null_mut();` then the zero-length write) is rejected with
  *"calling this function with a null pointer is undefined behavior, even if the result of the function is
  unused"*, and the note says `#[deny(invalid_null_arguments)] on by default`. That is a **rustc compile-time
  lint**, not an interpreter finding: it aborts before miri evaluates anything, and it needs the null to be
  statically provable.
- A **runtime-computed** null - the same pointer returned through an `#[inline(never)]` setter, which is the
  shape `Arena::push_zeroed` actually has, since `c.ptr` comes from `self.push(n)` - is **accepted** at length
  zero: the test passes under miri. The lint cannot see through the call.

**The control, because "miri accepted it" alone is ambiguous.** That result is consistent with two different
stories - the interpreter is blind to null arguments, or this program never reaches a shape the interpreter
would flag - and the dashboard needs to know which. `fibmalloc-core/tests/uc10_zeroed_miri_control_sam.rs`
separates them by holding everything but the length fixed. Measured on the same toolchain:

| shape, null computed at runtime | miri |
| --- | --- |
| `write_bytes(null, 0, 0)` - what the mutant reaches | accepted, no diagnostic |
| `write_bytes(null, 0, 1)` - unreachable here | `Undefined Behavior: memory access failed: attempting to access 1 byte, but got null pointer` |
| `slice::from_raw_parts(null, 0)` | `Undefined Behavior: constructing invalid value of type &[u8]: encountered a null reference` |

So miri is not blind: it diagnoses a null access of any non-zero length, and it diagnoses a null slice base
even at length zero. What it does not diagnose is a null *argument* to a zero-length raw write, because
`write_bytes` takes a bare pointer and a length, and the call with length zero states an obligation nothing in
the program has to discharge. That is a property of the shape, not of the toolchain. The control case is
`#[ignore]`d and its write is `#[cfg(miri)]`-gated, because the expected outcome is an abort, not a pass, and on
hardware the same write is a segfault rather than a report. The probe shapes were re-run in **separate** test
targets after a combined run gave a contradictory table: within one binary, `invalid_null_arguments` fires at
compile time for the literal shape and aborts the whole target, so the runtime case never executes and reads as
a compile error. A probe suite where one case can hide another is exactly the failure already recorded above for
mutation batteries.

So the mutant survives miri, not just the runtime batteries. It also survives the full boot-dependent scenario
under miri only in principle: miri cannot run that scenario at all, because `Arena::boot()` maps `PROT_NONE`
(`fibmalloc-core/src/va.rs:115`, the `PROT_NONE` argument at `:118`) and miri does not support that protection.
That is the same stop recorded in `STATE-RUST-PORT-sam.md` §2b/§7.1, re-measured here.

To keep that blocker from hiding a green run, `fibmalloc-core/tests/uc10_zeroed_miri_sam.rs` is deliberately a
**no-boot** tier: it exercises only the null-answer paths reachable without provisioning (`push_zeroed(0)` and
the oversized/overflow shapes). It passes under miri (baseline) and it does **not** kill the guard mutant - and
the mutant was then run against this file directly, with the harness's own edit applied at `arena.rs:7530`, to
remove any doubt that a scratch analogue was standing in for the real thing: `1 passed; 0 failed`. The
invocation is `RUSTFLAGS="" MIRIFLAGS="-Zmiri-disable-isolation" cargo +nightly miri test -p fibmalloc-core
--test uc10_zeroed_miri_sam`. `RUSTFLAGS=""` is not cosmetic: `.cargo/config.toml` carries `-C
instrument-coverage`, and the interpreter's build cannot satisfy it
(`error[E0463]: can't find crate for profiler_builtins`).

**What the survivor is, and is not.** The seventh case pins the premise the survivor depends on: no reachable
grant is ever a null pointer with a non-zero length, so the only write the mutant can reach is
`write_bytes(null, 0, 0)`. That makes it behaviour-indistinguishable. It does **not** make it safe - rustc's own
wording says the null argument is UB "even if the result of the function is unused", so removing the guard is a
soundness defect that no functional oracle can see. It is therefore recorded as a gap (`B` stays ½), not as an
equivalence, and `Mutant::count_equiv` is still 0 across every row 5 round.

**What would close it, and what would not.** Not another test: the seventh case pins the premise, so every
functional battery already agrees the mutant is unobservable, and the control above shows the interpreter
agrees for the same reason. An earlier draft of this section recommended "a miri run with `MIRIFLAGS` forcing an
invalid-null diagnosis". That was written before checking and it is wrong: an unknown `-Zmiri-*` name fails with
`error: unknown unstable option`, and no flag on this build makes a raw-pointer argument non-null by decree.
What does work is the **type**, and it was measured here rather than argued. The enforcement lives in the
contract a value carries - a `&mut [u8]` base must be non-null at any length, while `write_bytes` pairs its
pointer with a length that can be zero - so rewriting the same zeroing as
`core::slice::from_raw_parts_mut(c.ptr, c.len).fill(0)` and applying the harness's own guard edit makes the tier
abort with `error: Undefined Behavior: constructing invalid value of type &mut [u8]: encountered a null
reference`, where the shipped `write_bytes` form passes. Measured 2026-12-24 18:42Z, both directions, with
`arena.rs` restored byte-exact afterwards (`git status --porcelain` empty).

That one-line expression change is a real candidate, and it was deliberately not taken in this commit: it moves
the core mechanism away from the shape the register records for upstream
(`micron::bzero(mem.ptr, mem.len)`, [arena-push-zeroed-2]), and it would require all six row 5 rounds to be
re-swept because several mutants anchor on the write line itself. Its effect on emitted code is **not** measured:
row 5 has no release or asm tier, so any claim there would be a guess. <mark>Measured since, 19:55Z, and the guess
that the change carried an emission cost was wrong: see the asm note under `Row 5 closed at checker altitude`.</mark> Measured caveat, stated so the candidate is
not oversold: the slice form does not make any *runtime* battery see the defect either, because on hardware
`from_raw_parts_mut(null, 0)` faults nothing and `fill(0)` writes no bytes. What it buys is that a checker which
carries the reference contract can see the shape at all. Recorded as the next step, with the caveat that a kill
obtained by rewriting the code under test must be reported as "the checker now sees this shape", not as "the
defect was always visible".

**Why no in-repo round can claim that kill yet, measured on the harness itself.** Turning the slice form into
`B` evidence needs a miri battery the harness can actually run, and three separate obstacles were checked rather
than assumed:

- `Runner::args` builds argv starting with the literal `"test"` (`mutate.rs:1487`), so `Runner::extra` cannot
  inject the `miri` subcommand ahead of it. The supported seam is `Runner::program`, documented as taking a
  wrapper (`mutate.rs:1443`), which would have to reinterpret that leading `test`. Resolved by
  `fibmalloc-sam-tools/src/bin/fib-miri-sam.rs`.
- The wrapper cannot simply name `cargo-miri`: `/home/fedora/.cargo/bin/cargo-miri` is a symlink to `rustup`, and
  invoking it directly fails with `fatal error: cargo-miri called without RUSTC set; please only invoke this
  binary through cargo miri`. So the wrapper must drive `cargo +nightly miri`.
- The wrapper cannot clear the coverage flag through cargo config: `--config build.rustflags=[]` and
  `--config target.riscv64gc-unknown-linux-gnu.rustflags=[]` both still fail with
  `error[E0463]: can't find crate for profiler_builtins`, because the flags live under the `[target.*]` table at
  `.cargo/config.toml:77` and that array is not emptied by those overrides. Only `RUSTFLAGS=""` works, and
  `Runner::run` (`mutate.rs:1500-1512`) spawns without touching the environment, so it is the wrapper that must
  set it.

That makes a miri round a small Rust wrapper plus a round declaration, not a harness rewrite, and that is the
honest shape of the remaining work: the code decision above, then a wrapper that is allowed to exist under
`AGENTS.md` because it is a cargo bin rather than a shell script.

## Row 5 closed at checker altitude (2026-12-24 19:45Z)

The candidate above was taken. `Arena::push_zeroed` now zeroes through a slice, at
`fibmalloc-core/src/arena.rs:7547`, on library commit `4b6fe80`:

```rust
unsafe { core::slice::from_raw_parts_mut(c.ptr, c.len) }.fill(0);
```

The guard at `:7530` and the written extent are unchanged, so this is not a behavior fix. What changed is which
checker can see the obligation. The same zeroing, same mutant, same battery, three profiles:

| profile | guard dropped | why |
| --- | --- | --- |
| debug runtime | **killed** | std's `slice::from_raw_parts_mut` runs `ub_checks::check_language_ub`, whose precondition is a non-null aligned base, and with debug assertions on that precondition becomes a runtime assertion which panics before the fill |
| miri | **killed** | the interpreter validates the `&mut [u8]` when it is constructed: `error: Undefined Behavior: constructing invalid value of type &mut [u8]: encountered a null reference` |
| release | survives | `check_language_ub` returns `!cfg!(miri) && intrinsics::ub_checks()` (`library/core/src/ub_checks.rs:105` on the nightly in use). Outside the interpreter the first term is true, but `ub_checks()` follows debug assertions and is false in a release build, so the whole precondition check is compiled out |

The miri row was re-measured on the shipped file, not a scratch analogue: guard replaced with `if false` at
`:7530`, `RUSTFLAGS="" MIRIFLAGS="-Zmiri-disable-isolation" cargo +nightly miri test -p fibmalloc-core
--test uc10_zeroed_miri_sam`, abort as above, `arena.rs` restored byte-exact. 2026-12-24 19:43Z, `rustc
1.103.0-nightly`.

**Both claims from the section above are now re-scoped, not retracted.** It said the slice form buys checker
visibility and not a runtime kill. The visibility half holds, and the visibility is now durable because the code
carries it. The runtime half is stronger than that section allowed: debug *does* kill it, because the section
reasoned from hardware behaviour (`from_raw_parts_mut(null, 0)` faults nothing) and skipped the std precondition
check that debug builds insert at the constructor. And its `the mutant survives miri` was a statement about the
raw shape, which is no longer the shape under test.

### The miri round is a harness round now, not a manual invocation

Three obstacles were checked rather than assumed: `Runner::args` hardcodes a leading `"test"` argv element
(`mutate.rs:1487`), `cargo-miri` refuses to run outside `cargo miri`, and the repo's `-C instrument-coverage`
cannot be emptied through `--config` because it lives under a `[target.*]` table. So the seam is `Runner::program`
plus a Rust cargo bin, `fibmalloc-sam-tools/src/bin/fib-miri-sam.rs`, which is permitted by `AGENTS.md` precisely
because it is a cargo bin and not a shell script. It takes the runner's own argv, rewrites the leading `test` to
`+<toolchain> miri test`, clears `RUSTFLAGS`, sets `MIRIFLAGS` (override `FIBMALLOC_MIRI_FLAGS`, toolchain override
`FIBMALLOC_MIRI_TOOLCHAIN`), and refuses any argv it cannot rewrite rather than pretending to have run miri.
Three tests pin that contract: that the driver receives the runner's argv with a leading `test` and no `--lib`,
that a refusal exits non-zero and prints its contract failure instead of looking like a miri finding, and that the
round's filter reaches the no-boot tier and no other target.

`ZEROED_MIRI` (round `zeroed-miri`) is one mutant, the guard edit, judged by the no-boot tier
`fibmalloc-core/tests/uc10_zeroed_miri_sam.rs` through that wrapper. It is excluded from the generated catalogue
because every catalogue battery builds its runner with `Runner::default()`, which resolves to plain `cargo`, so a
round that needs the miri wrapper would report the mutant survived by a tool that never ran. Row 5 is 25 mutants:

```text
killed=1 survived=0 bad=0 skipped=0 restored=yes
profile: test(dev)
baseline: SURVIVED (tests ran, 1 ok)
KILLED-RUNTIME  null guard dropped (line 7530) test process aborted (null/UB dereference or panic)
```

### Sweep totals on the slice form, both profiles

All six runtime rounds were re-swept on `4b6fe80`, after the classifier fix below, so no number here predates the
code it measures. The dev column is the evidence profile: it is the build that keeps `debug_assert!` bodies and
std's debug UB preconditions compiled in, which is what makes a misbehaviour visible:

| round | dev | release |
| --- | --- | --- |
| `zeroed` | 5 / 0 | 4 / 1 |
| `zeroed-facade` | 5 / 0 | 4 / 1 |
| `zeroed-edge` | 2 / 0 | 2 / 0 [a](#edge-release-not-a-release-build) |
| `zeroed-scenario` | 5 / 0 | 4 / 1 |
| `zeroed-width-core` | 2 / 0 | 2 / 0 |
| `zeroed-core-matrix` | 5 / 0 | 4 / 1 |
| **total** | **24 / 0** | **20 / 4** |

<a id="edge-release-not-a-release-build"></a>The `zeroed-edge` release cell is **not a release measurement**. That
round built its runner as a struct literal that *assigned* `extra`, and the profile flag lives in `extra`, so
requesting a profile was silently overwritten and the sweep ran the default build while the report read
`profile: test(dev)`. The cell therefore duplicates the dev verdict rather than recording a second profile. The
class of bug, not just this row, is fixed by `Runner::with_target`, which composes onto `extra` instead of
replacing it, and pinned by `naming_a_target_keeps_the_build_flags_that_precede_it_sam` in `mutate_gate_sam`.
The same shape was in `zeroed-miri`, which is the direct explanation for the `profile: test(dev)` note below.

The four release survivors are two judgments seen through four batteries - the guard three times, the reversed
assertion once - and each has a mechanism rather than an absence of testing:

- `null guard dropped` in `zeroed`, `zeroed-scenario` and `zeroed-core-matrix` - the table above. Release is the
  one profile that cannot check the reference contract, and miri is the tool that can.
- `grant extent assertion reversed` in `zeroed-facade` - the assertion is inside a `debug_assert!`, which is not
  compiled into a release build. The mutant is inert by construction there, so a release sweep cannot kill it and
  no test gap is implied. It is killed in dev.

`Mutant::count_equiv` stays 0 across every round, and `survived=4` in release is *not* converted into four
equivalences. The two profiles are reported side by side rather than merged into a best-of number.

**Miri covers the profile release cannot.** Re-measured 19:51Z with the same edit and `--release`: the tier aborts
with the identical `constructing invalid value of type &mut [u8]: encountered a null reference`, and the release
miri artifact directory confirms it was a release build rather than a cached dev one. That is the expected
mechanism, not a coincidence: `check_language_ub` returns `!cfg!(miri) && ub_checks()`, so under the interpreter the
std precondition is deliberately skipped and the diagnostic comes from Miri's own reference validation, which does
not depend on the cargo profile. Miri was also driven a second way, through the harness with
`FIBMALLOC_MUTATE_PROFILE=release`, and it reported `profile: test(dev)` - the miri round pins its own `extra` and
so ignores the profile variable. Worth knowing before reading a miri row as a release row. That specific cause is
now fixed by `Runner::with_target`, so a future override reaches the miri round too; the direct `cargo +nightly
miri test --release` measurement above stays the evidence, because Miri's reference validation does not depend on
the profile either way.

### The change is free at the machine code level, which one earlier note had assumed against it

`STATE-RUST-PORT-sam.md` listed `an emission change on release` as a cost of taking the slice form. It was never
measured, and it is false. `Arena::push_zeroed` is `#[inline]`, so it has no symbol of its own in the release
`libfibmalloc_core.rlib` to inspect; the observable site is the exported `calloc` in the ABI cdylib. Comparing the
release disassembly of `calloc` across the two spellings, each after a forced rebuild with the source `touch`ed:

| spelling of the zeroing | `calloc` instructions | sha256 of `libfibmalloc_abi.so` |
| --- | --- | --- |
| `write_bytes(c.ptr, 0, c.len)` | 49 | `da6afcf26f680ee7` |
| `from_raw_parts_mut(c.ptr, c.len).fill(0)` | 49 | `f803171aaf3a32b1` |

`diff` of the two disassemblies is empty. The differing library hash is the evidence the comparison was not vacuous
- without it, identical asm could just mean the second build reused the first artifact, which is the stale-artifact
trap already recorded above for release cdylibs. So on this target, in this profile, the checker visibility costs
nothing in emitted code: the debug assertion is inserted only in debug builds, exactly as the `check_language_ub`
definition predicts, and `fill(0)` over a byte slice lowers to the same zeroing loop the intrinsic did.

### A classifier bug this closed, and the false survivor it produced

`null grant reported as a block` was first reported as a release survivor with the detail `tests ran, 4 ok`. It is
not one. The captured transcript shows four target summaries pass, then the `fibmalloc` integration target aborts
mid-run on the null dereference, and cargo then prints `error: test failed` and
`process didn't exit successfully` with exit code 101. `classify_output` counted the `test failed` line into its
failure total, which was already non-zero from the summary lines, so it fell through to the summaries and reported a
survivor from the partial result. The same bug would have made any killed mutant in a multi-target battery
unreadable, because cargo stops at the first failing target and the earlier summaries are the ones on screen.

Fixed by `aborted_target_marker` in `fibmalloc-sam-tools/src/mutate.rs`: a summary-bearing clean run that also
carries one of those cargo statements at the start of a line is `KilledRuntime`, with the detail saying which
targets were summed. The regex is line-anchored on purpose - an unanchored `error: test failed` matched prose inside
a passing battery's own stdout, which fabricated a kill. Three gate tests pin all three shapes: the aborted
transcript is a kill, a genuinely clean ten-target release run is still a survivor, and a passing battery that
quotes cargo wording in its output is still a survivor.

**What `B` is now.** Full breadth at core and facade altitude, both profiles, plus a soundness check that runs in
the harness rather than in a scratch directory. Row 5 moves from ½ to ✓, `%` from 88 to 100. The honest limit,
stated so the credit is not oversold: the kill is obtained by rewriting the code under test, so it is evidence that
the shipped shape is now checkable, not that the old shape was ever caught by anything. The old raw form passed
miri and every runtime battery, and that remains true of it.

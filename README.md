# rs-fibmalloc

A Rust port of the [fibmalloc](https://github.com/rfgplk/fibmalloc) allocation algorithm, written for and
tested on **riscv64** (Milk-V Titan, UltraRISC UR-DP1000). fibmalloc is a buddy allocator whose split rule is
Fibonacci rather than binary: a rank-`r` block splits into ranks `r-1` and `r-2`, so windowed requests round up
to Fibonacci numbers instead of powers of two (requests past the window tier round by bin step instead), at the
cost of unequal-sized buddies that coalesce only when their ranks differ by one or two.

This is a port of the *algorithm*, not a translation of the C++: no upstream header is compiled here, and the
micron dependency that blocks a native riscv64 build of upstream is removed rather than ported.

## Part of a workspace

This repository is the **library**, a git submodule of
[rs-fibmalloc-wrkspc](https://github.com/omac777/rs-fibmalloc-wrkspc). The parent holds
`fibmalloc-sam-tools`, the Rust mutation harness. The split is a dependency rule: the allocator ships `libc`
and nothing else, so anything needing `regex` or `nom` lives outside it. `cargo tree -p fibmalloc-core --depth 1`
printing `libc` alone is the check.

## Capability dashboard

Each row is one thing a user wants from an allocator, scored on four equally weighted columns - **M**
mechanism, **E** entry point, **S** scenario, **B** breadth - reading ✓ cleared, ½ partial, ✗ absent. **%** is
the row's score (✓ = 1, ½ = 0.5, over four, as a percentage), so every number is checkable by hand from its row.

- **M** mechanism: the internals exist and are correct (`Arena`/core-level tests, mutation evidence).
- **E** entry point: a user can call it as advertised (`fn`, `extern "C"` symbol, `GlobalAlloc` method).
- **S** scenario: a level-0 end-to-end test proves the promise at the altitude the promise lives
  (usually `fibmalloc-core/tests/uc_slice_test.rs`; row 13 keeps its level-0 in a dedicated
  `fibmalloc-core/tests/uc14_batch_scenario_sam.rs`, which is recorded in that row's surface cell rather
  than treated as a different kind of proof). Dashboard rows are capability promises, not the spec's UC
  numbers: row 5 is UC-10, row 6 is UC-07/UC-11, row 7 is UC-06, row 8 is UC-13, row 9 is UC-09, row 10 is
  UC-12, row 13 is UC-14. Rows 11-12 had no UC in `../API-SPEC-sam.md`, which is why both S cells read ✗; that is
  no longer the state. UC-15 (`GlobalAlloc`) and UC-16 (the `libc` drop-in) are both registered there now, so the
  reason has gone: row 12's S is ✓ on the strength of `fibmalloc/tests/abi_interpose_sam.rs`, whose child is
  preloaded on the built cdylib and walks 16 sections of behaviour through the real symbols. Note that
  `fibmalloc/tests/libc_surface_sam.rs` is a premise battery, not the ABI oracle: `fibmalloc` does not depend on
  `fibmalloc-abi`, so that binary links no shim code and no edit to the ABI file can move one of its cells. Row
  11's S is flipped here to ✓ on the strength of `UC-15` and
  `fibmalloc/tests/global_allocator_sam.rs`, which installs `Allocator` as the test binary's own
  `#[global_allocator]` and proves the substitution took. Two things that cell must not be read as claiming, both
  of them refusals written into `UC-15` itself: it does not ratify **D1** (option (b) is built, and this is evidence
  about the built thing, not a ruling), and it is not the `extern "C"` drop-in, which is row 12. That is also why
  the row's surface cell no longer says "preload-verified tests": measured with `grep -c LD_PRELOAD`, that file
  has none, and the tree's only preload tests (`abi_interpose_sam.rs`, `libc_surface_sam.rs`) have zero
  `GlobalAlloc` mentions between them, so no preload evidence has ever belonged to this row.
- **B** breadth: a level-1 case matrix plus a level-2 mutation sweep, judged at the level the promise lives
  (core rows take core's, crust rows 11-12 take the facade/ABI ones). A matrix of deterministic state cells can
  stand in for the level-2 sweep only where the sweep measures nothing further: here the breadth of every closed
  row is a live mutation sweep over a hand-authored round table, with the matrix as one of its batteries.

Evidence is behavioral: the instrumented debug build, Miri, and mutation batteries in `fibmalloc-sam-tools`.
Release-mode performance and release-mode profiling are out of scope for this port, so no row claims them.

| # | Capability | M | E | S | B | % | Surfaces today | What closes it |
|---|---|---|---|---|---|---|---|---|
| 1 | allocate `n` usable bytes | ✓ | ✓ | ✓ | ✓ | **100** | `Arena::allocate`, `Allocator::alloc`, `malloc`/`calloc` ABI | - |
| 2 | free it | ✓ | ✓ | ✓ | ✓ | **100** | `Arena::pop`, `Allocator::dealloc`, `free`/`cfree` ABI, `Drop for Arena` | - |
| 3 | grow a block, keep its bytes | ✓ | ✓ | ✓ | ✓ | **100** | `Arena::resize`, `Allocator::realloc`, `realloc` ABI | - |
| 4 | shrink a block in place | ✓ | ✓ | ✓ | ✓ | **100** | `Arena::resize` in-place arm, public `realloc_in`, `realloc` ABI | - |
| 5 | zeroed allocation (`calloc`) | ✓ | ✓ | ✓ | ✓ | **100** | `Arena::push_zeroed` core grant, `alloc_zeroed_in` route, `alloc_zeroed`/`Heap::alloc_zeroed`, `calloc` ABI | - |
| 6 | aligned allocation (5 C entry points) | ✓ | ✓ | ✓ | ✓ | **100** | `alloc_in` route, `Allocator::alloc`/`Heap::alloc` with a layout, `aligned_alloc`/`memalign`/`valloc`/`pvalloc`/`posix_memalign` ABI | - |
| 7 | ask how much the heap holds (`musage`) | ✓ | ✓ | ✓ | ✓ | **100** | `ArenaState` queries, `Allocator::total_usage`/`available_buffer`, `malloc_usable_size` ABI | - |
| 8 | pre-warm a worker before a hot loop | ✓ | ✓ | ✓ | ✓ | **100** | `Arena::boot`, `Heap::boot`, the byte budget `initial_windows`, `Arena::allocate` auto-boot, `reserve_run`'s provisioned-gated `advance_window`; the process `Allocator` maps nothing until first use | - |
| 9 | hand the memory back (teardown) | ✓ | ✓ | ✓ | ✓ | **100** | `Arena::teardown`, `impl Drop for Arena`, `Allocator::release_spare`, `malloc_trim` ABI | - |
| 10 | free from another thread | ½ | ✗ | ✗ | ✗ | **13** | `MpscFreeQueue<64> inbox` field plus its own ported module and battery (`fibmalloc-core/tests/mpsc_test.rs`), but **no producer or consumer in library code**: the only non-test readers are `Arena::teardown`'s U12 guard (`inbox.reserved()`/`consumed()`), which refuses to release an arena holding a foreign block rather than servicing one | remote driver, concurrency contract (D3)|
| 11 | be the process allocator (`GlobalAlloc`) | ✓ | ✓ | ✓ | ½ | **88** | `unsafe impl GlobalAlloc for Allocator`; UC-15 scenario `fibmalloc/tests/global_allocator_sam.rs` (9 cells, `3335484`), whose `the_global_allocator_is_actually_ours` proves the install took (its own `#[global_allocator]`, `:14`), two cells prove libtest's own traffic is served, and one puts two threads on the single process arena lock; not a preload path (that is row 12). B measured by two rounds at submodule `c330c1c`: `galloc-crust` 14 killed / 4 survived of 18 (`../fibmalloc-sam-tools/evidence-sam/galloc-crust-20261226-114447.txt`) and `galloc-inherent` 13 killed / 2 survived of 15 (`galloc-inherent-20261226-114539.txt`), and the `galloc-crust-INHERITED-20261226-114343.txt` control run at that same sha (`055721.txt` measured it first, at an older tree) separating the inherited battery's leak from its readings | six registered gaps, each with the measured reason it cannot be told apart from correct code: value-invisible cost (`galloc-trait-alloc-zeroed-route`, `galloc-fa-alloc-zeroed-route`, `galloc-wa-never-boots`), a leak invisible to process-global counters (`galloc-fa-dealloc-allocs`), and boot-flag windows no test can reach because load and store are inside the same `Guard` (`galloc-wa-acquire-dropped`, `galloc-wa-publishes-before-writing`); B reaches 100 only if those become witnesses or demonstrated equivalences |
| 12 | replace `libc` symbols for C programs | ✓ | ✓ | ✓ | ½ | **88** | `fibmalloc-abi` cdylib/staticlib, 13 strong exported symbols; UC-16 scenario `fibmalloc/tests/abi_interpose_sam.rs` (self-exec child under `LD_PRELOAD`, sections §1-§26) judged alone by the `libc-abi` round: 17 of 19 killed, 1 measured equivalence, 1 registered gap at `../fibmalloc-sam-tools/evidence-sam/libc-abi-20261226-112155.txt` (the first sweep, `libc-abi-NOIDENTITY-20261226-023844.txt`, measured 8/1/10 before probes §17-§26) | a value oracle for `preserved_align`'s upper clamp - the one survivor with no decidable expected value, whose observed distribution is recorded in the report rather than asserted |
| 13 | batch allocate (`balloc`, `fetch`, `retire`) | ✓ | ✓ | ✓ | ✓ | **100** | `Arena::push` is the primitive; `balloc_in`/`fetch_in`/`retire_in` with a ten-test facade battery; level-0 `uc14_batch_scenario_sam.rs`, level-1 `uc14_batch_matrix_sam.rs` | - |
| 14 | hardening (redzones, `launder`) | ✗ | ✗ | ✗ | ✗ | **0** | the switches are ported and pinned off, not absent: `config::{LAUNDER, REDZONE, REDZONE_SIZE, FIB_RZ}` (`LAUNDER = false` at `config.rs:268` and `REDZONE = false` at `:139`, each pinned by a `const _: () = assert!(...)` for the shipped riscv64 profile at `:466` and `:417`, plus the `PERSISTENT_MODE` conflict assert at `:455`), and the stride formula `runs.rs:842` carries a live `FIB_RZ` term that `stride_and_reciprocal_match_the_arena_formula` ties to the header arithmetic. The *behaviour* is unported: `runs.rs:210` records that upstream erases the redzone member entirely for this profile, and the laundering gate `Arena::forget_temporal` is kept as the modelled inverse of the `temporal` bit with `allow(dead_code, reason = "no production caller yet: the grant path that sets temporal (launder, [c9]) ...")` at `arena.rs:4911` | descope or port (D4) |

Rows 1-9, 11, 12 and 13 are closed on committed sweeps. The work now is rows 10 and 14,
which are open on a scope decision (D3 and D4 in `../API-SPEC-sam.md`), plus the half
B cells on rows 11 and 12, which are open on registered gaps rather than on missing
tests. Nothing in this sentence is free to drift: `closed_rows_match_the_table_and_the_evidence_sam`
derives the closed set from the marks above and from the reports actually on disk, and fails if the
named set disagrees.
Rows 1-6 carry committed breadth evidence in `fibmalloc-sam-tools/evidence-sam/`: 137 sweeps over 94 distinct
edits, written by five tiers (`mutate_alloc_sam`, `mutate_free_sam`, `mutate_resize_sam`, `mutate_zeroed_sam`,
`mutate_align_sam`) and read back by `alloc_evidence_closes_row_1_sam`, `free_evidence_closes_row_2_sam`,
`resize_evidence_closes_rows_3_and_4_sam`, `zeroed_evidence_closes_row_5_sam` and
`align_evidence_closes_row_6_sam`. Per row: rows 1-4 are 61 sweeps over 61 edits (alloc 14, free 35, resize 12),
row 5 is 25 sweeps over 12 edits, row 6 is 51 sweeps over 21 edits. Each report records its round, the exact
command, the submodule revision and the git blob of every file that took part in the judgment - the mutated file
**and** the file that defines the tests the round filtered on, derived by `evidence::battery_files` from the
filters themselves rather than listed per tier, so a report stops verifying the moment the assertion that justified
it is edited or deleted. Per round, killed/survived: alloc 13/1, free 31/4, resize 9/3, zeroed 5/0,
zeroed-core-matrix 5/0, zeroed-edge 2/0, zeroed-width-core 2/0, zeroed-facade 5/0, zeroed-scenario 5/0,
zeroed-miri 1/0, align-facade 8/2, align-scenario 6/4, align-matrix 9/1, align-route 8/2, align-abi 10/1, each
`bad=0`, `skipped=0`, `masked=0`, `restored=yes`. The 18 survivor instances cover 13 edits and every one is
accounted for by the tables: nine are labelled equivalences (one alloc `zero arm extent`, four free, three resize,
and align-abi's `power-of-two rule dropped`), and the remaining nine are the four align shift edits that survive a
tier where a sibling battery kills them - `grant does not reserve a tag` (survives facade, scenario, matrix; killed
by route), `null grant answered as a block` (survives facade, scenario; killed by matrix and route), `zero-size
grant asks the arena` and `dangling answer not the alignment` (both survive scenario and route; both are killed by
facade and matrix). Row 6 resolves those by union of the committed reports, not by a hand-written exemption list,
so the excuse disappears with the evidence that justified it. Row 5's 12 distinct edits come out of the round
tables rather than a remembered total: the five core edits are judged by `zeroed`, `zeroed-core-matrix` and
`zeroed-scenario`, the two width edits by `zeroed-edge` and `zeroed-width-core`, the five facade-route edits once,
and `null guard dropped` again under Miri.
Row 8's breadth is five `prewarm-*` rounds (`mutate_rounds_prewarm.rs`) over 20 distinct edits: the same twelve
`Arena::boot`/`reserve_run`/`allocate` edits swept through the arena unit battery, the UC-13 level-0 scenario, and
the UC-13 level-1 pre-warm matrix, plus six byte-budget edits inside the `initial_windows(bytes)` curve against
the config module and two `Heap::boot` route edits against the facade. Union kills 16 of 20; the matrix round
alone kills 9, and `boot ignores the memo flag` is killed **only** by matrix cell `c03` - after a first successful
boot both loops are at their bounds, so a unit or scenario test cannot see them re-entered, which is the point of
running three batteries over one table. The other four edits are measured equivalences, with their source
premises re-read by `prewarm_equiv_premises_stay_true_sam`: the owner gate (no in-process witness can compete for
it, as `Arena` is not `Send`), two edits inside the demand loop (which never runs on the all-zero
`CLASS_DEMAND` the shipped profile const-asserts), and a value-equal zero-budget guard (`bytes != 0` against
`bytes > 0`, both on an unsigned `bytes`). Lifting the byte budget out of the folded constant into
`initial_windows(bytes)` is what makes the provisioning curve attackable at all: the shipped `BYTES_PER_WORKER = 0`
folds `INITIAL_WINDOWS` to `1`, so a test that only reads the arena's window count observes a single point on the
curve and every wrong divisor, missing bias, or dropped base that still yields `1` at zero would pass it.
Row 9's breadth is four `teardown-*` rounds (`mutate_rounds_teardown.rs`) over 20 distinct hand-back edits: the same
eighteen `Arena::teardown`/`release_spare`/`drop_spare`/`Drop` edits swept through the arena unit battery, the
UC-09 level-0 scenario, and the UC-09 level-1 matrix, plus two `Heap::release_spare` route edits swept through the
facade module. Union kills 17 of 20; the matrix round alone kills 15, which is the point of running three batteries
over one table - the unit and scenario rounds read `spare.base` and so pass a mutant that clears the field but
never hands the address back. The other three edits are measured equivalences, with their source premises re-read
by `teardown_equiv_premises_stay_true_sam`. Every report says `bad=0`, `skipped=0`, `masked=0`, `restored=yes`,
and `teardown_union_closes_the_row_sam` fails if any recorded report under `fibmalloc-sam-tools/evidence-sam/` is
missing, short, or contradicts the tables it names. Row 6's
breadth is five `align-*` rounds in `fibmalloc-sam-tools` (`mutate_rounds_align.rs`): the ten facade shift edits
swept against the facade unit tests, the level-0 scenario, the level-1 matrix, and the preloaded C child, plus
the eleven ABI entry-point edits swept through the child. Union of the four batteries kills 10 of 10; the crust
round kills 10 and asserts its one measured equivalence. Every round reports `bad=0`, `skipped=0`,
`restored=yes`. Row 7's breadth is six `usage-*` rounds (`mutate_rounds_usage.rs`) over 38 distinct
heap-introspection edits: the arena unit battery, the UC-06 level-0 scenario, the UC-06 level-1 matrix, the
same-process facade and route batteries, and the preloaded ABI child. Union kills 36; the other two edits are
measured equivalences, with their source premises re-read by `usage_equiv_premises_stay_true_sam`. Every report
says `bad=0`, `skipped=0`, `masked=0`, `restored=yes`, and
`usage_union_closes_the_row_sam` fails if any recorded report under `fibmalloc-sam-tools/evidence-sam/` is
missing, short, or contradicts the tables it names.
Row 13's breadth is four `batch-*` rounds (`mutate_rounds_batch.rs`) over 24 distinct edits and 52 sweeps: the
fourteen `Arena::push` mechanism edits judged three times (the arena unit battery, the UC-14 level-0 scenario,
the UC-14 level-1 matrix) and ten facade entry-point edits judged once against the facade battery. The union
kills 17 of 24; the other seven are measured equivalences with their premises re-read by
`batch_equiv_premises_stay_true_sam`. Per battery: core 12, scenario 7, matrix 8, facade 5, and each report
says `bad=0`, `skipped=0`, `masked=0`, `restored=yes` with no `GAP` and no unexpected kill, while
`batch_union_closes_the_row_sam` fails if a recorded verdict contradicts a table label. Two edits are worth
the detail because a first pass got both wrong. `class table index granularity halved` is killed at the unit
battery and the matrix but survives at the scenario, which is the reach asymmetry the three batteries exist
to measure; the scenario's requests never consult the shifted index. `spill on the too-big request dropped`
was a genuine blind spot, not an equivalence: deleting push's own `spill_hot()` left the other 425 tests in the
arena battery passing and failed only the witness added for it, because a too-big request that falls through to
`allocate` has its hot slot flushed by the redundant spill inside `take_slot`/`whole` instead.
`push_spills_a_too_big_hot_block_before_serving_a_cached_slot` closes it by serving the request from the
cached-slot route, the only branch that returns without touching `take_slot`, and that masking is measured rather
than asserted - `batch_core_masking_control_sam` sweeps the one edit with no libtest filters and writes the report
at `evidence-sam/batch-core-FULLBATTERY-*.txt`, which no filtered sweep produces, and
`batch_too_big_spill_masking_is_measured_at_full_battery_sam` reads back the fields that run recorded: an unfiltered
`--lib` command, `filters: 0`, `restored=yes`, one verdict row, `KILLED-RUNTIME`, and exactly one failing test named
as the witness. Measured 2026-12-26 at submodule f4ae99f: 426 arena unit tests pass on the unmutated tree, and under
the edit exactly one fails, which is the witness. The whole-tier bound is a
shipped-profile equivalence rather than a gap: `FIB_DIAGNOSTIC == 0`
makes `allocate`'s direct arm and push's tier arm coincide at `FIB_DIRECT_LIMIT` over the same parked list, so
the edit changes which function answers, never the answer. Evidence files are timestamped per sweep
(`evidence-sam/batch-<round>-YYYYMMDD-HHMMSS.txt`) and superseded records are kept alongside them under an
upper-case label no gate auto-selects - `-PRE-` for a pre-correction sweep, `-NOIDENTITY-` for a report written
before rounds recorded a tree and hashed their batteries - so a rerun never destroys the iteration it is checking.
The full-battery record transcribed by hand on 2026-12-26 is kept the same way as
`batch-core-HANDWRITTEN-FULLBATTERY-20261226-005743.txt`: its numbers agree with what the control measures (426
unit tests pass unmutated, one fails under the edit, i.e. 425), but it names no tree and hashes nothing, so it
certifies nothing and is no longer what the claim rests on.

## Quick start

```sh
cd rs-fibmalloc
cargo build                      # dev; wild + RVA22 + instrument-coverage come from .cargo/config.toml
cargo test                       # debug suite; RUST_TEST_THREADS=1 comes from [env]
cargo test --test uc_slice_test  # the user-scenario slices
cargo clippy --all-targets       # dev; unsafe_code is warn at the crate root
cargo clippy --all-targets -- -D warnings   # same, as a hard failure
```

From the workspace parent, `cargo test -p fibmalloc-sam-tools` runs the mutation harness tests (a live sweep
is opt-in with `FIBMALLOC_MUTATE_FULL=1`). See [`docs-sam/fibmalloc-build-sam.md`](docs-sam/fibmalloc-build-sam.md)
for the toolchain pins and the two-workspace rule.

## Unsafe boundary, in one view

`unsafe_code` is `warn` at the crate root, so new `unsafe` in a changed module shows up in clippy. `unsafe` is
permitted only through module-level `#![allow(unsafe_code, reason = ...)]`: phases 1-2 (`config`, `topology`,
`tree`, `sync`) compile to zero `unsafe`, and the rest is bounded by module - `region.rs` 3 fns / 12 blocks
(syscalls), `va.rs` 2 / 9, `runs.rs` 0 / 3, `gate.rs` 0 / 2 (`membarrier`), `mpsc.rs` 6 / 11, `arena.rs` 10 / 151
(`NonNull` list surgery). `Owner<'g>` borrows the upstream `__fib_gate` primitive, so owner-exclusive methods take `&mut self`, keeping interior
mutability at zero and forcing foreign access through explicit raw-pointer discipline - upstream's semantics,
where the borrower gets `Exclusive`, not `Owner`.

## Layout

```
fibmalloc-core/            the allocator; no C symbols, no_std for shipped code
  src/config.rs            profile constants, each traced to its upstream line
  src/topology.rs          compile-time Fibonacci shape/layout/rank/yield tables
  src/tree.rs              runtime buddy tree: free lists, split, coalesce
  src/va.rs                VA reservation
  src/region.rs            address translation, radix index
  src/sync.rs              SpinLock, Guard
  src/runs.rs              runs, windows, directs, magazines, Deferred
  src/gate.rs              the owner/borrower gate
  src/mpsc.rs              the cross-thread free ring
  src/arena.rs             arena state, windows, reclaim, the allocator entry points
  src/arena_test.rs        the arena's unit tests (separate module because of size)
  tests/uc_slice_test.rs   the user-scenario slices
  tests/uc10_zeroed_*.rs   row 5 core scenario and breadth matrix
fibmalloc/                 the facade: Allocator (GlobalAlloc), Heap, free functions
fibmalloc-abi/             the C ABI: 13 exported symbols, cdylib + staticlib
docs-sam/                  the four manuals below
```

## Docs

| File | Subject |
|---|---|
| [`docs-sam/fibmalloc-usage-sam.md`](docs-sam/fibmalloc-usage-sam.md) | what a caller can do today, in code |
| [`docs-sam/fibmalloc-build-sam.md`](docs-sam/fibmalloc-build-sam.md) | toolchain, workspaces, flags, features |
| [`docs-sam/fibmalloc-arena-config-sam.md`](docs-sam/fibmalloc-arena-config-sam.md) | arena decomposition, the riscv64 profile |
| [`docs-sam/riscv-isa-capability-sam.md`](docs-sam/riscv-isa-capability-sam.md) | which extensions this board runs, what each Rust ordering emits |
| [`../API-SPEC-sam.md`](../API-SPEC-sam.md) | the API promises, and what the tests actually pin |

## License

MIT, dual-copyright with upstream fibmalloc. See `LICENSE.md`. No C++ source from upstream is compiled here and
no upstream file is reproduced verbatim; the Rust is a reimplementation from the analysis in `docs-sam/`. The
upstream copyright is retained because the design, the derived topology tables, and the published struct offsets
are based on it. David Marceau is the copyright holder and godfather of this work; Sam, the agent born from
Jcode and Qwen, is credited as an author of the contributions rather than as a holder, since an agent cannot own
copyright.

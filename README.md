# rs-fibmalloc

A Rust port of the [fibmalloc](https://github.com/rfgplk/fibmalloc) allocation algorithm, written for and
tested on **riscv64** (Milk-V Titan, UltraRISC UR-DP1000). fibmalloc is a buddy allocator whose split rule is
Fibonacci rather than binary: a rank-`r` block splits into ranks `r-1` and `r-2`, so windowed requests round up to
Fibonacci numbers instead of powers of two (requests past the window tier round by bin step instead, measured), at the cost of unequal-sized buddies that coalesce only when their
ranks differ by one or two. That one change drives everything in this tree.

This is a port of the *algorithm*, not a translation of the C++: no upstream header is compiled here, and the
micron dependency that blocks a native riscv64 build of upstream is removed rather than ported.

## Part of a workspace

This repository is the **library**, and it is a git submodule of
[rs-fibmalloc-wrkspc](https://github.com/omac777/rs-fibmalloc-wrkspc), the parent workspace that also holds
`fibmalloc-sam-tools` - the Rust gate engines (`fib-citation-sam`, `fib-quote-sam`, `fib-bare-sam`,
`fib-topology-sam`) and the seven `*_gate_sam` suites. The split is a dependency rule, not tidiness: the
allocator ships `libc` and nothing else, so anything needing `regex`, `nom` or `walkdir` must live outside it.
Read the workspace's `README.md` for the landing page, the reproduction recipe, and the coordination board;
read this file for what the library does and how far along it is.

## Progress: capability dashboard

Each row is one thing a user wants from an allocator, scored on four equally weighted gates, and the column letters in table order are **M** mechanism, **E** entry point, **S** scenario, **B** breadth - defined one by one below, each reading ✓ cleared, ½ partial, or ✗ absent.
**%** is the row's score: gates cleared over four, counting ✓ as 1 and ½ as 0.5, as a percentage rounded to the nearest integer - 4 of 4 reads **100**, 2.5 of 4 reads **63** - so every number is checkable by hand from its own row rather than from a feeling.

- **M** mechanism: the internals exist and are correct.
- **E** entry point: a user can call it as advertised (`fn`, `extern "C"` symbol, `GlobalAlloc` method).
- **S** scenario: a level-0 end-to-end test proves the promise (`fibmalloc-core/tests/uc_slice_test.rs`).
  The dashboard rows are capability promises, not the spec's UC numbers, and the mapping is not 1:1: row 5 is
  UC-10 (`calloc`), row 6 is UC-07/UC-11, row 7 is UC-06, row 8 is UC-13, row 9 is UC-09, row 10 is UC-12.
  Rows 11, 12 and 13 (`GlobalAlloc`, C symbols, the batch family) have **no UC in `API-SPEC-sam.md` at all**, so
  their S cannot be ✗ by failing a test that was never written: it is ✗ because no scenario exists to satisfy.
  Facade and ABI tests prove an entry works, which is E; they do not become level-0 scenarios.
- **B** breadth: level-1 case matrix plus level-2 mutation sweep. ✓ cleared, ½ partial, ✗ absent. Breadth is
  judged at the level the promise lives: core rows take core's matrices and sweeps, crust rows (11, 12) take the
  facade/ABI ones. What exists at the crust is measured, not assumed - `docs-sam/fibmalloc-test-harness-sam.md`
  records four ABI kills (calloc multiply, `posix_memalign` word arm, `alloc_zeroed`→`alloc`, `pvalloc`) and two
  documented equivalences (`aligned_alloc`/`memalign` power-of-two arm, the `realloc(p, 0)` short-circuit). That
  is partial coverage of 13 entry points, so ½: no systematic crust sweep exists yet.

| # | Capability | M | E | S | B | % | Surfaces today | What closes it |
|---|---|---|---|---|---|---|---|---|
| 1 | allocate `n` usable bytes | ✓ | ✓ | ✓ | ✓ | **100** | `Arena::allocate`, `Allocator::alloc`, `malloc`/`calloc` ABI | - |
| 2 | free it | ✓ | ✓ | ✓ | ✓ | **100** | `Arena::pop`, `Allocator::dealloc`, `free`/`cfree` ABI, `Drop for Arena` | - |
| 3 | grow a block, keep its bytes | ✓ | ✓ | ✓ | ✓ | **100** | `Arena::resize`, `Allocator::realloc`, `realloc` ABI | - |
| 4 | shrink a block in place | ✓ | ✓ | ✓ | ✓ | **100** | `Arena::resize` in-place arm, public `realloc_in` (same-address arm), `realloc` ABI | - |
| 5 | zeroed allocation (`calloc`) | ✓ | ✓ | ✓ | ✓ | **100** | `Arena::push_zeroed` core grant, `alloc_zeroed_in` route, `alloc_zeroed`/`Heap::alloc_zeroed`, `calloc` ABI; UC-10 scenario at core and crust, 6-case crust matrix, 7-case core matrix, 6 runtime sweeps plus a miri round | asm tier for the zeroing path; a second miri invocation flag if the round should read the release profile too |
| 6 | aligned allocation (5 C entry points) | ✓ | ✓ | ½ | ½ | **75** | `Allocator::alloc` with a layout (grant arithmetic at `grant_bytes`/`tag`), five ABI entry points with validation | scenario-level UC, crust mutation sweep |
| 7 | ask how much the heap holds (`musage`) | ✓ | ✓ | ½ | ½ | **75** | `ArenaState` queries, `Allocator::total_usage`/`available_buffer`, `malloc_usable_size` ABI | full `heap_usage` parity, `mallinfo`-form entry, read proof |
| 8 | pre-warm a worker before a hot loop | ½ | ✓ | ½ | ✗ | **50** | `Arena::boot`, `Heap::boot`; the process `Allocator` deliberately maps nothing until first use | byte budget, per-class demand |
| 9 | hand the memory back (teardown) | ✓ | ✓ | ✓ | ✗ | **75** | `Arena::teardown` (re-exported through the facade), `impl Drop for Arena`, `Allocator::release_spare`, `malloc_trim` ABI (partial: releases spare, not unmapped) | matrix plus sweep at the entry |
| 10 | free from another thread | ½ | ✗ | ✗ | ✗ | **13** | inbox field, **0 call sites** | remote driver, concurrency contract |
| 11 | be the process allocator (`GlobalAlloc`) | ✓ | ✓ | ✗ | ½ | **63** | `unsafe impl GlobalAlloc for Allocator`, installed-for-real and preload-verified tests | scenario definition, crust sweep across the four methods |
| 12 | replace `libc` symbols for C programs | ✓ | ✓ | ✗ | ½ | **63** | `fibmalloc-abi` cdylib/staticlib, 13 exported symbols (manifest cross-checked by test), LD_PRELOAD interposition verified | scenario definition, crust sweep across the remaining entries |
| 13 | batch allocate (`balloc`, `fetch`, `retire`) | ½ | ✓ | ✗ | ✗ | **38** | `Arena::push` is the primitive; `balloc_in`/`fetch_in`/`retire_in` with a ten-test witness binary | M at core, profile coverage |
| 14 | hardening (redzones, `launder`) | ✗ | ✗ | ✗ | ✗ | **0** | nothing | descope or port (D4) |

| Layer | Progress | How to reproduce |
|---|---|---|
| Mechanism (arena internals) | **78 %** | `./scripts/arena-ledger-sam.sh` (58 of 74 `arena.hpp` names) |
| Capability (what a user can do) | **63 %** | mean of the 14 rows above: 877 over 14 = 62.6, or 62.5 counting a half gate as half (35.0 of 56) |
| Product (a drop-in allocator) | **50 %** | the surface exists and is verified as an artifact: `grep -rln 'no_mangle' fibmalloc*/src/` finds `fibmalloc-abi`, `grep -rln 'impl GlobalAlloc' fibmalloc*/src/` finds `fibmalloc`, and both are proven by execution (installed-for-real test, LD_PRELOAD interposition test). What holds it at half is consumption, measured: the only dependency edge on these crates in the whole tree is internal (`fibmalloc-abi` -> `fibmalloc`), no binary in either repo links them, and the parent spec's D1-D3 remain open owner decisions rather than sign-offs. |

Those three disagree by shape, not by error: the substrate is nearly done, the entry-point layer now exists and
is verified as an artifact, and the gap has moved - from "nothing is shippable until the entry-point layer
exists" to "the layer exists and nothing consumes it". No product in either repo installs the facade or preloads
the ABI library, and the four decisions that framed the layer (C ABI scope, per-thread arena resolution,
`Send`/`Sync` contract, descoped capabilities) are still held by the project owner, not by this repo's agents -
see `../API-SPEC-sam.md` §3.2.

## Where each subject lives

The front page is purpose and progress. Everything else is a focused document, and this is the map:

| You want | Read |
|---|---|
| **Usage**: what a caller can do today, code shape, what is unusable | [`docs-sam/fibmalloc-usage-sam.md`](docs-sam/fibmalloc-usage-sam.md) |
| **Build**: toolchain pins, the two-workspace rule, target dirs, features, flags, cargo-only coverage | [`docs-sam/fibmalloc-build-sam.md`](docs-sam/fibmalloc-build-sam.md), [`docs-sam/fibmalloc-coverage-faq-sam.md`](docs-sam/fibmalloc-coverage-faq-sam.md) |
| **Test harness and gates**: the four test targets, `run-gates-sam.sh`, feature profiles, the slice suite, the lock board, the open defect | [`docs-sam/fibmalloc-test-harness-sam.md`](docs-sam/fibmalloc-test-harness-sam.md) |
| **Implementation status detail**: phase/unit accounting, what landed and what did not, measured counts | [`docs-sam/fibmalloc-implementation-status-sam.md`](docs-sam/fibmalloc-implementation-status-sam.md) |
| **Citation runs, gate cost, provenance**: which binaries check which coordinates, what the Rust rewrite bought, upstream revision anchors | [`docs-sam/citation-runs-sam.md`](docs-sam/citation-runs-sam.md) |
| **Requirements and API promises** (the spec awaiting human sign-off) | [`../API-SPEC-sam.md`](../API-SPEC-sam.md), [`../API-REQUIREMENTS-sam.md`](../API-REQUIREMENTS-sam.md) |
| **Work-cycle snapshots** (tree state and commit hash pairs, as measured at each pause) | [`../cycles-sam/`](../cycles-sam/) in the parent workspace |
| **Port design and analysis** | `docs-sam/fibmalloc-rust-port-design-sam.md` and its siblings (§Docs below) |

## Quick start

```sh
cd rs-fibmalloc                      # this repo, inside the workspace
cargo build --release                # wild + RVA22 + instrument-coverage come from .cargo/config.toml
cargo test                           # debug suite; RUST_TEST_THREADS=1 comes from [env] too
cargo test --offline --release --test uc_slice_test   # the user-scenario slice
./scripts/run-gates-sam.sh           # full gate pipeline, all profiles (plain cargo, no wrapper)
```

`fibmalloc-core` depends on `libc` and nothing else; `cargo tree -p fibmalloc-core --depth 1` must print `libc` alone.

## Unsafe boundary, in one view

`unsafe_code` is `warn` at the crate root and the gate runs clippy with `-D warnings`, so new `unsafe` is a
build failure. `unsafe` is permitted only through module-level `#![allow(unsafe_code, reason = ...)]`:
phases 1-2 (`config`, `topology`, `tree`, `sync`) compile to zero `unsafe`, and the rest is bounded by module -
`region.rs` 3 fns / 12 blocks (syscalls), `va.rs` 2 / 9, `runs.rs` 0 / 3, `gate.rs` 0 / 2 (`membarrier`),
`mpsc.rs` 6 / 11, `arena.rs` 10 / 151 (`NonNull` list surgery). `Owner<'g>` borrows the gate, so
owner-gated methods take `&mut self`, keeping interior mutability at zero and forcing foreign access through
explicit raw-pointer discipline - upstream's semantics, where the borrower gets `Exclusive`, not `Owner`.
Per-file `SAFETY:` documentation coverage is measured, not assumed, in
`docs-sam/fibmalloc-implementation-status-sam.md`.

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
  tests/uc_slice_test.rs   the user-scenario slice, UC-01..UC-09
  tests/{gate,mpsc}_test.rs
fibmalloc/                 the facade: Allocator (GlobalAlloc), Heap, free functions
  src/lib.rs               entry points, the header tag, the process arena
  tests/{global_allocator,trait_coverage,facade_surface,
         facade_missing_entries,abi_interpose}_sam.rs
fibmalloc-abi/             the C ABI: 13 exported symbols, cdylib + staticlib
  src/lib.rs               extern "C" shims over the facade, errno and validation
scripts/                   run-gates-sam.sh, arena-ledger-sam.sh, locks-sam.sh
docs-sam/                  the analysis and the focused manuals listed above
```

## Docs

`docs-sam/` is where the port's evidence lives, and it is larger than this README on purpose:

| File | Subject |
|---|---|
| `fibmalloc-rust-port-design-sam.md` | decisions and the phase plan |
| `fibmalloc-buddy-tree-and-runs-sam.md` | upstream source transcription and struct offsets |
| `fibmalloc-micron-dependency-sam.md` | what replaces the micron dependency |
| `fibmalloc-test-invariants-sam.md` | the invariant suite to be ported |
| `fibmalloc-arena-plan-sam.md` / `-arena-lane-sam.md` / `-arena-config-sam.md` | arena decomposition, per-unit findings, the riscv64 profile |
| `fibmalloc-phase4-ordering-sam.md` | the weak-memory ordering audit |
| `fibmalloc-gate-lane-sam.md` / `-gate-strength-sam.md` / `-gate-barrier-cost-sam.md` | the gate module, what each gate can see, measured fence cost |
| `fibmalloc-mpsc-lane-sam.md` | the mpsc ring findings |
| `fibmalloc-tools-workspace-sam.md` / `fibmalloc-harness-port-sam.md` | the tooling split, retiring the shell harness |
| `fibmalloc-unit-map-sam.md` | upstream name to Rust unit map, with the ledger experiments |
| `fibmalloc-requirements-traceability-sam.md` | the internal-level RTM draft (27 rows) |
| `riscv-fence-encodings-sam.md` / `riscv-isa-capability-sam.md` | what each Rust ordering emits here, which extensions this board runs |
| `u10-review-sam.md` / `u10-review-goat-sam.md` | the resize reviews, including the corrected claims |
| `api-crust-*.md` | the API crystallisation reviews (Rust expert, RTM expert) |
| `citation-runs-sam.md`, `fibmalloc-progress-evidence-sam.md`, `fibmalloc-{usage,build,test-harness,implementation-status}-sam.md` | the focused manuals this README points at |

## License

MIT, dual-copyright with upstream fibmalloc. See `LICENSE.md`. No C++ source from upstream is compiled here and
no upstream file is reproduced verbatim; the Rust is a reimplementation from the analysis in `docs-sam/`. The
upstream copyright is retained because the design, the derived topology tables, and the published struct offsets
are based on it. David Marceau is the copyright holder and godfather of this work; Sam, the agent born from
Jcode and Qwen, is credited as an author of the contributions rather than as a holder, since an agent cannot own
copyright.

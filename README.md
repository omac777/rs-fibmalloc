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

Each row is one thing a user wants from an allocator, scored on four gates. `%` is gates cleared over four, so
every number is checkable from its own row rather than from a feeling.

- **M** mechanism: the internals exist and are correct.
- **E** entry point: a user can call it as advertised (`fn`, `extern "C"` symbol, `GlobalAlloc` method).
- **S** scenario: a level-0 end-to-end test proves the promise (`fibmalloc-core/tests/uc_slice_test.rs`).
- **B** breadth: level-1 case matrix plus level-2 mutation sweep. ✓ cleared, ½ partial, ✗ absent.

| # | Capability | M | E | S | B | % | Surfaces today | What closes it |
|---|---|---|---|---|---|---|---|---|
| 1 | allocate `n` usable bytes | ✓ | ✗ | ✓ | ½ | **63** | `Arena::allocate` | the entry point (spec D1, D2) |
| 2 | free it | ✓ | ✗ | ✓ | ½ | **63** | `Arena::pop`, `Arena::ts_pop` | entry point, `Drop` discipline |
| 3 | grow a block, keep its bytes | ✓ | ✗ | ½ | ✗ | **38** | `Arena::resize` (committed `4cdd788`); RTM: `uc02` passes `keep=64` on a 64-byte block, so only the degenerate `keep==old` arm is proven | re-acquire ruling, breadth matrix (neighbour isolation first), entry point |
| 4 | shrink a block in place | ✓ | ✗ | ✓ | ✗ | **50** | `Arena::resize`, in-place arm | breadth matrix, entry point |
| 5 | zeroed allocation (`calloc`) | ½ | ✗ | ✗ | ✗ | **13** | metadata zeroing only | a zeroed-grant path plus entry point |
| 6 | aligned allocation (5 C entry points) | ✓ | ✗ | ½ | ✗ | **38** | alignment is emergent from class grants, proven by UC-07 | the aligned family plus its release pair |
| 7 | ask how much the heap holds (`musage`) | ✓ | ½ | ½ | ½ | **63** | `ArenaState::total_usage`, `size_of_alloc`, `present` | per-class parity, free-function entry, cross-thread read proof |
| 8 | pre-warm a worker before a hot loop | ½ | ✗ | ½ | ✗ | **25** | `Arena::boot` maps the initial window | byte budget and per-class demand provisioning |
| 9 | hand the memory back (teardown) | ✗ | ✗ | ✗ | ✗ | **0** | nothing - no `Drop for Arena` | the reclaim and freeze work |
| 10 | free from another thread | ½ | ✗ | ✗ | ✗ | **13** | inbox field exists, **0 call sites** | the remote driver plus a written concurrency contract |
| 11 | be the process allocator (`GlobalAlloc`) | ✗ | ✗ | ✗ | ✗ | **0** | nothing | spec decisions D1-D3 |
| 12 | replace `libc` symbols for C programs | ✗ | ✗ | ✗ | ✗ | **0** | nothing - 0 `no_mangle`, 0 `extern "C"` | an `fibmalloc-abi` surface (D1) |
| 13 | batch allocate (`balloc`, `fetch`, `retire`) | ½ | ✗ | ✗ | ✗ | **13** | `Arena::push` is the single-list primitive | the batch family and its profile coverage |
| 14 | hardening (redzones, `launder`) | ✗ | ✗ | ✗ | ✗ | **0** | nothing | a decision, not work: descope or port (D4) |

| Layer | Progress | How to reproduce |
|---|---|---|
| Mechanism (arena internals) | **78 %** | `./scripts/arena-ledger-sam.sh` (58 of 74 `arena.hpp` names) |
| Capability (what a user can do) | **27 %** | mean of the 14 rows above, re-scored after the RTM review at 01:34 |
| Product (a drop-in allocator) | **0 %** | `grep -rn 'no_mangle\|GlobalAlloc' fibmalloc-core/src/` finds only a comment |

Those three disagree by shape, not by error: the substrate is nearly done, the promises are half-built, and
nothing is shippable until the entry-point layer exists. The four decisions that gate that layer (C ABI scope,
per-thread arena resolution, `Send`/`Sync` contract, descoped capabilities) are held by the project owner, not
by this repo's agents - see `../API-SPEC-sam.md` §3.2.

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
./scripts/run-gates-sam.sh           # full gate pipeline; still mitts-backed, conversion pending (see below)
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
| `citation-runs-sam.md`, `fibmalloc-{usage,build,test-harness,implementation-status}-sam.md` | the focused manuals this README points at |

## Citations and the register

Upstream traceability is kept *out* of the shipped code. The core, facade, and ABI sources carry **no** citation
coordinates and no inert citation tokens, so a reader of `arena.rs` sees allocator code and a build of it sees
nothing about upstream at all. Two places hold the traceability instead:

- `citation-register-sam/register-sam.md`, in the parent workspace, is the register: one entry per citing site, with
  its key, its source file and line, its target coordinates **one per line**, and the tokens the prose quoted. It is
  generated between two markers by `fib-register-sam`; edit coordinates, not structure.
- `fibmalloc-core/src/citation_register_sam.rs` is the macro surface built from that register alone. It is tracked,
  generated, inert (each entry is a tuple, never a reference the compiler resolves), free of backtick characters, and
  attached under `cfg(test)` only. A debug or release build of the library therefore carries no citation state.

Inside `docs-sam/` the old inline style is still used, because prose is where a coordinate is read. In source, a bare
`file.hpp` mention is a ref, not a coordinate, and the register is what binds it to upstream lines.

The register is rebuilt and audited with `fib-register-sam`, from the workspace root:

```sh
cargo build -p fibmalloc-sam-tools --bins
./target/debug/fib-register-sam reset --force   # empty the register (drops macros and attach too)
./target/debug/fib-register-sam migrate         # lift coordinates out of the sources into the register
./target/debug/fib-register-sam build           # regenerate the macro surface from the register alone
./target/debug/fib-register-sam attach          # ensure the cfg(test) module line is present
./target/debug/fib-register-sam check           # audit: fatal coordinate errors, and the soft counts
```

`check` separates what it proved from what it could not. A coordinate is `verified` only when the target file was
read and the line falls inside it; `unverified` means the target is absent from the three roots the tool searches
(library, workspace, and the read-only vendored upstream tree), which is common for kernel-side headers that are not
vendored; `unresolved` means a bare coordinate with no preceding file to attribute it to, and `anchor_miss` means the
named file is too short but another file the same entry cites holds the number. Those three are printed as advisories
so a count cannot drift unnoticed, and never fail the run. What does fail it: an out-of-range coordinate (a file that
is present but shorter than the line claimed, which is the failure the register exists to prevent), a source left with
an unmigrated coordinate, a macro surface out of sync with the register or missing its attach line, a backtick or a
coordinate-shaped string in the generated file, a duplicate key, a missing API file, or a changed line count. Bare
coordinates are attributed to the nearest preceding file name that can actually hold the number, so a continuation
after a short header lands on the larger one the prose meant instead of inheriting whichever name was written last.

## License

MIT, dual-copyright with upstream fibmalloc. See `LICENSE.md`. No C++ source from upstream is compiled here and
no upstream file is reproduced verbatim; the Rust is a reimplementation from the analysis in `docs-sam/`. The
upstream copyright is retained because the design, the derived topology tables, and the published struct offsets
are based on it. David Marceau is the copyright holder and godfather of this work; Sam, the agent born from
Jcode and Qwen, is credited as an author of the contributions rather than as a holder, since an agent cannot own
copyright.

# rs-fibmalloc: Rust port design decisions

Date 2026-12-15. Target: native `riscv64gc-unknown-linux-gnu` on the Milk-V Titan (UltraRISC
UR-DP1000). Inputs: `fibmalloc-buddy-tree-and-runs-sam.md` (layout, constants, hazards),
`fibmalloc-test-invariants-sam.md` (test intent), `fib-lists-metadata-sam.md` (dead-code verdict).

This document fixes decisions that block implementation. It is not a tutorial and does not restate the
analysis docs; it cites them.

## 1. Why port at all, in one paragraph

Upstream fibmalloc cannot be built on this board. `micron/src/bits/__arch.hpp` dispatches on
`__wasm64__`, `__wasm32__`, `__x86_64__`, `__aarch64__`, `__arm__`, `__i386__` and nothing else, falling
through to `#error "Unsupported architecture. Is your compiler working properly?"`, so `__wordsize` is
never set and every downstream typedef fails. Measured natively with clang 22.1.8: 20 errors from a
file containing only `#include "malloc.hpp"`. Shimming means adding a riscv64 branch across roughly 940
arch-conditional sites in a dependency we do not own, which is more work than the ~3,600 live lines of
allocator logic. A Rust port deletes the micron dependency instead of porting it.

An earlier draft of the project skill framed the blocker as "fibmalloc needs a riscv64 config profile".
That was wrong and is corrected in `cpp-rust-tooling/SKILL.md`: `config.hpp:34` falls through to
`config_amd64.hpp`, which is the *generic default* profile that arm64 also selects, containing no
x86-specific constants (`MICRON_ABC_ARENA_PAGE_BUF 512`, `MICRON_ABC_GUARD_PAGES true`). The blocker is
entirely in micron's arch headers.

## 2. Measured live surface

Counted from `src/*.hpp`, 11,187 lines total in 33 headers. Dead-by-default on this path, all of it
inside `#if defined(FIBMALLOC_LEGACY_SHEETS)` or `ABCMALLOC_DOCTOR_HELP`, neither of which fibmalloc
defines and the shipped include graph never reaches: `doctor.hpp`, `free_list.hpp`, `cache_list.hpp`,
`book.hpp`, and the dead half of `metadata.hpp`.

| File | Lines | Live? |
|---|---|---|
| `arena.hpp` | 1,565 | yes, the core |
| `malloc.hpp` | 726 | yes, public API |
| `config_amd64.hpp` | 266 | yes, as the generic default |
| `fib_tree.hpp` | 294 | yes |
| `va_reserve.hpp` | 210 | yes |
| `tapi.hpp` | 312 | partial |
| `fib_runs.hpp` | 322 | yes |
| `mpsc_free.hpp` | 162 | yes |
| `fib_region.hpp` | 158 | yes |
| `sheet_header.hpp` | 153 | partial |
| `malloc-c.hpp` | 128 | yes, C ABI |
| `inspect.hpp` | 125 | deferred, see decision 5 |
| `stats.hpp` | 127 | optional feature |
| `config_fib.hpp` | 127 | yes |
| `metadata.hpp` | 67 | half |
| `oom.hpp` | 50 | yes |
| `config.hpp` | 49 | yes |

Estimate for the Rust port: **2,600 to 3,200 lines** of core implementation, plus **900 to 1,400** of
tests. This is lower than the earlier 5,000 to 6,200 estimate because that counted the legacy-sheets
and doctor files, which are dead. The reduction is the dead-code verdict, not optimism.

## 3. Decision: crate shape, and both allocation surfaces

One core crate, two surfaces, and the C ABI is *not* in the core crate.

```
rs-fibmalloc/
  fibmalloc-core/    # the allocator. no C symbol definitions at all
  fibmalloc/         # thin facade: GlobalAlloc impl, re-exports core
  fibmalloc-abi/     # cdylib/staticlib, #[no_mangle] extern "C" symbols
```

Reason for splitting the ABI out: see decision 4. Reason `fibmalloc` re-exports: consumers should write
`#[global_allocator] static A: fibmalloc::Allocator = fibmalloc::Allocator::new();` and never need to
know the core crate exists.

`fibmalloc-core` must be `no_std`-compatible in practice even if we do not declare `no_std`, because an
allocator cannot depend on the allocation machinery it replaces. No `Vec`, no `Box`, no `String` in the
hot path or in anything reachable from `alloc`. Allowed in tests and in the non-hot startup path.

## 4. Decision: weak versus strong C symbols

Upstream `malloc-c.hpp:33` defines

```
#define __MICRON_C_ALLOC_INTERPOSE __attribute__((weak, used, retain))
```

so all its C entry points are *weak*: glibc's libc wins at static link time and fibmalloc only fills
gaps. Rust has no attribute that emits a weak definition, so we cannot transcribe this. Verified
applies to `malloc`, `calloc`, `realloc`, `free`, `aligned_alloc`, `posix_memalign`, `memalign`,
`valloc`, `pvalloc`.

**Decision: emit strong symbols, in a separate artifact, and be explicit about the two supported
deployments.**

- `fibmalloc-abi` builds a `cdylib`. LD_PRELOAD of that `.so` gives interposition, because the preloaded
  object is searched before libc. Strong symbols are exactly what this needs; weak ones would be wrong.
- Static linking against `fibmalloc-abi` replaces libc's malloc outright. Documented as a deliberate
  choice, not an accident.
- We do **not** attempt to make `fibmalloc-abi` safe to link into an arbitrary binary that also expects
  glibc malloc semantics for foreign pointers. The allocator rejects foreign pointers (decision 6) rather
  than deferring to libc, so mixed ownership is unsupported in both directions.

This decision is the reason the ABI lives in its own crate: if the core crate carried strong `malloc`
definitions, merely depending on it as a `GlobalAlloc` would hijack the process's C allocator as a
side effect. That would be a genuinely surprising API.

## 5. Decision: defer the ELF inspector, and never hardcode its offsets

`inspect.hpp` publishes a `FIBI` descriptor whose fields `arena.hpp` and external tooling read:
`region_size`, `window_size`, `direct_size`, `run_size`, `shape_node_size`, `off_tree`,
`off_tree_heads`, `off_tree_mask`, `off_node_states`, `off_runs`, `off_first_unit`, the direct and run
field offsets, and `live_slot_bytes`.

Two reasons to defer it to the final phase and one hard constraint on how it must eventually be built.

- The offset tables in the analysis docs were derived from a System-V alignment model in Python, not a
  compiled binary, because upstream cannot be built here. That model already caught two transcription
  traps (`u16 roots[15]{}, mask{}, heads[16]{}` shares one type specifier, so `mask` is a `u16` at
  offset 30 and `sizeof(__fib_layout)` is 70 not 76; and `__fib_direct` is 128 bytes by default, not
  1,152). Hardcoding numbers obtained that way into a descriptor that other code trusts would
  propagate any residual error silently.
- The Rust repr is ours to choose. Hazard list item 1 says a port that changes any repr must republish
  the whole table; the way to avoid that class of bug is to not have a hand-maintained table.

**Constraint: the descriptor's offsets and sizes must be generated from the Rust types**, via
`offset_of!` and `size_of!` in `const` position, and a test must assert the struct is the size it
claims. No literal offsets anywhere in the port.

## 6. Decision: OOM policy, and the foreign-pointer contract

No exceptions exist in Rust, so the C++ throw paths have no analogue. Measured: `arena.hpp:829` and
`:1073` call `check_oom()` then `abort_state()`; `book.hpp` uses `micron::abort()` on empty/zero
preconditions, but `book.hpp` is dead code.

- **Ordinary exhaustion is not an error condition to abort on.** `malloc`, `calloc`, `realloc`,
  `aligned_alloc`, `valloc`, `pvalloc` return null. `posix_memalign` returns `EINVAL` (22) for a
  non-power-of-two or sub-pointer alignment, matching `malloc-c.hpp:97`, and `ENOMEM` on exhaustion.
- **The `GlobalAlloc` path** returns null from `alloc`, letting Rust's own `handle_alloc_error` decide,
  which is the conventional behaviour for a third-party allocator and gives the standard
  `capacity overflow` / OOM message instead of ours.
- **State corruption is fatal.** An internal invariant violation (a rank outside bounds, a region lookup
  that contradicts the radix index, a double free reaching the `ready` bitmap) aborts with a message
  naming the invariant. It never silently continues, and never panics in a way that unwinds through C
  frames: `abort`, not `panic`, inside anything reachable from an `extern "C"` symbol.
- **`realloc(p, 0)` matches upstream exactly.** Verified at `malloc-c.hpp:51-54`: it frees and returns
  null, which the C standard permits. glibc instead returns a fresh minimum-size block, so a caller
  written against glibc and expecting non-null would break here. That is a deliberate, documented
  divergence from glibc and conformance to the standard, not an oversight, and it is why the ABI tests
  must assert the null return rather than assume the glibc shape. Note also `malloc-c.hpp:68-70`, which
  the port has to reproduce: on allocation failure `realloc` returns null and **leaves the old grant
  live**, and it copies `min(old_size, new_size)` where `old_size` is derived from `query_size` on the
  *aligned base* minus the displacement of `ptr` within that block.
- **Foreign pointers.** `Run::index` relies on unsigned wrap to reject pointers the allocator never
  handed out (hazard 6). Port that exactly; do not "fix" it with checked arithmetic in the hot path.
  A pointer we do not own is dropped on the floor for `free`, matching the C++ contract that this is the
  only double-free and misuse guard on the remote path.

## 7. Decision: riscv64 profile written for RV, not transcribed

- Page size: 4 KiB, confirmed from the board, so `__fib_unit = 4096` stays and `__fib_units = 511`,
  `NODE_COUNT = 1023`, `MAX_RANK = 12`, forest roots 1/754/931/998/1013 at ranks 12/9/7/4/2 all carry
  over unchanged.
- **No `PAUSE`, and the port must not pretend the spin loops are free.** The C++ spin loops call
  `micron::__cpu_pause()` behind an arch guard. riscv64 has no `PAUSE`, and micron's `__pause.hpp` has x86 and
  arm arms only, so upstream's `__cpu_pause()` compiles to a **no-op on this board**: the loop spins with no
  hint and no delay at all. `__spin_backoff` (doubling to 64) degenerates into a counted branch loop that
  likewise delays nothing. `std::hint::spin_loop()` is the correct replacement, but note it is *not* free here:
  measured at **3.53 ns** per call on the Titan. The consequence is a behavioural inversion the port has to
  decide about deliberately, not inherit silently: upstream tuned these backoffs on x86 where `PAUSE` costs
  tens of cycles, shipped them to riscv64 where they cost nothing, and a faithful Rust port will start paying
  3.53 ns in exactly the loops that were tuned elsewhere. See §7.1.

  Correcting an earlier revision of this document: it claimed "nine `pause` sites and two `asm` sites, all in
  `doctor.hpp`, which is dead". That is wrong on both counts. There are six sites, and only one is in
  `doctor.hpp`:

  | site | file | live? |
  |---|---|---|
  | `__spin_backoff` `:116` | `mpsc_free.hpp` | live, reached from `arena.hpp` |
  | `__cpu_pause` `:143` | `mpsc_free.hpp` | live |
  | `__cpu_pause` `:44` | `fib_gate.hpp` | live, reached from `arena.hpp` |
  | `__cpu_pause` `:78` | `fib_gate.hpp` | live |
  | `__cpu_pause` `:40` | `external.hpp` | live, reached from `malloc.hpp` |
  | `__cpu_pause` `:515` | `doctor.hpp` | gated by `ABC_DOCTOR` (`config.hpp:41/43`), off by default |

  So five of six are on the hot path and each one becomes a 3.53 ns spin interval in the port.

  **Reconciling that with the dependency doc's claim that `spin_loop` is inert (2026-12-15).** Both are true and
  they are about different properties. `docs-sam/fibmalloc-micron-dependency-sam.md` §6 trap 5 says riscv64 has no
  `zihintpause` (confirmed against `/proc/cpuinfo` on this board, whose ISA string has `zba_zbb_zbc_zbs_zkt` and
  no pause extension) and concludes `spin_loop()` is "not a drop-in for the C++ `memory` clobber". That part is
  correct and is the more dangerous of the two findings. Two things were checked here rather than assumed:

  - **It is not a no-op instruction-wise, and it does not trap.** `rustc -O --emit=asm` on this board emits
    `pause` under `.option arch, +zihintpause`, encoded `0x0100000f`. Executed on the Titan it retires silently
    (`SPIN_LOOP_EXECUTED`, rc 0). Decoding `0x0100000f` gives `fm=0, pred=0001, succ=0000`: that is
    `pred=W`, `succ=0`, the encoding the Zihintpause chapter specifies for `pause`, and a fence with an empty
    successor set is a no-op by the memory-model rule, so the hint costs retirement time and grants no
    ordering. (An earlier revision of this paragraph called `pred=0001` "the reserved bit of `pred`"; that
    was wrong — `0001` is `W`. See `docs-sam/riscv-fence-encodings-sam.md` for the field layout and how it
    was measured.) Do not call it `FENCE.TSO`: `fence.tso` is a different instruction, `0x8330000f`, with
    `fm=8, pred=0011, succ=0011`, and describing `pause` that way would wrongly imply real TSO ordering is
    available and cheap here.
  - **A second wrinkle, found while decoding:** this toolchain's assembler *refuses* `pause` by default
    (`llvm-mc -triple=riscv64` errors "instruction requires the following: 'Zihintpause'"), and the instruction
    only assembles because std wraps it in `.option push / .option arch, +zihintpause / .option pop`. The
    emitted binary therefore carries a `pause` on a board that does not advertise the extension, and it runs
    as a silent no-op rather than being rejected or trapped. Cost without benefit is the worst of both.
  - **It is not a compiler barrier, and that was proven by making LLVM hoist.** A plain
    `ptr::read(&FLAG)` loop condition with `spin_loop()` inside optimises down to a *single* `lbu` followed by
    `beqz`/`li 0`/`ret`: the load is hoisted out of the loop and the loop is deleted entirely. A spin-wait
    written this way would never observe the flag changing. The control matters: the same loop with the hint
    removed also reads the flag exactly once, so the flag read happens once per call with or without
    `spin_loop()` (verified by counting `lbu` per function in the emitted asm: 1 and 1). That isolates the cause
    to `spin_loop` being `options(nomem)` rather than to some unrelated pass. The C++
    `asm volatile("pause" ::: "memory")` clobber forbids exactly that hoist.

  So the port must not treat `spin_loop()` as the C++ pause equivalent on the ordering axis, and must not treat
  it as free on the cost axis either. The correct replacement for a spin feeding a load is an actual
  `Ordering::Acquire` load or an explicit `fence(Acquire)`, with `spin_loop()` kept only as a throughput hint.
  Its cost is real: re-measured on this board 2026-12-15 at 200M iterations, **3.529 ns** per call against
  0.504 ns for a `black_box(())` loop body, i.e. ~3.03 ns net. That matches the independently measured 3.53 ns
  in §7.1, so the earlier figure stands.

### 7.1 Measured riscv64 atomic cost model (Titan, UR-DP1000)

From `docs-sam/fibmalloc-test-invariants-sam.md` §5.5.4, single pinned binary, median of 7, harts 2 and 7 agreeing
to ±0.05 ns, with every emitted instruction read off `objdump` rather than inferred:

- `spin_loop()` = 3.53 ns. An earlier draft of this design doc quoted 6.1 ns; that figure was contaminated by a
  `black_box` store inside the timed loop, worth about 2.5 ns.
- Acquire loads emit `ld; fence r,rw`, with the fence **after** the load. Not before: fence-first is the
  release shape.
- `fetch_add(Relaxed)` emits a plain `amoadd.d` with no ordering bits. Ordering variants cost 0.07 ns, so
  "ordering is effectively free" holds; the claim that RV emits `.aqrl` here does not.
- There is no meaningful empty-loop baseline, because LLVM deletes the loop entirely. Any "net of overhead"
  column derived from such a baseline is fiction and was removed.
- **AMO versus CAS is thread-count dependent, not monotonic.** Contended CAS/AMO medians: 1.68 ns at 1 thread,
  **0.81 ns at 2 (CAS wins)**, 1.16 at 4, 2.92 at 8, 2.67 at 16. So "prefer AMOs over CAS loops" is only valid
  above roughly 4 contending harts. This bounds the design: the per-worker arena claim is that contention is
  rare, so on the common 2-thread cross-thread free path a CAS loop is *not* a pessimisation.
- `atomic::fence` standalone could not be measured honestly (LLVM hoisted the only load and deleted the fence in
  every probe shape), so no threshold that cites it is used anywhere in the port plan.

### 7.2 Toolchain limits that constrain the port's atomics

Verified on `nightly-riscv64gc-unknown-linux-gnu` / rustc 1.102.0-nightly on this board:

- **`AtomicU128` does not exist as a name** (E0433). `-Ctarget-feature=+zacas` does not add it, and
  `cfg!(target_has_atomic = "128")` is false while `64` and `ptr` are true. This is a constraint to know before
  designing, not one that currently binds: fibmalloc uses no double-width CAS anywhere. Grepping `src/*.hpp` for
  `128` returns only the literal integer in array sizes and limits (`fib_runs.hpp:24` `entry entries[128]`,
  `arena.hpp:446` a 128-slot cap, `MICRON_ABC_MAX_SHEETS_* 128`), never an atomic width. So the port needs no
  tagged-pointer or epoch scheme for this reason, and adding one would be inventing a problem. If a future
  ABA-free single-CAS design is wanted, it is unavailable on this toolchain and that is the constraint that
  rules it out.
- **`Atomic<T>::is_lock_free` is absent from `core` on this toolchain** (E0599, in both the method and the
  associated-item form). Do not write code that calls it. Where a fallback path is needed, use a compile-fail
  test plus a runtime counter on the fallback branch instead of a lock-freeness query.
- **Weakly-ordered memory is the main correctness risk, not a porting nuisance.** x86-TSO makes
  store-then-store and the classic release-acquire message passing appear to work even with ordering
  underestimated; RVWMA does not. Every `memory_order_relaxed` in the C++ needs an explicit
  justification in the Rust port rather than a 1:1 transcription, and any place a consumer reads a
  pointer and then follows it must be `Acquire`/`Release` pairings, not `Relaxed`. Concretely:
  `mpsc_free.hpp:102-109` publishes `payload` then releases `seq`; a reader must acquire `seq` before
  touching `payload`. Transcribing both as relaxed would be a bug that only shows up under load on RV.
  Hazard 9, the relaxed read of `__va_base`, is survivable only because the reservation base is
  immutable; the Rust port must preserve that immutability as a type-level fact, or upgrade the load.
  The wyvern lane is producing the exhaustive list.
- `opt-level` and codegen: reuse the points-cube finding. On this board `-C opt-level=1 -Z threads=1`
  was the workaround for a rustc crash on heavy generics; the allocator tree is smaller but will be
  tested under the same flags first, then relaxed.

## 8. Decision: verification without a reference binary

Upstream test *binaries* cannot run here, so port test *intents*. From the 2,021-line invariant doc,
the load-bearing ones:

1. **Alignment and size round-trip** (T02): every request `s` returns `p` with
   `align_of_result >= requested` and `usable_size >= s`.
2. **Whole-block writability** (T03 shuffle, T14 broad): write the full requested length, read it back.
   Catches short blocks, which a non-null check cannot.
3. **Zeroing** (T05): `calloc`/`realloc`-grown regions read as zero. Directly tests the scrub path
   `__fib_claims<Scrub>`.
4. **Liveness predicate is exact** (C06): `is_present(p)` true for live, false after free, false for
   null. The *negative* half is the reason to port it, since a stub that always answers true passes the
   positive half.
5. **Reclaim bounds resident memory** (C05): the only true reclaim proof. Port the same sampling rule
   (RSS over 12 s, growth bounded to 256 pages after the warm-up window, CPU still advancing so it
   cannot pass by wedging) and add a non-vacuity guard the upstream lacks: assert the churn count and
   that pages were touched, so an allocator that silently stops allocating cannot pass by being idle.
6. **Concurrency** (T16): N threads, random sizes, no corruption, and with the double-free guard
   (hazard 10, the `ready[word] & bit` check at `arena.hpp:1362`) exercised explicitly, because that is
   the only such guard on the remote path.
7. **Fuzz** (T10/T11): random alloc/free/realloc sequences under tight size budgets.

**Non-vacuity is a first-class requirement.** The invariant doc's rule, quoted from `snowball.hpp:332`:
*"assert something DIFFERENT in each arm rather than asserting nothing in one"*. Upstream has tests whose
only guard is `require_true(true)` or a `skip`, and nothing in `check.py` asserts on the skip counter, so
a skip is not a pass. Every ported test must either fail on some input a mutation would produce, or be
dropped with a note saying it was decoration.

Two upstream conventions that must *not* be transcribed: `tests/core/`, `tests/rigor/` and
`tests/doctor/` **exit 1 to mean pass** (`check.py:189-193`), and a `require` failure is fatal via
`micron::abort(6)` rather than accumulating. Rust tests return `()` on success. Port the set of
conditions, never the exit codes.

## 9. Decision: de-unsafe the in this order

From the analysis doc's three recommendations, ranked by how much of the unsafe surface they remove:

1. **Drop `inventory` from `FibTree`; return deltas to the arena.** Makes the tree a pure data
   structure with no ambient global state, which removes the aliasing argument entirely.
2. **Type-level atomicity:** `live: [AtomicU8; 128]`, `start: [AtomicU16; 511]` instead of casting
   `&mut` to atomics. Turns existing atomic accesses from "trust me" into a fact the borrow checker
   enforces, and removes the `&mut -> atomic` transmutes that are the least defensible unsafe in the
   C++ port.
3. **`const` topology with the asserts as const assertions.** `count == 2*FIB_UNITS - root_count`,
   `max_rank <= 12`, the pre-order/sibling identity per node, and the layout tiling/popcount check all
   become `const { assert!(...) }` blocks. Every downstream unchecked index rests on these; if they hold
   at compile time, the `unsafe` indexing needs no runtime guard.

Additionally, from the hazard list, enforced in Rust rather than by caller discipline:
`__fib_ranks` can return 13 for `n > 377` and would index `heads[13]`; the C++ prevents this only by
clamping at four separate `arena.hpp` call sites. Clamp in the table builder and add a debug assert.

### 9.1 Status after phase 1 (2026-12-15)

Item 3 is done, with one correction to how it was written here. The topology is not `const`: a `const` item is
inlined at every use site, and `FibShape` is 10,300 bytes, so four `const` tables would multiply read-only data
in a real allocator's cache footprint. The shipped tables are `static`, and the assertions call the builders
again rather than reading them, because `const` evaluation cannot read a `static`.

Single-copy is a linker property and no unit test can observe it, so it is checked from the built artifact:
`fib-topology-sam` reads the rlib section map of every codegen object and requires exactly one `.rodata` section
per table at its expected size. Measured: TOPOLOGY 10300, LAYOUTS 280, RANKS 512, YIELDS 338, one copy each.
The 280 is the important one - it is `4 * sizeof(FibLayout)`, the fixed stride the deferred ELF inspector needs.

Item 2 is validated as a direction but not yet applied, because it belongs to the arena fields that phase 4
writes. What phase 1 did establish is the byte-parity precondition it depends on: `FibNode` at 10 bytes,
`FibLayout` at 70, `FibShape` at 10300, all asserted field-offset by field-offset.

Item 1 is implemented in phase 2 (`ff68088`). Phase 3's `region.rs` / `va.rs` continue in the same shape: both
are written against `AtomicPtr` / `AtomicBool` / `AtomicUsize` storage rather than plain fields, so the atomics
are real and not a transliteration of upstream's `atom::*` calls on non-atomic memory.

## 10. Non-negotiable build constraints

From the owner, enforced per-project and never globally:

- No gcc anywhere. clang as compiler *and* linker driver, enforced in `.cargo/config.toml` with
  `CC`/`CXX` set with `force = true`, as in points-cube.
- `wild` as linker, reached through clang via `-C link-arg=-B$HOME/.cargo/bin -C link-arg=-fuse-ld=wild`.
  Never a wrapper's own linker. Proof is `Linker: Wild` in `.comment`, read off the linked artifact, plus
  `-C linker=clang` and `-fuse-ld=wild` in a cold verbose build log (see
  `rs-dma-wgpu-points-cube/ENVIRONMENT.md`).
- `cargo`, not a build wrapper, and verbosity always *after* the subcommand: `cargo test -v ...`, never
  `cargo -v test`.
- Build output on the ramdisk (`CARGO_TARGET_DIR=/mnt/rust-ramdisk/target`); the crates registry stays on
  NVMe under `~/.cargo`. Current spare: 32 GiB ramdisk with 28 GiB free, 54 GiB
  available RAM.
- Latest nightly, native riscv64 only.
- No `nohup` for long builds; use the harness's tracked background mechanism.

## 11. Open items needing the owner

- **Push target.** `rfgplk/fibmalloc` is the upstream author's repository; auth as `omac777` reports
  `pull: true`, `push: false`, and `omac777/rs-fibmalloc` does not exist yet. Need either credentials or
  an org membership for `rfgplk`, or a decision to create `omac777/rs-fibmalloc`. Implementation proceeds
  locally regardless; nothing is pushed until this is resolved.
- ~~Whether to report the mitts `digest_path_recursive` cycle upstream.~~ Dormant: the harness now runs plain
  cargo, so this project no longer depends on the fix. The branch `fix/digest-path-recursive-symlink-cycle`
  is still validated in `/home/fedora/mitts` (verified: `git branch` lists it, `origin` is `alex09x/mitts`),
  so an upstream PR remains possible; it is just no longer on this project's critical path.

## 12. Phasing

1. `config.rs`, `topology.rs`. Pure, `const`, no unsafe, fully unit-testable, and it forces the
   const assertions to be settled before anything depends on them. **Done** (`60d62f3`, refined in
   `91d0756`): 18 tests, no `unsafe`, no_std for shipped code, byte-parity with upstream confirmed both by
   offset assertions and from the linker's section map. One deviation from the wording above - `static` rather
   than `const` tables, see 9.1.
2. `tree.rs`: Fibonacci buddy tree, `track`/`insert`/`erase_buddy`/`init`/`take`/`release`. Still no OS.
   Test with the split/coalesce invariants and the `state[0]` sentinel behaviour. **Done (`ff68088`): all five
   upstream primitives ported, 32 tests, full gate suite green, still `no_std` and zero
   shipped `unsafe`.** De-unsafe item 1 is implemented: `FibTree` holds no inventory pointer, the array is
   threaded as `Option<&mut Inventory>` and `tracked: bool` replaces `inventory != nullptr`. Two things the plan
   did not predict:
   - `take` had a real bug caught by the tests, not by review: `!(0u16 << rank)` negates zero and yields
     all-ones, so the rank floor was silently ignored and a request could be served from a block too small for
     it. The C++ is `mask & (~0u << rank)`; the Rust must complement *before* shifting. Fixed and commented.
   - The tree tests could not assert the obvious-looking invariants, because a Fibonacci buddy pair is
     **unequal-sized** (rank `r` = rank `r-1` + rank `r-2`, sizes `[1,2,3,5,8,13,...]`). A rank-1 block and a
     rank-0 block are buddies that merge into rank 2, so "free a lone rank-1 block and it stays at rank 1" is
     false by construction, and a three-entry rank-0 list is not stable either. Tests were rewritten against
     the measured topology (rank 5 has 28 nodes and is unseeded in shape 3, so `erase_buddy` can be driven
     directly without `release`'s upward walk interfering).
3. `va.rs`, `region.rs`, `sync.rs`, `runs.rs`: the VA reservation, address translation, the radix index, runs,
   windows, direct allocations, cached-slot magazines and the size-class table. Introduce `unsafe` here, one
   invariant comment per block.
   **Done (2026-12-15): `va.rs` + `region.rs` + `sync.rs` landed at `37aca96` (62 tests); `runs.rs` at `444da02`
   took that to 93 default-feature tests (92 under `--all-features`), and the layout test added when
   `Direct::live` was resolved brought it to 94 / 93.** Every type and method in
   `fib_runs.hpp` is represented, checked by comparing the header's function names against the module's: the only
   apparent gap, `inside`, is upstream's parameter name for the predicate `evict` takes, and it is a closure
   argument here rather than a method.
   `va.rs` moved up from phase 4: `__fib_lookup` (`fib_region.hpp:112`) reads `__va_base` on every pointer, so
   the address map cannot exist without the reservation. Listing them in separate phases was a plan-ordering
   error, not a discovered dependency - the file was already in the inventory at line 39 of this doc.
   The plan also named `run.rs`, `window.rs` and `magazine.rs` as three files. Upstream has one header,
   `fib_runs.hpp`, and the reason is structural rather than stylistic: `__fib_run` holds a `__fib_window *`,
   `__fib_window` contains a `__fib_run[]`, and `__fib_magazine` holds a `__fib_run *`. Splitting them across
   Rust modules would need `pub(crate)` on fields that should stay private, or a cyclic `use`. So it is one
   `runs.rs`, and the phase list above is corrected rather than the code split.
   Things that phase did not predict:
   - `region.rs` needs the flat table to be 1 MiB of `AtomicPtr` in `.bss` (`VA_FREE_GRANULES` slots). Measured
     from the linked test binary: `REGIONS` is `0x100000` bytes at symbol type `b`, `.bss` is `NOBITS`, and the
     last `LOAD` segment carries `filesz=0xa40` against `memsz=0x301b32`, so the table costs address space and
     no bytes in the file. `OUTSIDE_ROOT` shows `0x1000`, which is the page-size assertion for `Radix` visible
     in a real artifact rather than only in a compile-time check. The ordering constraint with the base runs
     from the base to the table: a lookup is only meaningful once `va::base()` exists, because the index is an
     offset from it.
   - A `Radix` level is exactly one page (`const _: () = assert!(size_of::<Radix>() == PAGE_SIZE)`). That is
     not incidental: `index_range` mmaps `sizeof(Radix)` with no rounding and relies on mmap's page alignment,
     so the type is only usable if it is page-sized. It is deliberately *not* sheet-aligned - a sheet is 2 MiB
     and a directory is 4 KiB, so rounding to sheets would cost 511 pages per level.
   - `publish`'s range check needed a bound upstream does not have. Upstream computes
     `first = (base - __va_base) / __fib_sheet_align` and writes `count` slots without testing `first + count`
     against the table length; a region whose reservation reaches the end of the 256 GiB space writes past
     `REGIONS`. Checked here, with `checked_add` so a huge `count` cannot wrap the comparison into passing.
   - The test suite needs a serialiser. The port is deliberately process-global (one reservation, one table,
     one radix root) and cargo runs tests on many threads, so `test_lock.rs` gates the tests that mutate it.
     Pure tests do not take it and still run in parallel.
   - `fib_runs.hpp` decides which fields are atomic, and the answer is not the one an earlier draft of this
     section assumed. Three fields get real atomic storage: `__fib_run::live` (`fib_runs.hpp:161` acquire load,
     `:299` release store), `__fib_window::start` (`arena.hpp:670` acquire load, `:347`/`:419` release store),
     and `__fib_direct::live` (`arena.hpp:627`/`:756` release store, `:1053`/`:1347` acquire load). The first two
     are atomic in `runs.rs`; `direct.live` stays plain and is deliberately left to phase 4, because all four of
     its accesses are arena's and splitting the decision across phases would make it twice as easy to get wrong.
     `__fib_lengths::requested` also has `atom::*` sites (`:121`, `:127`), but the template is instantiated with
     `__default_redzone = false`, so the member is erased by the empty-base optimisation and those accesses are
     never emitted - modelling it as an array would add 256 bytes per run to describe dead code.
   - An earlier draft listed `__fib_deferred::live` as one of the atomic fields. It does not exist. `live` is a
     `__fib_direct` member (`:312`); `__fib_deferred` (`:92-98`) has no such field. At the access sites the two
     are indistinguishable (`d.live` at `arena.hpp:756` against `d->live` at `:627`), so the error came from
     reading call sites instead of struct definitions. It is recorded here because it is the kind of mistake
     that survives review: the claim was plausible, sourced to real line numbers, and wrong.
   - The magazine is a template on `__fib_run_batch` with two full specialisations, and the shapes are not
     variations of one algorithm: `__fib_magazine<false>` is a 48-entry array of `{ptr, run, slot}` triples
     (~1160 bytes) and `<true>` is a single `(run, bits, word)` triple (24 bytes). The first port modelled that
     as one Rust enum, which clippy's `large_enum_variant` rejected - and rejecting it was correct, because a
     discriminant forces every magazine to the larger size, so a batch-enabled build would cost 48x more memory
     for the structure whose entire purpose is being cheap. It is now two types with a `cfg`-selected alias and
     a `run-batch` cargo feature, which is also the faithful translation of a preprocessor define. Both forms
     are tested and both build configurations pass. Because the feature changes a *type* rather than a branch,
     the gate now has a stage that builds and tests the alternate profile: without it, a broken `run-batch`
     build would be invisible, since every other stage runs with default features.
   - The size-class table is computed by a `const fn` reproducing the `constexpr` lambda, not transcribed, and
     upstream's two `static_assert`s became compile-time checks. The second one compares against
     `__fib_class_demand`, which defaults empty (`config_fib.hpp:70-73`), so it is trivially satisfied here and
     kept only to document that the profile option exists.
4. `arena.rs`, `mpsc.rs`: guard pages, per-worker arenas, owner inbox, the remote
   free path, and reclaim. This is where weak-memory ordering is decided. The hazard list it was waiting on
   has landed (`docs-sam/fibmalloc-micron-dependency-sam.md`, 2026-12-15), and it changes the plan for this phase:
   44 live `atom::*` uses sit on **plain, non-atomic** fields across 11 distinct storage locations, so the
   porting work is making those fields actually atomic, not transliterating the access sites.
   - First one resolved: `__fib_direct::live` is now `AtomicBool` (`runs.rs`). Upstream reads and writes the same
     `bool` through both plain and atomic access, which Rust has no spelling for - a field is either plain or
     atomic - so the mixed pattern forces atomic, and the plain sites become `Relaxed`. Deciding which sites
     actually need ordering means reading the call graph rather than the access syntax: `__remote_push`
     (`arena.hpp:1335`) is reached from `tapi.hpp:249` only when `owner != me`, and `__containing_block`
     (`:1048`) is `static` with no owner test at all, so those two are genuinely cross-thread. `dedicated`,
     `extent`, `release` and `__is_cached` are each behind an ownership check, directly or at their callers.
     Cost was measured rather than assumed: on riscv64 an `AtomicBool` `Relaxed` load/store compiles to bare
     `lb`/`sb`, indistinguishable from a plain bool, while acquire and release each add one `fence`.
   - Recorded as a lesson: the Phase 3 write-up said `direct::live` had **four** atomic accesses and deferred the
     decision on that basis. The real number is eight, three plain and one acquire load (`arena.hpp:679`) having
     been missed. Same class of error as the `__fib_deferred::live` field above: a confident count derived from a
     partial grep. Re-deriving the number in phase 4 is what changed the answer, so the deferral was the right
     call even though its stated evidence was wrong.
   - Ordering audit in progress (`__head`, first target). `mpsc_free.hpp` contributes one of the 11 plain-declared
     locations: `usize __head` (`:61`), reached atomically at `:86`, `:124`, `:130`, `:142`, all four `relaxed`.
     It looks like the `direct::live` case but is not. `push` (`:97`) is the only producer-facing method and it
     touches `__tail`/`seq`, never `__head`; `__head` is read and written only by `ready_at`, `pop` and
     `drain_snapshot`, which the header's own comment at `:85` states as "only the consumer moves head". In
     arena the consumer is always the owner: `inbox.push` at `arena.hpp:1337` is the foreign-thread path and
     does not read head, while `:1427`, `:1471`, `:1473`, `:1490`, `:1502` are owner-side. So `__head` needs no
     atomic in Rust at all, provided that ownership argument holds. It is a plain field plus a doc comment, and
     the test is that no producer-side code path can reach it. `__tail`, `seq` and `pending` are already
     `micron::atomic_token`, so they port as real atomics and are not part of this audit.
   - Ordering audit **complete** for all 11 locations, written up in `fibmalloc-phase4-ordering-sam.md`. Every line
     number in that file was re-derived from the local clone, and several claims in its first draft turned out to be
     wrong when checked (see the "Lane process notes" section there for the list: the `__fib_claims::sizes[]`
     conflation, specialisation and accessor line numbers, the `seq`/`__tail` widths, and a `-Z build-std`
     attribution). The headline result: reachability, not ordering, decides each case. `__head` and
     `window_count` need no atomic; the arena counters do, because `musage()` reads every arena through
     `__for_each_live_arena` (`tapi.hpp:290`) rather than only the caller's own thread-local arena, so a foreign
     thread can read an owner's `mapped_bytes` while the owner writes it.
   - **`gate.rs` and `mpsc.rs` landed** (`bc22a73`, pushed). `gate.rs` 515 lines / 11 integration tests, `mpsc.rs`
     596 lines / 4 unit + 11 integration tests, bringing the crate to 102 lib + 22 integration tests with the full
     pipeline green. Two results from those lanes are worth carrying into `arena.rs`:
     - The gate shipped a **defect that review had missed and measurement caught**: `Exclusive::new` fenced *and*
       issued `membarrier`, where upstream picks one (`fib_gate.hpp:73-74` is an `else if`). Sound, but it paid for
       both. Fixing it is 10.9x cheaper on the borrower path idle (48.2 ns vs 526.1 ns, reproduced independently on
       this board) and costs the owner core ~23% of its gate throughput in IPIs. Recorded as
       `PRODUCTION_MEMBARRIER = false`, one constant away from upstream's shape. See
       `fibmalloc-gate-lane-sam.md` section 10 and `fibmalloc-gate-barrier-cost-sam.md`.
     - The port's **test suite cannot validate memory ordering, and does not claim to.** Three of five mpsc mutants
       (control-flow ones) were caught; the two that changed only ordering *strength* survived a 22-test suite and
       4302 real full-ring retries. That is not a fixable coverage gap: the miscompile they model requires a
       compiler or hardware reorder of a payload store past a tag store in the same 64-byte cell, and no functional
       test on one board can falsify that. The `Release`/`Acquire` pair on `seq` rests on the RISC-V memory model
       and on upstream's own choice, not on a passing test. `arena.rs` inherits that limitation for its own
       `pending` and counter orderings.
5. `fibmalloc` (`GlobalAlloc`) and `fibmalloc-abi` (C symbols).
6. Tests from the invariant set, then soak/concurrency/RSS-reclaim.
7. `inspect.rs` with generated offsets, last.

Each phase ends with `cargo test -v`, `cargo clippy -v`, `cargo build -v --release`, and a commit.
Since phase 1 that is automated: `scripts/run-gates-sam.sh` runs the whole set plus doc, rustfmt drift,
footprint, linker-driver, linker-banner, cold-clippy, and feature-profile checks, and writes the evidence log
to `$SCRATCH/fib-gates-sam.log`. Both clippy stages deny warnings; the cold one exists because a warm run can
be a cache hit that lints nothing, and the feature one because a cargo feature here can change a type rather
than a branch, which no default-feature stage would notice.

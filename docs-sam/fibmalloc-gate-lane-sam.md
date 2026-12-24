# fibmalloc gate lane

Port of `abc::__fib_gate` (`fibmalloc-upstream-sam/src/fib_gate.hpp`, 96 lines) to
`fibmalloc-core/src/gate.rs`, with integration tests in `fibmalloc-core/tests/gate_test.rs`.

Everything below is either a direct reading of the upstream source, a compile-time assertion in this
crate, or a test actually run in this lane. Section 8 states explicitly what was *not* measured here.
Upstream line references are written as (`fib_gate.hpp:36`) and are against the verified copy named
above.

## 1. Field and site inventory

`__fib_gate` has three members and two nested RAII types. Every atomic site in the header, with the
ordering upstream asked for and the line it sits on:

| Member (`fib_gate.hpp`) | Upstream declaration | Sites | Orderings used |
| --- | --- | --- | --- |
| `borrowers` (`:19`) | `micron::atomic_flag` | `:68` via `free_guard<>` | guard acquire/release, never a direct load/store |
| `active` (`:20`) | plain `bool` | `:33` `:36` `:43` `:52` `:78` | relaxed load, release store x3, acquire load |
| `requested` (`:20`) | plain `bool` | `:41` `:44` `:71` `:88` | acquire load x2, release store x2 |
| `expedited` (`:21`) | `const bool` | `:37` `:72` | plain read; initialised by a `membarrier` syscall |

`owner` (`:24-59`) touches `active` and reads `requested`. `exclusive` (`:61-94`) touches `requested`,
reads `active`, and holds the `borrowers` guard. There are no other access sites in the header, and
`__fib_gate` has no other members.

The header's three fences/barriers are `:38` (`thread_fence`), `:40` (`signal_fence`), and `:73`
(`thread_fence`), plus the `membarrier` at `:74` that substitutes for the borrower's fence on the fast
arm. `__cpu_pause()` appears at `:44` and `:78`.

## 2. Ordering table: upstream versus the port

The port keeps every ordering upstream specified, at the same site, in the same order. The one
substitution is the barrier, covered in section 3.

| Site (`fib_gate.hpp`) | Upstream | `gate.rs` | Match |
| --- | --- | --- | --- |
| `:19` `borrowers` | `atomic_flag` + `free_guard<>` | `sync::SpinLock` + `sync::Guard` | yes, acquire on claim / release on drop |
| `:33` owner re-entry load of `active` | `atomic_relaxed` | `load(Ordering::Relaxed)` | yes |
| `:36` owner `active = true` | `atomic_release` | `store(true, Ordering::Release)` | yes |
| `:38`/`:40` owner barrier | `thread_fence` or `signal_fence` (see 3) | `fence(Ordering::SeqCst)` | deliberate, see 3 |
| `:41` owner load of `requested` | `atomic_acquire` | `load(Ordering::Acquire)` | yes |
| `:43` owner back-off `active = false` | `atomic_release` | `store(false, Ordering::Release)` | yes |
| `:44` owner back-off load of `requested` | `atomic_acquire` | `load(Ordering::Acquire)` | yes |
| `:44` owner spin hint | `__cpu_pause()` | `core::hint::spin_loop()` | yes, courtesy only |
| `:52` `~owner` `active = false` | `atomic_release`, outer only | `store(false, Ordering::Release)`, guarded by `outer` | yes |
| `:64`/`:68` guard on `borrowers` | `free_guard<>` in member-init list | `Guard::new` as a field, constructed first | yes |
| `:71` borrower `requested = true` | `atomic_release` | `store(true, Ordering::Release)` | yes |
| `:73`/`:74` borrower barrier | `thread_fence` **or** `membarrier` | `fence(Ordering::SeqCst)` unconditionally, `membarrier` still run | deliberate, see 3 and 4 |
| `:78` borrower load of `active` | `atomic_acquire` | `load(Ordering::Acquire)` | yes |
| `:78` borrower spin hint | `__cpu_pause()` | `core::hint::spin_loop()` | yes, courtesy only |
| `:88` `~exclusive` `requested = false` | `atomic_release`, unconditional | `store(false, Ordering::Release)` | yes |

Two properties of the ordering are structural rather than per-site and both are preserved:

- **Guard-before-claim order.** `free_guard<> lock` is a member initialised (`:68`) before the
  constructor body stores `requested` (`:71`). In Rust, `Exclusive::new` calls `Guard::new` before the
  store, and `Drop::drop` (which clears `requested`) runs before the `guard` field is dropped. So the
  observable sequence is unchanged: flag cleared first, lock given up second.
- **`Option` for `acquired`.** Upstream's `bool acquired` plus `operator bool` (`:65`, `:82-86`) becomes
  the `Option<Exclusive>` returned by `try_acquire_exclusive`. This matters for the failed path: `None`
  skips `Drop` entirely, so `Exclusive::new` performs `~exclusive`'s store (`:88`) itself before
  returning. See section 5.

### `active` and `requested` are `AtomicBool`, not `bool`

Upstream declares both as plain `bool` (`:20`) and reaches them only through `micron::atom::load` and
`micron::atom::store`. That is a non-atomic object accessed as a relaxed atomic through a different
type, which C++ permits via its object-representation rules and Rust does not: `&bool` asserts to the
compiler that the value cannot change without `&mut`, and the borrower changing it is exactly the
pattern the gate relies on. So both fields are `AtomicBool`. This diverges from the C++ *spelling* and
matches the C++ *semantics*, which is the only option that is sound.

The substitution is free in both dimensions that could have made it costly, and note that the two rest on
unequal evidence: the layout claim is *asserted* by this crate, while the codegen claim is *inherited*
from a measurement made elsewhere. Only the first is checked at build time here:

- **Layout**, asserted in `gate.rs`, not claimed in prose: `size_of::<AtomicBool>() == size_of::<bool>()`
  and `align_of::<AtomicBool>() == align_of::<bool>()`, so `Gate` is `size_of == 4`, `align_of == 1`
  (`borrowers` 1, `active` 1, `requested` 1, `expedited_state` 1) and no arena field moves.
  `src/runs_test.rs` pins `Direct::live` the same way for the same reason.
- **Codegen**, measured at `a74ee5e` and recorded in the phase 4 notes of
  `docs-sam/fibmalloc-rust-port-design-sam.md`: on riscv64 a `Relaxed` atomic load/store of `AtomicBool`
  compiles to bare `lb`/`sb` with no fence, indistinguishable from a plain access. Acquire and release
  each add one `fence`, and those are the sites where upstream asked for the ordering anyway. This lane
  did not re-disassemble to confirm it; the claim is cited from that commit's record.

`expedited_state` is `AtomicU8` instead of upstream's `const bool`, for the reasons in section 4. It
costs one byte over `bool`.

## 3. The fence decision

Both Dekker pairs use `core::sync::atomic::fence(Ordering::SeqCst)`. No `asm!` is used anywhere in this
module, so `signal_fence` is not ported in its exact form.

The basis is **H4** in `docs-sam/fibmalloc-micron-dependency-sam.md:316-328`. It identifies
`fib_gate.hpp` as the only Dekker pair in the tree, and states that the owner's run of `signal_fence` at
`:40` on this board leaves correctness resting "entirely on the IPI-based membarrier giving the owner an
acquire effect". Its recommendation (`:325-326`) is to prefer `fence(Ordering::SeqCst)` on both sides
unconditionally, because on RVWMA that is one `fence rw,rw`, it is cheap, and it removes the
`signal_fence` subtlety entirely. Item 4.3.2 of the same document (`:421`) records that the exact
equivalent of `signal_fence` is a one-line `asm!`, and again recommends *not* using it at
`fib_gate.hpp:40`.

Why the compiler-only form was not taken, in order of weight:

1. A `nomem` barrier orders nothing at the hardware level. Adopting it means the owner's half of the
   pair depends on a *syscall's* cross-thread side effects in another thread's instruction stream. That
   is a harder invariant to maintain than "this thread executed `fence rw,rw`", and no test in this lane
   could re-check it.
2. The fence sits on a path where the kernel has already paid for an IPI broadcast, so it is not the
   cost the expedited arm was designed to avoid.
3. `thread_fence(seq_cst)` is the arm upstream itself takes when registration fails (`:38`), so the
   fencing path is code that already has to be correct in upstream, not a new invention here.

The broken-Dekker argument H4 rests on, and which this closes: a release store to one address followed
by an acquire load of a *different* address does not order the two on RVWMA. Neither half supplies the
StoreLoad barrier the pattern needs.

- owner: release store `active=true` (`:36`) -> barrier (`:38`/`:40`) -> acquire load `requested` (`:41`)
- borrower: release store `requested=true` (`:71`) -> barrier (`:73`) or `membarrier` (`:74`) ->
  acquire load `active` (`:78`)

On x86-TSO the window does not exist because stores are made visible in order, which is how this
survives there. RVWMA grants no such guarantee, so this is the one place upstream's portability
conceals a real bug on this hardware. Both constructors here carry the fence unconditionally at the
point upstream places its barrier, which makes the pair correct on both arms and on both sides.

Note that no unit test can demonstrate the *absence* of this race; the fence is present because of the
ordering argument above, not because a test found the failure.

### `__cpu_pause()` maps to `core::hint::spin_loop()` and nothing more

Upstream's spin loops (`:44`, `:78`) pair `__cpu_pause()` with an acquire load. On this board the hint is
a no-op and, as recorded in the `sync` module documentation, it is not a compiler barrier. The port keeps
it as a CPU courtesy and changes nothing else: no fence is added to "make the hint work", and the loads
stay atomic rather than becoming plain reads. Both of those edits look equivalent to the C++ and both
would be wrong. The re-read comes from the atomic load, which is what makes the loop progress.

## 4. The expedited `membarrier` arm: kept, resolved, and **not taken** in production

> **This section was written before the cost audit and is now superseded on one point.** The arm is still
> implemented and still resolved, but `PRODUCTION_MEMBARRIER = false` means the borrower no longer *issues* the
> syscall on the production path. See section 10 and
> `docs-sam/fibmalloc-gate-barrier-cost-sam.md` (herb, `d8c1e2c`/`9ebf63a`). What follows stays because the
> *representation* decisions below are unchanged and still correct.

`expedited` (`:21`) is `__default_multithread_safe && membarrier(register_expedited, 0, 0) == 0`. The port keeps the
arm because it is part of what upstream does, and because dropping it would make the Rust gate claim a different
value than the C++ one on a kernel where registration fails. Three constraints shape how it is represented:

1. **It cannot be `const`.** Rust has no way to run a syscall in a `const` or `static` initialiser, and a
   `const` initialiser is the only way to fill a field at construction without going through `&self`. So
   `expedited_state` is an `AtomicU8` tri-state (`UNKNOWN`/`UNSAFE`/`SAFE`) resolved on first use by
   `Gate::resolve_expedited`. `AtomicU8` rather than `u8` because resolution runs through `&self` on
   several threads; racing resolvers can only write the same value.
2. **It is a runtime property, not a target property.** Availability depends on the running kernel, so no
   `#[cfg]` can express it. The commands are hand constants (`PRIVATE_EXPEDITED = 1 << 3`,
   `REGISTER_EXPEDITED = 1 << 4`, from `:18`) and pinned by `const` asserts at `gate.rs:60-61`, because
   `libc` exposes the `MEMBARRIER_CMD_*` names only in a module this crate's dependency declaration does
   not enable.
3. **Registration is memoised process-wide**, through `PRIVATE_EXPEDITED_SUPPORTED`, rather than done per
   gate as upstream does. Upstream constructs one gate per arena, so N arenas mean N registrations. Two
   kernel facts make collapsing them equivalent: `REGISTER_PRIVATE_EXPEDITED` only ever flips a
   per-process flag, so it is idempotent; and a process cannot shrink its own feature set, so the answer
   observed once holds for every later gate. The fall-through is one-way, which is what makes a cached
   `false` safe to reuse. This is also what keeps a syscall out of arena construction, which is on the
   allocation path.

`gate.rs:67-73` records that on this board the fast branch *would* be the one taken: H4's probe of
`MEMBARRIER_CMD_QUERY`, `REGISTER_PRIVATE_EXPEDITED`, and `PRIVATE_EXPEDITED` all returned 0 on kernel
7.3.8 riscv64. That is a fact about the kernel. It is not a reason to take the arm, once measured (section 10):
being available and being cheap are different properties, and on RVWMA this one is available and expensive.

The one semantic consequence, stated plainly: because the fence is unconditional (section 3), a successful
`membarrier` at `:74` would be a *superset* of what the port needs, not the sole barrier. With
`PRODUCTION_MEMBARRIER = false` the syscall is issued only through the `exclusive_with_barrier_result` seam, so
the `:74-76` fall-through stays testable while the production path never pays for it. What was never load-bearing
for correctness is the syscall's ordering effect; the `failed_exclusive_*` tests remain the coverage for it.

## 5. The failed-acquisition path

Upstream's fast arm can fail: if `membarrier(private_expedited, 0, 0)` returns non-zero, `exclusive` sets
`acquired = false` and returns early (`:74-77`), yet `~exclusive` (`:88`) still clears `requested` because
the destructor runs regardless. That store is load-bearing, not sloppiness: a borrower that gives up and
leaves `requested` set makes every later owner spin forever at `:44` on a flag nobody intends to lower.

In Rust, `Option::None` skips `Drop`, so `Exclusive::new` performs the clearing store itself on the early
return, before the guard is given up. The published order stays identical to C++'s: release
`requested=false`, then the guard released.

The branch is unreachable honestly on this board because registration succeeds, so it is driven through
`Gate::exclusive_with_barrier_result`, a `#[doc(hidden)]` seam that injects the `membarrier` outcome. It
exists so the fall-through and its destructor can be exercised at all. The alternative, making
`resolve_expedited` report `false`, would make the port lie about the one value it is meant to mirror.
Correctness depends on production callers using `try_acquire_exclusive`; the seam passes `Some(true)`,
which skips the real syscall and so forgoes the ordering it provides on that path.

`multithread_safe` is handled differently than upstream's `if constexpr` (`:32`, `:51`, `:70`). Rust has
no per-instantiation compile-time branch of that kind, so the port pins the configuration instead:
`const _: () = assert!(MULTITHREAD_SAFE, ...)` at `gate.rs:51-52`. A profile with threading off fails to
build rather than quietly running the bodies or quietly skipping them. This matches the crate's existing
assert that threading is on, since the arena hands out per-thread state.

## 6. Test coverage

Four unit tests in `gate.rs`, eleven integration tests in `gate_test.rs`. Together they cover every
required behaviour.

| Behaviour (`fib_gate.hpp`) | Test |
| --- | --- |
| Layout of `Gate` and the `bool` -> `AtomicBool` substitution | `gate_fields_keep_upstream_sizes_and_order` (unit) |
| Fresh gate is idle | `fresh_gate_is_idle` (unit) |
| Inner re-entry stores nothing, and its drop does not release | `owner_reentry_performs_no_store` (unit), `inner_owner_reentry_stores_nothing` |
| `~exclusive` clears `requested` on both barrier outcomes | `exclusive_clears_requested_on_both_barrier_outcomes` (unit) |
| Single acquisition sets and clears `active` | `owner_single_acquisition_sets_and_clears_active` |
| Drop order across threads: an inner drop must not release a waiting borrower | `inner_owner_drop_does_not_release_a_waiting_borrower` |
| `exclusive` fails while an outer owner is held | `exclusive_fails_to_acquire_while_an_outer_owner_is_held` |
| `exclusive` acquires when idle and blocks a second borrower | `exclusive_acquires_when_idle_and_blocks_a_second_borrower` |
| Owner and borrower are mutually exclusive | `outer_owner_and_exclusive_are_mutually_exclusive` |
| Failed path clears `requested` | `failed_exclusive_still_clears_requested` |
| Failed path leaves the gate usable | `failed_exclusive_leaves_the_gate_usable` |
| `expedited` is stable across repeated construction, as a `const` must be | `expedited_is_stable_across_repeated_construction` |
| Owner backs off while a borrower holds the claim | `owner_backs_off_while_a_borrower_holds_the_claim` |
| Tokens are `Send + Sync`, as arena use requires | `gate_and_tokens_are_send_and_sync` |

Cross-thread tests are bounded rather than timed. `wait_for`, `wait_for_requested`, and `wait_for_inactive`
cap any wait at `PROGRESS_LIMIT = 200_000` iterations and fail the test when exceeded, and
`assert_stays_blocked` uses `BLOCK_WINDOW = 20_000` iterations of `yield_now`. The blocked-window
assertions cannot produce a false failure: a correct gate makes the worker unable to finish during the
window, and a slow thread start only moves it further from finishing.

Three assertions were corrected during development, and the corrections are worth recording because they
are about what the header actually guarantees:

- An outer owner does **not** imply `requested == false`. The owner checks `requested` once (`:41`) and a
  borrower may legally publish it afterwards. The first version asserted the stronger thing and was
  wrong. `outer_owner_and_exclusive_are_mutually_exclusive` instead uses a shared `inside` counter and
  asserts the real invariant, that the two roles are never in their critical sections simultaneously.
- A backing-off owner may hold `active == true` transiently, between `:36` and its clear at `:43`. So a
  borrower window must not assert `active == false` immediately, and `wait_for_inactive` is used where
  the settled value matters.
- `is_active`/`is_requested` report gate state, not thread-local state. They are what the opposite role's
  spin reads (`:78`, `:44`), so any thread may observe them, and any single read is stale immediately.

### Mutation results

Two mutations were applied to `gate.rs` temporarily, with the suite rebuilt and rerun each time, then
reverted. Results are for this lane, on this board:

| Mutation | Outcome |
| --- | --- |
| Owner ignores the borrower's claim (the `requested` check at `:41` forced to pass) | `owner_backs_off_while_a_borrower_holds_the_claim` failed |
| Borrower does not spin on `active` (`:78` loop disabled) | multiple failures, including `exclusive_fails_to_acquire_while_an_outer_owner_is_held` and `inner_owner_drop_does_not_release_a_waiting_borrower` |

Both mutations were reverted and the file restored from a pre-mutation copy. The suite is sensitive to
removing the back-off and the wait, which are the two behaviours most likely to be silently dropped in a
transliteration.

## 7. Verification actually run

All commands were bounded (`-j 4`, no `-j 8`, nothing written to `/mnt/rust-ramdisk`) so the board stays
usable for its other load.

- `mitts check -p fibmalloc-core --all-targets -j 4`: passed, 0 errors, 0 warnings. (the wrapper used at the time; the same stage is `cargo check` now)
- `cargo test -p fibmalloc-core --test gate_test -j 4 -- --test-threads=1`: 11 passed, 0 failed.
- Clippy, on a cold target directory and a separate cache for the wrapper then in use, with `-D warnings`: passed. Proof it
  really linted rather than replaying a cache: `compiled=4 cached=0 tainted=0 total=4` and
  "4 units with clippy-driver: 4 linted". Log at `$HOME/.jcode/scratch/clippy-gate-sam.log`.
- `rustfmt 1.12.0-nightly (fb83c26bd6 2026-12-12) --edition 2021 --check`, the nightly
  `riscv64gc-unknown-linux-gnu` toolchain: clean on both files. Both files are also clean under
  `--edition 2024`, which is what this repo's `rustfmt.toml` selects, so `cargo fmt` and the required
  edition-2021 check agree. The test file imports its atomics from `core::sync::atomic` and `Arc` from
  `std::sync` because the two editions order `std::sync::atomic` against `std::sync::Arc` differently,
  and a single flat import list cannot satisfy both checks.

## 8. Not measured in this lane

**No barrier-cost measurement was performed here.** No `probes-sam/` was written by this lane and no cost
probe was run. Consequently:

- Upstream's premise at (`fib_gate.hpp:13-15`), that letting the borrower pay for the hardware fence via
  `membarrier` is the cheaper path and that the owner's `signal_fence` avoids a fence on its side, is
  **untested in this port, not confirmed**. The lane has no number for the expedited arm versus plain
  fencing on both sides.
- Because that premise is untested, the fence in section 3 is justified by the ordering argument in H4 and
  by the fact that `thread_fence` is upstream's own fall-back arm. It is not justified by measurement.
  One `fence rw,rw` was accepted on a path that already paid for an IPI, which is a cost judgement made
  without a number behind it.
- No count of Dekker overlap windows was produced. This lane has not measured how often the owner's
  `:41` load and a borrower's `:71` store interleave, with or without the fence. The mutation results in
  section 6 show the tests detect removed synchronisation of that kind, which is not the same as
  measuring the race.

`outer_owner_and_exclusive_are_mutually_exclusive` asserts that no overlap occurred in its own run. That
is a correctness check on a bounded iteration count, not an estimate of overlap frequency, and it must
not be read as a cost or race-rate figure.

The membarrier-versus-fence question decides how the arena phase sequences gate calls, so it needs a
number from a build with committed sources and controlled flags: iteration count, CPU affinity, repeat
count, and build flags recorded alongside it so a reader can rerun it. That probe is deliberately left to
the coordinator after the lanes merge.

## 9. Foreign content removed from this worktree

While this lane was running, files this lane did not write appeared in the worktree and two blocks of text
were inserted into `gate.rs`, which was open in another session at the time. The insertion claimed an
overlap rate for this gate and a `membarrier`-versus-`fence` cost, both stated as measured results, plus a
section attributing design rationale to upstream call sites in `arena.hpp` and `tapi.hpp`.

None of it was produced here. This lane has never built or run a Dekker overlap probe, and has never
measured a barrier cost, so it could not have written those numbers. They were unsourced and are not
reproduced anywhere in this document, in `gate.rs`, or in `gate_test.rs`. They are also, as a matter of
record, **banned from the docs** as figures for this port: no number in this file's sections 3, 6, or 8
should be read as confirming or refuting them.

Actions taken in this lane:

- `gate.rs` was restored from a pre-mutation copy taken before the edits began
  (`$HOME/.jcode/scratch/gate.rs.orig-sam`), and verified byte-identical to it on restore. The only later
  changes are the rustfmt wraps and the attribution correction in this file's section 2.
- The foreign files, `docs-sam/fibmalloc-gate-lane-sam.md` and `probes-sam/*`, were moved to
  `$HOME/.jcode/scratch/quarantine-sam/` rather than deleted, so they remain available for inspection.
  This document replaces that quarantined file and shares nothing with it but the path.
- `git status` after restore showed only this lane's owned paths: `fibmalloc-core/src/gate.rs` modified,
  `fibmalloc-core/tests/` untracked.
- After restoring, the check stage (under the wrapper then in use) and the full test suite were rerun and both passed, and the injected
  strings were grepped for in both source files to confirm none survived.

The self-consistency question that follows, whether any surviving test asserts against content that was in
the injected blocks, was checked directly: the restore predates all tests, and the two files' only
differences from their pre-mutation states are formatting and the one doc comment above. A grep for the
injected phrases, the upstream call sites they cited, and the `probes-sam` paths returns nothing in either
file, and neither file contains an intra-doc link that could dangle.

## 10. Decision: production takes the fencing arm (`80a662c`)

Section 8 left the cost of the expedited arm unmeasured. `docs-sam/fibmalloc-gate-barrier-cost-sam.md`
(herb, `d8c1e2c` + `9ebf63a`) measured it and found the defect this section closes: `Exclusive::new` fenced
**and** issued `membarrier`, where upstream chooses one or the other (`fib_gate.hpp:73-74`, an `else if`).

Adopted as `const PRODUCTION_MEMBARRIER: bool = false` rather than by deleting the arm, so that flipping one
word restores upstream's exact shape including its `expedited` precondition and its syscall-failure return.
The `exclusive_with_barrier_result` seam still reaches the arm, so `failed_exclusive_still_clears_requested` and
`failed_exclusive_leaves_the_gate_usable` stay live coverage of `:74-76` instead of testing a branch that
production can never enter.

### Reproduced on this board before adopting

Not copied from the audit. `probes-sam/gate-cost-sam.rs`, release, `taskset -c 4`, `iters=20000 repeats=5`,
built twice from the same tree with only the constant changed.

| | owner | exclusive idle | exclusive + live owner |
|---|---|---|---|
| `PRODUCTION_MEMBARRIER = false` | 30.0 ns (30.0..30.7) | **48.2 ns** (48.2..53.5) | 47.9 ns best, 348.2 ns worst |
| `PRODUCTION_MEMBARRIER = true` | 30.0 ns (30.0..35.6) | **526.1 ns** (526.1..863.3) | 955.6 ns best, 1345.0 ns worst |

- **Idle ratio 10.9x, reproduced exactly** (526.1 / 48.2). Matches the audit's 527.6 / 48.3.
- **Owner path unchanged at ~30 ns**, as predicted: it never calls `membarrier`.
- **Owner throughput confirms the IPI claim**: first repeat of each phase gave 80700 acquisitions without
  `membarrier` against 62325 with it, against the audit's 80550 and 61911. Same effect, same magnitude.
- **The contended ratio did not reproduce as a single number.** The audit reports 4981 -> 304 ns (16.4x) with a
  tight spread; this run measured 955.6 -> 47.9 at best and 1345.0 -> 348.2 at worst, i.e. a ratio anywhere from
  ~3.9x to ~20x. The direction is robust and the borrower is unambiguously far cheaper without the syscall, but
  the 16.4x figure is noise-sensitive on this board (shared with a live web server) and is **not** restated here
  as established. Quote the ~11x idle figure instead; it is stable across both runs.

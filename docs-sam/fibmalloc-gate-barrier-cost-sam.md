# Gate barrier: cost and sufficiency, measured

> **Adopted, and superseded on the mechanism.** The coordinator accepted the finding and the recommendation. The
> change landed as `PRODUCTION_MEMBARRIER: bool = false` in `gate.rs` (`80a662c`), not as the literal edit in
> `probes-sam/variantA-skip-prod-membarrier.patch`, because that one-liner (`injected_barrier.is_some() &&
> gate.resolve_expedited()`) leaves `unwrap_or_else(private_expedited)` in the source with no reachable caller: the
> `&&` short-circuits past `resolve_expedited()` for a production `None`, and inside the arm the argument is always
> `Some`, so the closure can never run. The syscall call site survives as a lint-suppression artefact that reads as
> live code. The adopted form makes the same arm reachable by flipping one constant, precondition and failure return
> included, so `private_expedited` stays genuinely callable rather than structurally dead. **That patch file no
> longer applies to the merged tree; read it as the audit's proposal, not as a to-do.**
> Decision, adoption rationale, and an independent reproduction of the numbers are in
> `fibmalloc-gate-lane-sam.md` section 10.

Companion to `fibmalloc-gate-lane-sam.md`, which is the port's field/site audit. That document is authoritative on
what each upstream line does; this file only supplies the hardware numbers, because its section 8 explicitly leaves
one question open: "is upstream's premise at `fib_gate.hpp:13-15`, that letting the borrower pay for the hardware
fence via `membarrier` is the cheaper path, ... untested in this port, not confirmed". This file closes that
question with numbers, on the committed source (`5440c95`), on the Milk-V Titan (UltraRISC UR-DP1000, riscv64,
kernel 7.3.8, release profile, `taskset -c 4-7`).

It also reports a result that changes the cost picture: on this board the committed gate is sound **without** the
`membarrier`, and 10.9x cheaper on the borrower path when it is dropped.

## 1. The gate currently synchronises three ways at once

Reading `gate.rs` at `5440c95`, the borrower (`Exclusive::new`, `:388-404`) does all of:

1. `requested.store(true, Release)`
2. if expedited: the `membarrier(PRIVATE_EXPEDITED)` syscall (the IPI broadcast)
3. `fence(SeqCst)` unconditionally
4. spin on `active.load(Acquire)`

and the owner (`Owner::new`, via `owner_barrier` at `:264`) does a `fence(SeqCst)` between its store and its load.

Step 3 makes step 2 redundant for the Dekker pair, and step 2 makes *either* fence individually redundant. Nothing
is wrong with the result, it is correct on every arm. It just pays for the same ordering twice, and the more
expensive of the two is on the cold-but-latency-sensitive borrower path.

## 2. Cost

`probes-sam/gate-cost-sam.rs` (copy it to `fibmalloc-core/tests/`, run `--ignored`; 20k ops x 5 repeats, best of
repeats, spread over 5 repeats given).

| | owner acquire/drop | exclusive, idle gate | exclusive, owner live on another core |
|---|---|---|---|
| **committed** (both fences + `membarrier`) | 29.7 ns | **527.6 ns** (527..975) | **4980.9 ns** (4981..5028) |
| **fences only** (`membarrier` call removed) | 29.8 ns | **48.3 ns** (48.3..48.6) | **304.2 ns** (304..318) |

- borrower, uncontended: **10.9x**
- borrower, contended: **16.4x** (single point estimate; an independent re-run measured a 3.9x-20x range on this
  board and this figure should not be quoted as fixed - see `fibmalloc-gate-lane-sam.md` section 10)
- owner path: unchanged, as expected (it never calls `membarrier`), and it stays ~30 ns.

The contended column has a second reading that matters more than the borrower's own latency. In the same timed
window the *owner* thread completed **61911** acquisitions with `membarrier` against **80550** without it. Keeping
the syscall costs the owner core 23% of its gate throughput, because every borrower IPI interrupts it. The owner
path is the one every allocation takes, so that is the number that reaches the benchmark.

## 3. Which mechanisms are actually load-bearing

Removing any single one of the three looks harmless, so the honest test is combinations. `probes-sam/gate-detect-sam.rs`
runs an owner and a borrower against one gate, counting simultaneous entry with a shared in-section counter, and
joins directly with no bounded-wait coupling, so a result is always "N overlaps observed in 2M rounds".

| variant | overlaps / 2M rounds | sound? |
|---|---|---|
| committed (owner fence + borrower fence + `membarrier`) | 0 | yes |
| drop `membarrier` (both fences kept) | 0 | yes |
| drop owner fence (`membarrier` kept) | 0 | yes |
| drop borrower fence (`membarrier` kept) | 0 | yes |
| `membarrier` only, no fences (upstream's expedited arm) | 0 | yes |
| **owner fence only** (no borrower fence, no `membarrier`) | **2** | **no** |
| **borrower fence only** (no owner fence, no `membarrier`) | **2** | **no** |
| nothing (bare release/acquire) | 267 | **no** |

Three things to take from this:

- **A single-sided Dekker fence is insufficient, observed.** The two "one fence only" rows are the first direct
  hardware confirmation in this investigation that half a pair does not work; every earlier probe only ever showed
  the fully-unfenced case breaking. RVWMA predicts exactly this, and the board agrees. Any future simplification
  that keeps one fence and drops the other would be a real bug.
- **The minimum sound sets are {both fences} or {membarrier}.** Both give 0 overlaps. {both fences} is the cheaper
  of the two by the measurements in section 2.
- **The committed gate is in no danger from dropping `membarrier`**, because it keeps both fences. That row is the
  textbook-correct pair, and it is the 2nd row above.

`membarrier PRIVATE_EXPEDITED` is still correct and it is not what the port is relying on. Its guarantee is wider
than the gate needs: it fences *every other thread in the process*, whereas a two-role handshake only needs
StoreLoad ordering between the two participants. Paying an IPI broadcast for a guarantee the Dekker pair does not
use is the whole cost difference.

## 4. Recommendation, with a patch that is already validated

Take upstream's fallback arm unconditionally: production should not call `membarrier(PRIVATE_EXPEDITED)`, keeping
both `fence(SeqCst)` sites. Correctness then rests on the one-line argument "both sides executed `fence rw,rw`, so
the pair is a closed Dekker", instead of on an inference about another thread's interrupt-return path.

The minimal change is not to delete the syscall, it is to stop *production* from taking that arm while leaving the
test seam intact. `probes-sam/variantA-skip-prod-membarrier.patch` is a one-line diff to `Exclusive::new`:

```diff
-        if gate.resolve_expedited() {
+        if injected_barrier.is_some() && gate.resolve_expedited() {
```

With `injected_barrier == None` (every real caller, via `try_acquire_exclusive`) the `membarrier` arm is skipped
and the code falls straight to the unconditional `fence(SeqCst)`. With `Some(true/false)` (the
`exclusive_with_barrier_result` seam) the arm still runs, so the injected-failure path stays exercisable. The
`private_expedited()` call site survives, so no function becomes dead code.

I applied exactly this to an isolated copy of the committed source and re-ran the whole gate, on this board:

| check | result |
|---|---|
| `cargo test --workspace --all-targets -- --test-threads=1` | 98 unit + 11 integration, **all pass**, none changed |
| `cargo clippy --workspace --all-targets -- -D warnings` (forced recompile) | **clean**, exit 0, no dead-code warning |
| overlap detection, 2M rounds (`gate-detect-sam.rs`) | **0** |
| cost (`gate-cost-sam.rs`) | owner 29.9 ns, exclusive idle **48.4 ns** (was 527.6), exclusive+owner **295 ns** (was 4981), owner still got ~83k ops in the window |

So the earlier draft of this section was wrong to worry that removing the syscall would strand the seam tests: this
form keeps every test valid and recovers the full 10.9x idle / 16.4x contended win at the same time. It is a
strictly better change than deleting the arm.

Two things this patch does *not* do, deliberately left to the coordinator because they are API/editorial rather than
correctness:

- It leaves `Gate::is_expedited()` and the `expedited_state` field in place for upstream field parity, but after
  this change nothing uses that value to pick an ordering strategy. If it is kept, the doc comment on
  `expedited_state` should say the port resolves it but does not take the expedited arm, or a reader will assume a
  live fast path. That is a comment edit to `gate.rs`, which is the coordinator's file, so I did not make it here.
- It does not touch `register_expedited()` (the one-time registration syscall), which still runs on first
  `is_expedited()`. Harmless and unchanged; a later pass could drop it too if the field is retired.

Apply it with `git apply probes-sam/variantA-skip-prod-membarrier.patch` (verified to apply cleanly against
`5440c95`), then update the two doc comments above and rerun the suite. If the coordinator would rather keep the
expedited arm for upstream fidelity, the finding still stands: on this hardware that arm is not a fast path, it is
10.9x slower than plain fencing, and upstream's comment at `fib_gate.hpp:13-15` describes an x86-shaped trade that
does not transfer to RVWMA.

### 4.4 Outcome: adopted, then refined (2026-12-15)

The coordinator applied this patch and then replaced its condition. The merged tree does **not** read
`if injected_barrier.is_some() && gate.resolve_expedited()`; it reads, at `gate.rs:424`:

```rust
if injected_barrier.is_some() || (PRODUCTION_MEMBARRIER && gate.resolve_expedited()) {
```

with `const PRODUCTION_MEMBARRIER: bool = false` (`gate.rs:88`). Same behaviour on the production path, better
provenance: the `&&` form gated the arm off the *injected argument*, so `unwrap_or_else(private_expedited)` had no
reachable caller at all (the short-circuit skips `resolve_expedited()` when the argument is `None`, and inside the
arm the argument is always `Some`). The constant instead keeps upstream's whole shape, precondition and
syscall-failure return included, one word away. `probes-sam/variantA-skip-prod-membarrier.patch` is preserved as
the audit's proposal and no longer applies.

The re-verification in this section (98 unit + 11 integration, clippy exit 0) was correct against `5440c95` at the
time it ran. On merged master the lib count is 102, because the mpsc lane added 4 unit tests.
Decision and an independent reproduction: `fibmalloc-gate-lane-sam.md` section 10.

## 5. Test strength, and the trap I hit

The canonical `fibmalloc-gate-lane-sam.md` mutation table reports two mutations caught. Both were, and they stay
caught. But single-fence removal is much weaker news than that table implies, and section 6 of that document ends up
overclaiming as a result:

- `outer_owner_and_exclusive_are_mutually_exclusive` runs `ROUNDS = 4000`. At that count the fully-naive pair (all
  three mechanisms removed) fails every time, but single-fence removal does not, because the retained `membarrier`
  masks it (verified: `no-owner-fence` and `no-borrower-fence` both pass 3/3 at 4000 rounds, and both show 0
  overlaps even at 2M rounds in the dedicated harness). The genuinely unsound configs are the *one-sided* ones
  (`owner-fence-only`, `borrower-fence-only` from section 3), and those take ~2M rounds to surface a single
  overlap, far beyond the current budget. The committed table's two caught mutations are real, but they are the
  coarse failures (ignoring the claim entirely, disabling a spin); the suite is not sensitive to the subtle
  half-barrier bug class H4 is about.
- Raising `ROUNDS` in place is **not** the fix, and it is a trap I fell into. With the committed source restored
  byte-for-byte (`grep -c MUTANT` = 0), `ROUNDS = 50_000`, `100_000`, and `200_000` all fail, but on
  `assert!(wait_for(&owner_done), "the owner thread never finished")` at `gate_test.rs:333`, never on the overlap
  counter. `wait_for` is capped at `PROGRESS_LIMIT = 200_000` yields, and at the ~5 us/op of section 2 a longer
  body outlives that budget. The two constants are coupled: growing one without the other silently converts an
  overlap detector into a timing test that fails on correct code. That is why `probes-sam/gate-detect-sam.rs` is a
  separate harness with direct joins and no progress budget. If the hammer test is strengthened in place,
  `PROGRESS_LIMIT` has to scale with `ROUNDS`.

`gate.rs` itself is untouched by this commit: section 4 ships a validated patch rather than applying it, because
`gate.rs` and `gate_test.rs` are the coordinator's committed files at `5440c95` and the API consequences
(`is_expedited`, the seam) are theirs to decide.

## 6. Standalone reproduction (no crate, no cargo)

`probes-sam/dekker-sam.rs` shows the same thing without touching `gate.rs`, so the ordering result does not depend
on the port compiling:

```sh
rustc -O --edition 2021 -o /tmp/dekker probes-sam/dekker-sam.rs
for v in A B C D; do /tmp/dekker $v; done
```

| variant | barrier | overlaps / 5M iters | wall |
|---|---|---|---|
| A | none (naive release/acquire) | **3835, 4510, 154, 408** | ~1.1 s |
| B | `fence(SeqCst)` both sides | 0, 0, 0, 0 | ~1.2 s |
| C | owner `fence(SeqCst)`, borrower `membarrier` | 0 | 2.81 s |
| D | owner `asm!("", options(nomem))`, borrower `membarrier` | 0 | 2.75 s |

A is the bug, four independent runs of it listed because a litmus test that fails once is evidence and one that
fails always is noise you stopped noticing. B is what the port does, and it is also the cheapest of the four here,
which is the whole argument of sections 2 to 4. C and D are clean too; their correctness argument runs through the
IPI's effect on *another* thread's instruction stream (D adds a reliance on an empty `asm!` being a compiler
barrier), which is why they are not preferable even when they measure as safe.

`probes-sam/barrier-cost-sam.c` gives the raw per-operation costs behind section 3: on this kernel
`membarrier(PRIVATE_EXPEDITED, 0, 0)` is **252 ns** and `fence rw, rw` after a release store is **6.1 ns**, against
a 0.7 ns volatile-store floor, measured at 1 and 8 worker threads so the IPI cost is not an idle-machine artefact.

## 7. Files in this lane

| file | what it is |
|---|---|
| `probes-sam/dekker-sam.rs` | standalone Dekker litmus, variants A-D |
| `probes-sam/barrier-cost-sam.c` | raw fence vs syscall cost, no crate |
| `probes-sam/gate-cost-sam.rs` | committed-gate cost through the real API (drop into `fibmalloc-core/tests/`, `--ignored`) |
| `probes-sam/gate-detect-sam.rs` | overlap detector for the section 3 matrix (drop into `fibmalloc-core/examples/`) |
| `probes-sam/gate-codegen-sam.rs` | riscv64 codegen check: which orderings emit which fence |
| `probes-sam/gate-size-sam.rs` | `bool` -> `AtomicBool` layout equivalence |
| `probes-sam/variantA-skip-prod-membarrier.patch` | the section 4 change, one line, validated in section 4 |

## 8. Gate shape note

`Owner` publishes a role, it does not exclude a thread: two *different* threads that both call `acquire` while
`requested` is clear both get `outer == true`. Upstream has the same property and depends on the arena for the
invariant (one owner per arena, `arena.hpp:859`; foreign threads enter only as `Exclusive`, through the
`owner != me` test at `tapi.hpp:249`). Nothing in section 2 to 4 changes that, and no measurement here would detect
a second owner thread, so the phase 4 arena still has to enforce uniqueness itself.


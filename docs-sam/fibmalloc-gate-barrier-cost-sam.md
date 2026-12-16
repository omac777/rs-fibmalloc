# Gate barrier: cost and sufficiency, measured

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
- borrower, contended: **16.4x**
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

## 4. Recommendation

Take upstream's fallback arm unconditionally: drop the `private_expedited()` call from `Exclusive::new`, keep both
`fence(SeqCst)` sites. That is 1 line, it makes the gate cheaper on both roles, and its correctness rests on the
one-line argument "both sides executed `fence rw,rw`, so the pair is a closed Dekker", instead of on an inference
about another thread's interrupt-return path.

Two consequences to decide on, since they touch the API rather than the ordering:

- `Gate::is_expedited()` and the `expedited_state` field become observably unused for ordering. Keeping them is
  fine for upstream field parity, but the doc comment must then say the port does not take that arm, or a reader
  will assume the fast path is live.
- `exclusive_with_barrier_result` exists to reach the `membarrier` failure path. If the syscall goes, that seam
  and `failed_exclusive_still_clears_requested` / `failed_exclusive_leaves_the_gate_usable` are testing a branch
  that production no longer enters. Either keep the arm and gate it behind a future arena tuning knob, or retire
  the seam. I would not delete the tests until the coordinator decides, because they are the only coverage of
  upstream's fall-through behaviour.

If the coordinator prefers to keep the expedited arm for upstream fidelity, the finding still stands and should
be recorded: on this hardware that arm is not a fast path. It is 10.9x slower than plain fencing, and upstream's
comment at `fib_gate.hpp:13-15` describes an x86-shaped trade that does not transfer to RVWMA.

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

No change to `gate.rs` is proposed or committed by this file; the code stays as the canonical lane document
describes it. This file reports measurement and a recommendation only.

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

## 8. Gate shape note

`Owner` publishes a role, it does not exclude a thread: two *different* threads that both call `acquire` while
`requested` is clear both get `outer == true`. Upstream has the same property and depends on the arena for the
invariant (one owner per arena, `arena.hpp:859`; foreign threads enter only as `Exclusive`, through the
`owner != me` test at `tapi.hpp:249`). Nothing in section 2 to 4 changes that, and no measurement here would detect
a second owner thread, so the phase 4 arena still has to enforce uniqueness itself.


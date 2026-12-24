# MPSC lane: `mpsc_free.hpp` -> `mpsc.rs`

Phase 4. Coordinator-owned after the assigned worker stalled (see Process notes in
`fibmalloc-rust-port-design-sam.md`), implemented and verified in `phase4-mpsc`, commit `b5a528f`.

## 1. What was ported

`__mpsc_free_queue<N>` (`mpsc_free.hpp:42-160`) and `__mpsc_free_payload` (`:37-40`), which is the arena's
`inbox` field (`arena.hpp:84`). No heap, no `alloc`, no dependency that could allocate: the queue is a fixed
array of cache-line-sized cells, because the crate *is* the allocator and upstream itself warns that pulling
in micron's real queue "would recurse into the allocator" (`mpsc_free.hpp:23`).

## 2. Plain or atomic, field by field

Every width verified from the header rather than from a summary.

| upstream | line | Rust | why |
|---|---|---|---|
| `__cells[].seq` : `atomic_token<usize>` | `:54` | `AtomicUsize` | the tag is the synchronisation, native width |
| `__cells[].payload` : `__mpsc_free_payload` | `:55` | `UnsafeCell<Payload>` | 16 bytes, no lock-free atomic covers it, none needed |
| `__tail` : `atomic_token<u64>` | `:60` | `AtomicU64` in an aligned newtype | producer CAS |
| `__head` : `usize` | `:61` | **plain `usize`** in `UnsafeCell` | single consumer, nothing races with it |

The `__head` decision is the interesting one and it is the one place this port declines the easy answer.
Promoting it to `AtomicUsize` would make `Sync` trivial and let every method be safe. It would also erase the
fact that this queue has exactly one consumer, which is the property the whole design leans on
(`mpsc_free.hpp:85`, "only the consumer moves head and pop acquires the payload"). A plain field that another
thread could reach is undefined behaviour in Rust where C++ merely tolerates it, so the enforcement moves to
the API:

> **A safe method may be called from any thread. An `unsafe` method requires the consumer role.**

`push`, `capacity`, `reserved`, and `Debug` are safe and touch only atomic storage. `ready_at`,
`maybe_nonempty`, `pop`, `drain`, `drain_snapshot`, and `consumed` are `unsafe fn`, because each one reads or
moves `head`. A reader of a call site can therefore apply the rule without knowing the struct: no `unsafe`
block means no role required. That is the invariant made visible, and it is what Phase 3 established as the
house answer for plain cross-thread storage.

## 3. Layout

`#[repr(C)]` on the queue plus `#[repr(align(64))]` newtypes for `Tail` and `Head`, reproducing the three
separate cache lines at `mpsc_free.hpp:58-61`. Two notes:

- `#[repr(align(64))]` on a *field* is not Rust; alignment is a property of a type. The newtypes exist for
  that reason, not decoration.
- `repr(C)` matters here specifically: the offsets in the module doc table are only true if the declared
  order is the memory order, and `repr(Rust)` does not promise that.

Asserted in `mpsc.rs`'s own `#[cfg(test)] mod tests` (`three_fields_three_cache_lines`), because the fields
are private from an integration test on purpose, and because a layout regression degrades performance
silently rather than breaking correctness, so no other test would ever notice.

## 4. Why there is no public probe

Upstream's own test reaches into private state via `friend struct __ins_probe` (`mpsc_free.hpp:47`) to plant
a stale tail and a delayed publish (`tests/fib/queue.cpp:12-22`). Rust has no `friend`, and the tempting
translation is a `pub fn probe()` with `set_head` / `set_tail` / `set_cell_tag`.

That was considered and rejected. A *safe* setter for those indices lets any thread, from safe code, move the
ring into a state no `push`/`pop` sequence can produce, including publishing a payload nobody owns. It throws
away the only thing the plain `head` buys, which is that reaching the consumer's cursor is impossible without
writing down why. The replacement is in-module test access: `stale_tail_loses_even_after_a_full_lap` drives
six real push/pop laps and then asserts directly on the private `tail` that a stale value loses the CAS. Same
conclusion upstream's test reaches, without exporting the loaded weapon.

## 5. Divergences from upstream

1. **`drain_snapshot`'s wait is bounded** (`SPIN_BUDGET = 1 << 26` spins per slot, then return `false`).
   Upstream loops on `pop` forever (`mpsc_free.hpp:143`), so a producer that dies between reservation and
   publication hangs the owner thread permanently. Unreachable under the protocol; the bound exists so a bug
   fails a test instead of wedging a board that is also serving other work.
2. **`spin_backoff` is this port's invention.** `micron::__spin_backoff` is *referenced* at
   `mpsc_free.hpp:29` and `:116` but **the definition is not in this workspace**: there is no micron include
   tree on disk, and that call site is the symbol's only appearance in the vendored source. So the doubling
   shape, the `spin_loop` body, and the 1024 cap are ours and are not attributed to any line range. Only the
   *existence* of some delay between failed CAS attempts is upstream's, and correctness does not depend on the
   schedule.
3. **`Payload` keeps a nullable `ptr`** rather than `Option<NonNull<u8>>`, matching `mpsc_free_payload::ptr`,
   which upstream pushes without narrowing (`arena.hpp:1337`).

## 6. Verification actually observed

All on native riscv64, `rustc 1.102.0-nightly (fb83c26bd 2026-12-12)`,
toolchain `nightly-riscv64gc-unknown-linux-gnu`, `CARGO_TARGET_DIR=$HOME/.jcode/scratch/fibmpsc-sam`,
`-j 4`.

- `mitts check -p fibmalloc-core --all-targets -j 4`: **0 errors, 0 warnings** (under the wrapper then in use; `cargo check` today).
- `cargo test -p fibmalloc-core --lib`: **98 passed, 0 failed** (4 are `mpsc::tests::*`).
- `cargo test -p fibmalloc-core --test mpsc_test -- --test-threads=1`: **11 passed, 0 failed**.
- Contention evidence: the multi-producer run reports `mpsc full-ring retries: 4302`, so the capacity-rejection
  path really was exercised rather than skipped.

### Mutation results, including the ones that got away

Each mutant applied to `mpsc.rs`, full suite run, then reverted via `git checkout`.

| mutant | intended to break | caught? |
|---|---|---|
| M1 pop re-tags `head + 1` instead of `head + CAPACITY` | ABA protection (`:129`) | **yes**, lib test failed |
| M2 remove the `diff > usize::MAX >> 1` full branch | full detection (`:113`) | **yes**, `push` loops forever (test times out rather than failing) |
| M3 pop accepts tag `head` instead of `head + 1` | tag match (`:127`) | **yes**, lib test failed |
| M4 publish `seq` with `Relaxed` instead of `Release` | payload visibility (`:110`) | **no**, 11/11 passed in 0.00 s |
| M5 pop loads `seq` with `Relaxed` instead of `Acquire` | payload visibility (`:126`) | **no**, 11/11 passed in 0.04 s |

**M4 and M5 are genuine gaps and they are not fixable by adding more iterations.** Both mutate ordering
*strength*, not control flow. The miscompile they model needs the compiler or the hardware to reorder a
payload store past a tag store, and the two live in the same 64-byte cell, so on this implementation they
stay in order regardless of the memory order the code asks for. A functional test on one board cannot
falsify a memory-model guarantee, and a test that *did* catch M4 by happening to observe a reordering would
be flaky rather than good.

The consequence, stated plainly for whoever reviews the arena phase: **the `Release`/`Acquire` pair on `seq`
rests on the RISC-V memory model and on the upstream header's own choice of orderings, not on a passing
test.** The tests prove the queue's bookkeeping; they do not and cannot prove its ordering. The audit ledger
(`fibmalloc-phase4-ordering-sam.md`) is the artefact that justifies those two choices.

## 7. What `arena.rs` must do with this

- Foreign threads call `push` only. It is safe, needs no role, and never touches `head`
  (`arena.hpp:1337`).
- Owner-thread reclaim paths call `pop` / `drain` / `ready_at` / `maybe_nonempty` / `drain_snapshot`
  (`arena.hpp:1427`, `:1454`, `:1471`, `:1490`). Each needs an `unsafe` block whose `SAFETY:` line names the
  owner-thread argument. A `// SAFETY: single-threaded` comment there is wrong and will mislead the next
  reader.
- Upstream's `pending` counter is **not** part of this module. It is an arena field (`arena.hpp:85`) counting
  overflow-list entries, incremented with `fetch_add(release)` at `:1376` and decremented at `:1461`. The
  queue's own `reserved()` is a different quantity; do not conflate them. The cross-check in the arena phase
  is `consumed() == reserved()` **and** `pending == 0` after a complete drain.

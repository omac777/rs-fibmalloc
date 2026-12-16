//! The multi-producer / single-consumer free inbox: `__mpsc_free_queue` from `mpsc_free.hpp:42-160`.
//!
//! Phase 4 of the port. This is the queue that lets a thread return memory it did not allocate to the
//! thread that owns it, which is what makes an arena per-thread while `free()` is global. The cell tags are
//! borrowed from the Vyukov bounded MPMC queue (`mpsc_free.hpp:22`), but trimmed: `__head` is not an atomic
//! at all upstream (`mpsc_free.hpp:61`), because in a *single*-consumer queue nothing races with it.
//!
//! Upstream warns that pulling in the real micron queue "would recurse into the allocator"
//! (`mpsc_free.hpp:23`). The same constraint applies harder here: this crate *is* the allocator, so the
//! queue must be a fixed array of cells with no heap, no `alloc`, and no dependency on anything that could
//! allocate.
//!
//! ## Shape, and the widths that carry meaning
//!
//! Three fields, three cache lines, on purpose (`mpsc_free.hpp:58-61`). The struct is `#[repr(C)]` so the
//! declared order *is* the memory order, which upstream relies on and `repr(Rust)` does not promise:
//!
//! | field     | type                  | offset       | who writes it               |
//! |-----------|-----------------------|--------------|-----------------------------|
//! | `cells`   | `[Cell; N]`, align 64 | 0            | producers, then the consumer |
//! | `tail`    | `AtomicU64`, align 64 | `N * 64`     | producers (CAS)             |
//! | `head`    | `usize`, align 64     | `N * 64 + 64`| the consumer only           |
//!
//! The separation is the whole reason the queue scales to many producers: if `tail` shared a line with the
//! cells, every reservation CAS would invalidate the line a publishing producer is writing.
//!
//! The comment at `mpsc_free.hpp:59` ("a stalled producer must lose the compare exchange even after a full
//! turn of the cell tag") is why `tail` is `u64` while `seq` is `usize`: after a full ring turn the cell tag
//! returns to a value a stale producer could still match, but `tail` has not come round, so its CAS fails.
//! That argument needs `tail` to be at least as wide as the tag's wrap period. On riscv64 `usize` is 64 bits
//! so the two widths coincide and the guarantee is slightly redundant here; keeping them exactly as upstream
//! declared them is what makes the argument transfer to a 32-bit target, where `seq` would be 32-bit and
//! `tail` would not.
//!
//! ## The API rule this module follows
//!
//! > A **safe** method may be called from any thread. An **`unsafe`** method requires the *consumer role*.
//!
//! That is the whole contract, and a reader of a call site can apply it without knowing anything about the
//! struct: if the call is not inside `unsafe`, it is thread-safe. `push`, `capacity`, and `reserved` touch
//! only atomic storage and are safe; everything that reads or moves `head` is `unsafe`.
//!
//! ## Why `head` may stay a plain `usize`, and what pays for it
//!
//! Rust's shared-reference model means a queue reachable from several threads is handed out as `&Self`, so a
//! mutation through `&self` needs interior mutability. `AtomicUsize` and a lock are not the only option: the
//! language has `UnsafeCell`, which is exactly the C++ data member, and the aliasing rules that make it
//! sound are the same rules the C++ relies on.
//!
//! The invariant is **consumer-only**: at most one thread at a time calls any `unsafe` method on a given
//! queue, and no other thread reads or writes `head`. Under it every access to `head` is sequenced, because
//! one thread performs them all and the read-modify-write inside [`MpscFreeQueue::pop`] never overlaps
//! another access. Producers touch only `seq` and `tail`, so they cannot observe the plain write; and the
//! cross-thread visibility the queue actually needs is carried by the `seq` acquire/release pair, never by
//! `head`.
//!
//! Making every consumer method `unsafe fn` is how this port keeps that invariant from rotting silently. If
//! `head` were an `AtomicUsize`, a producer thread calling `ready_at` would be legal, invisible, and wrong;
//! as it stands such a call is a compile error, and the `// SAFETY:` comment at the call site is where
//! someone has to say which thread they believe they are.
//!
//! ## The alternative that was considered, and why this port did not take it
//!
//! A stricter spelling exists: keep `head` plain, but gate it behind a runtime claim flag and hand out an
//! `MpscConsumer<'q, N>` token that is `!Sync`, so two threads cannot *simultaneously* hold consumer rights
//! and the compiler enforces it. That is a real improvement in one axis, and it costs three things this port
//! judged too expensive:
//!
//! 1. **A liveness failure mode upstream does not have.** The claim is released by `Drop`. A consumer that is
//!    `mem::forget`ten, or an owner thread torn down without unwinding, leaves the queue permanently
//!    unclaimable. In an allocator that means freed blocks stop being reclaimed, silently, in a system where
//!    the whole point of the queue is to keep them from leaking. Upstream's version degrades to "you raced
//!    and got UB" instead of "the arena is now wedged forever".
//! 2. **An extra field in the consumer's cache line, that upstream does not declare.** The audit's job in the
//!    ordering ledger is to say which storage the port added and why; adding a synchronisation variable to
//!    arbitrate a role that `arena.rs` already establishes by thread ownership is a second source of truth
//!    for the same fact.
//! 3. **The owner check moves into this module.** The arena already knows which thread owns it
//!    (`arena.hpp` reaches `inbox.pop` only from owner-thread reclaim paths at `:1427`, `:1454`, `:1471`,
//!    `:1490`). A per-queue claim cannot verify *that* ownership anyway; it can only verify mutual exclusion,
//!    which is the weaker property and the one the `unsafe` boundary already forces someone to state.
//!
//! So the plain field stays, the `unsafe` boundary stays, and the enforcement is the documented calling
//! discipline plus the tests. If `arena.rs` later shows evidence of multiple consumer threads per arena, the
//! token version becomes worth its cost and this section is the place that decision gets revisited.
//!
//! ## What this module deliberately does not do
//!
//! No `probe()`-style public setter for `head`, `tail`, or a cell tag. A safe setter for those would let any
//! thread from safe code move the ring into a state no `push`/`pop` sequence can produce, which throws away
//! the only thing the plain `head` is buying. Upstream gets equivalent access through
//! `friend struct __ins_probe` (`mpsc_free.hpp:47`) plus a test that reaches into private members; Rust has
//! no `friend`, so the equivalent seam is this module's own `#[cfg(test)]` unit tests, which can see the
//! private fields without any `pub` escape hatch. Tests that need to *fabricate* a stale tag rather than
//! reach a field directly use the public protocol plus `unsafe` at the call site, so the invariant is
//! asserted at least as loudly as upstream asserts it.
//!
//! ## Divergence note on backoff
//!
//! `micron::__spin_backoff` is **not available in this workspace**. It is called at `mpsc_free.hpp:116` and its
//! header is included at `:29` (`<micron/bits/__backoff.hpp>`), but there is no micron include tree on disk —
//! `fibmalloc-upstream-sam/external/` holds only `bbench` — and `grep` over the whole vendored tree finds the
//! symbol nowhere except that one call site. The doubling shape and the cap in the private `spin_backoff` helper are
//! therefore this port's invention,
//! not upstream's, and are not attributed to a line range anywhere in this file. What matters for
//! correctness is only that *some* delay exists between failed CAS attempts; the exact schedule is a
//! performance question, and the correctness argument does not depend on it.

// Per-module, not crate-wide, matching `region.rs:45` and `va.rs:27`: a module with no business being
// unsafe still fails the gate. The allow suppresses the lint only; every block below still carries its own
// `SAFETY:` comment, which is the requirement the review actually checks.
#![allow(
    unsafe_code,
    reason = "the consumer cursor is a plain field, as upstream, and needs UnsafeCell"
)]

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// One entry in an inbox: the address and extent of a block handed off by a freeing thread.
///
/// `__mpsc_free_payload` (`mpsc_free.hpp:37-40`). Upstream pushes whatever `byte *` it holds without
/// narrowing it to a non-null type, so this keeps `Option` out and lets the null pointer stand for "nothing
/// stored", field for field with `mpsc_free_payload`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Payload {
    /// Start of the block. Validity is the caller's problem, as in `mpsc_free_payload::ptr`.
    pub ptr: *mut u8,
    /// Length in bytes, as `mpsc_free_payload::size`.
    pub size: usize,
}

/// The per-slot sequence tag plus the payload behind it (`__cell`, `mpsc_free.hpp:53-56`).
///
/// `seq` is `micron::atomic_token<usize>` at `mpsc_free.hpp:54`, i.e. a native-width atomic, not the
/// fixed-width `u64` that `tail` uses. Each cell occupies a whole cache line so two producers landing on
/// adjacent slots do not false-share.
///
/// `payload` is `UnsafeCell` rather than atomic because it is 16 bytes: no lock-free atomic covers it on
/// riscv64, and it does not need one. It is written exactly once per round, between the producer winning the
/// `tail` CAS and publishing `seq`, and read exactly once, by the consumer after its acquire load on `seq`
/// returned the matching tag. The tag *is* the synchronisation; the payload needs no atomicity of its own.
#[repr(align(64))]
struct Cell {
    seq: AtomicUsize,
    payload: UnsafeCell<Payload>,
}

/// The producer reservation counter, alone on its cache line (`__tail`, `mpsc_free.hpp:60`).
///
/// The newtype exists because alignment is a property of a type, not of a field: `#[repr(align(64))]` on a
/// field is not Rust. Wrapping makes the padding a fact about the type, which `#[repr(C)]` on the queue then
/// lays out in declaration order.
#[repr(align(64))]
struct Tail(AtomicU64);

/// The consumer cursor, alone on its cache line (`__head`, `mpsc_free.hpp:61`).
///
/// Plain `usize`, not an atomic, for the reason in the module docs. `UnsafeCell` is what licenses writing it
/// through `&self`; it does not, on its own, make the write race-free.
#[repr(align(64))]
struct Head(UnsafeCell<usize>);

/// A bounded multi-producer / single-consumer queue of freed blocks.
///
/// `__mpsc_free_queue<N>` (`mpsc_free.hpp:42-160`), with the same ring-index discipline: `tail` and `head`
/// are monotonically increasing counts masked into the array, never reset, so the tag comparison works
/// across wraparound (`mpsc_free.hpp:87`, `mpsc_free.hpp:105`).
///
/// `N` must be a power of two and at least 2, as upstream's `requires` clause states (`mpsc_free.hpp:43`).
/// Rust cannot reject a bad `const usize` at the type level on stable, so the constraint is asserted in
/// [`MpscFreeQueue::new`] instead; a violation panics at the first call rather than silently mis-sizing the
/// mask. The inbox instance upstream actually uses is `__mpsc_free_queue<64>` (`arena.hpp:84`).
#[repr(C)]
pub struct MpscFreeQueue<const N: usize> {
    cells: [Cell; N],
    tail: Tail,
    head: Head,
}

impl<const N: usize> MpscFreeQueue<N> {
    /// `__capacity` (`mpsc_free.hpp:50`).
    pub const CAPACITY: usize = N;
    /// `__mask` (`mpsc_free.hpp:51`).
    const MASK: usize = N - 1;

    /// `__mpsc_free_queue()` (`mpsc_free.hpp:64-69`): tag slot `i` with `i`, both counters at zero.
    #[must_use]
    pub fn new() -> Self {
        assert!(N >= 2, "mpsc inbox needs at least two slots");
        assert!(
            N.is_power_of_two(),
            "mpsc inbox capacity must be a power of two; the index mask depends on it"
        );
        Self {
            cells: core::array::from_fn(|i| Cell {
                seq: AtomicUsize::new(i),
                payload: UnsafeCell::new(Payload { ptr: core::ptr::null_mut(), size: 0 }),
            }),
            tail: Tail(AtomicU64::new(0)),
            head: Head(UnsafeCell::new(0)),
        }
    }

    /// `capacity()` (`mpsc_free.hpp:76-80`).
    #[must_use]
    pub const fn capacity(&self) -> usize {
        Self::CAPACITY
    }

    /// Is the entry `distance` places past the consumer's cursor ready to be taken?
    ///
    /// `ready_at` (`mpsc_free.hpp:82-88`).
    ///
    /// The tag is compared against `pos + 1` because a producer publishes `tail + 1` when it reserves slot
    /// `tail` (`mpsc_free.hpp:110`), so slot tag `t` holds the item whose absolute position was `t - 1`.
    ///
    /// `distance` is added to an unbounded counter, so a large enough value wraps; upstream has the same
    /// behaviour and consequence (`mpsc_free.hpp:86`), and every real caller passes a small lookahead
    /// (`arena.hpp:1471`).
    ///
    /// # Safety
    ///
    /// Requires the consumer role: exactly one thread at a time, and no other thread reading or writing
    /// `head`. This reads `head` non-atomically, so a concurrent `pop` on another thread is a data race on
    /// non-atomic memory, not merely a stale answer.
    #[must_use]
    pub unsafe fn ready_at(&self, distance: usize) -> bool {
        // SAFETY: consumer role held by the contract of this function, so no other thread is writing `head`
        // and this plain read is sequenced with respect to every other access to it.
        let head = unsafe { *self.head.0.get() };
        let pos = head.wrapping_add(distance);
        // Relaxed, matching `mpsc_free.hpp:87`: a probe must not impose ordering the producer paths do not
        // expect, and a false negative only means the caller retries.
        self.cells[pos & Self::MASK].seq.load(Ordering::Relaxed) == pos.wrapping_add(1)
    }

    /// Cheap "is there anything at the cursor" test (`maybe_nonempty`, `mpsc_free.hpp:90-94`).
    ///
    /// This is what an owner thread polls before paying for a real pop (`arena.hpp:1490`).
    ///
    /// # Safety
    ///
    /// Consumer role, as for [`MpscFreeQueue::ready_at`].
    #[must_use]
    pub unsafe fn maybe_nonempty(&self) -> bool {
        // SAFETY: this function's contract is the same requirement as `ready_at`'s, so the role is held.
        unsafe { self.ready_at(0) }
    }

    /// Offer a block to the owning thread. Returns `false` when the inbox is full
    /// (`mpsc_free.hpp:113-114`).
    ///
    /// `push` (`mpsc_free.hpp:96-119`). Safe to call from any number of threads at once: it touches only
    /// `tail` and the cells, both atomic, and never `head`. This is the method a foreign thread reaches from
    /// `arena.hpp:1337`.
    ///
    /// A null `ptr` is stored without complaint, exactly as upstream stores it. The queue has no notion of a
    /// reserved-but-unwritten slot leaking, and no ownership semantics at all: it moves addresses.
    pub fn push(&self, ptr: *mut u8, size: usize) -> bool {
        let mut tail = self.tail.0.load(Ordering::Relaxed);
        let mut backoff = 1u32;
        loop {
            let cell = &self.cells[(tail as usize) & Self::MASK];
            let seq = cell.seq.load(Ordering::Acquire);
            // Unsigned wrap *is* the comparison, as upstream: `diff == 0` means the slot is free for this
            // round, a wrapped-large `diff` means a consumer still owns it (mpsc_free.hpp:105, :113).
            let diff = seq.wrapping_sub(tail as usize);
            if diff == 0 {
                // Relaxed on both sides, matching `mpsc_free.hpp:107`. The reservation carries no data; the
                // payload publish is ordered by the release store on `seq` below, and a failed CAS may be
                // reordered freely because it changed nothing.
                if self
                    .tail
                    .0
                    .compare_exchange_weak(tail, tail + 1, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
                {
                    // SAFETY: the CAS is the claim on this slot for this round of `tail`. No other producer
                    // can select it, because they read the same `tail` and either get a different slot or
                    // lose the CAS; and the consumer only writes a slot's payload after observing
                    // `seq == position + 1`, which is false here until the store below. So this write has
                    // exactly one accessor for the whole duration of the round.
                    unsafe { *cell.payload.get() = Payload { ptr, size } };
                    // The release that makes the payload write visible to a consumer whose acquire load of
                    // the same tag returns `tail + 1` (`mpsc_free.hpp:110`).
                    cell.seq.store((tail + 1) as usize, Ordering::Release);
                    return true;
                }
                // Lost the race. Nothing was written and no tag moved, so the queue is unchanged; fall
                // through to reload `tail` and follow the winner.
            } else if diff > (usize::MAX >> 1) {
                // Negative `diff`, i.e. the slot is still owned by the consumer: the ring is full. Same
                // half-open test as `mpsc_free.hpp:113` (`diff > (~usize{} >> 1)`).
                return false;
            }
            backoff = spin_backoff(backoff);
            tail = self.tail.0.load(Ordering::Relaxed);
        }
    }

    /// Take the next block, or `None` if the cursor has nothing published yet.
    ///
    /// `pop` (`mpsc_free.hpp:121-132`).
    ///
    /// # Safety
    ///
    /// Consumer role: exactly one thread at a time may call this, and it must be the thread the queue's
    /// arena belongs to. `head` is a plain `usize` precisely because this function is its only writer, so
    /// two concurrent pops are a data race on non-atomic memory (undefined behaviour), not merely a double
    /// take.
    ///
    /// The returned [`Payload`] carries a raw address whose validity was promised by whoever pushed it.
    /// Freeing or writing through it is the consumer's responsibility and outside this module; the owner
    /// model in `arena.rs` is what guarantees no other thread still reads that block.
    #[must_use]
    pub unsafe fn pop(&self) -> Option<Payload> {
        // SAFETY: consumer role held by this function's contract, so this plain read of `head` is sequenced
        // with every other access to it.
        let head = unsafe { *self.head.0.get() };
        let cell = &self.cells[head & Self::MASK];
        // Acquire, matching `mpsc_free.hpp:126`: pairs with the producer's release store so the payload
        // write is visible before we read it.
        if cell.seq.load(Ordering::Acquire) != head + 1 {
            return None;
        }
        // SAFETY: the tag matched, so some producer's release store happened-before this acquire load and
        // its payload write is visible and complete. Having matched, this slot belongs to the consumer for
        // this round and no producer writes it until it sees the re-tag below.
        let out = unsafe { *cell.payload.get() };
        // Re-tag for the round that begins `CAPACITY` positions later: the next producer to claim this slot
        // will have `tail == head + N` and will look for `seq == tail`, i.e. `head + N`
        // (`mpsc_free.hpp:129`). Release so the payload read above cannot sink past the hand-back and be
        // reordered against a producer's write.
        cell.seq.store(head + Self::CAPACITY, Ordering::Release);
        // SAFETY: consumer role, same argument as the read. The ordering matters and is upstream's: the
        // re-tag happens *before* the cursor advances, so a producer that reaches this slot late enough to
        // see the new `head` also sees the usable tag, and one that raced ahead of it simply loses its CAS.
        unsafe { *self.head.0.get() = head + 1 };
        Some(out)
    }

    /// Pop everything currently published, in order, calling `f` with each block.
    ///
    /// `drain` (`mpsc_free.hpp:148-159`). Returns the number of blocks handed to `f`, as upstream's `u32`.
    ///
    /// Stops at the first unpublished slot, so it can under-count when a producer has reserved but not yet
    /// published; [`MpscFreeQueue::drain_snapshot`] is the variant that waits.
    ///
    /// # Safety
    ///
    /// Consumer role, as for [`MpscFreeQueue::pop`], which this calls in a loop.
    ///
    /// `f` must not call back into this queue. Re-entering a consumer method mid-loop would read and write
    /// `head` while the outer `pop` is between its steps, breaking the single-accessor argument that makes
    /// the plain field sound, and it would make the returned count meaningless.
    pub unsafe fn drain<F: FnMut(*mut u8, usize)>(&self, mut f: F) -> u32 {
        let mut n = 0u32;
        loop {
            // SAFETY: consumer role held by this function's contract, and `f` is documented not to re-enter,
            // so the role is still uniquely held on each iteration.
            match unsafe { self.pop() } {
                Some(p) => {
                    f(p.ptr, p.size);
                    n += 1;
                }
                None => return n,
            }
        }
    }

    /// Wait for every *reserved* slot to publish, then drain.
    ///
    /// `drain_snapshot` (`mpsc_free.hpp:136-146`). This is the operation the comment at
    /// `mpsc_free.hpp:134-135` exists for: a producer can reserve slot `k` and then be descheduled while a
    /// later producer publishes slot `k + 1`. A plain `drain` stops at the gap and under-counts, which is
    /// dangerous when the caller is about to invalidate or re-grant an address that is still in flight
    /// (`arena.hpp:1427`). So this snapshots `tail` with acquire and then waits for each slot in turn to
    /// fill.
    ///
    /// Returns `false` if it gave up waiting (see below), leaving the remainder in the queue.
    ///
    /// # Safety
    ///
    /// Consumer role, as for [`MpscFreeQueue::pop`], and `f` must not re-enter the queue, as in
    /// [`MpscFreeQueue::drain`].
    ///
    /// **One deliberate divergence.** Upstream loops on `pop` forever (`mpsc_free.hpp:143`), so a producer
    /// that dies between reservation and publication hangs the owner thread permanently. This version gives
    /// up after a large bounded number of spins per slot and returns `false`. Under the protocol that branch
    /// is unreachable, because a reserved slot is always eventually published by the thread that reserved
    /// it; the bound exists so an implementation bug fails a test instead of wedging the board.
    pub unsafe fn drain_snapshot<F: FnMut(*mut u8, usize)>(&self, mut f: F) -> bool {
        // Acquire, matching `mpsc_free.hpp:140`: reservations made before this point must not be missed.
        let end = self.tail.0.load(Ordering::Acquire) as usize;
        let mut budget = Self::SPIN_BUDGET;
        loop {
            // SAFETY: consumer role held by this function's contract; `f` is documented not to re-enter, so
            // no nested access can interleave with these plain reads and writes.
            let head = unsafe { *self.head.0.get() };
            if head >= end {
                return true;
            }
            // SAFETY: as above.
            match unsafe { self.pop() } {
                Some(p) => {
                    f(p.ptr, p.size);
                    budget = Self::SPIN_BUDGET;
                }
                None => {
                    if budget == 0 {
                        return false;
                    }
                    budget -= 1;
                    core::hint::spin_loop();
                }
            }
        }
    }

    /// Spins allowed per outstanding slot before [`MpscFreeQueue::drain_snapshot`] gives up. Far above any
    /// realistic publish latency, low enough that a genuine deadlock reports rather than hangs.
    const SPIN_BUDGET: u32 = 1 << 26;

    /// Number of blocks taken so far. Test and diagnostics only.
    ///
    /// # Safety
    ///
    /// Consumer role: this reads `head`, so it has the same requirement as every other `head` reader.
    #[must_use]
    pub unsafe fn consumed(&self) -> u64 {
        // SAFETY: consumer role held by this function's contract.
        (unsafe { *self.head.0.get() }) as u64
    }

    /// Number of slots ever reserved. Callable from any thread, because `tail` is a real atomic.
    ///
    /// Upstream keeps its own `pending` counter instead (`arena.hpp:85`, bumped at `:1376`, decremented at
    /// `:1461`) because `pending` tracks blocks *awaiting reclaim* and the arena needs that number for its
    /// drain budget; `reserved` here is the queue's own monotone count. The cross-check that matters in
    /// `arena.rs` is that after a complete drain, `consumed() == reserved()` and `pending == 0`.
    #[must_use]
    pub fn reserved(&self) -> u64 {
        self.tail.0.load(Ordering::Relaxed)
    }
}

impl<const N: usize> Default for MpscFreeQueue<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> core::fmt::Debug for MpscFreeQueue<N> {
    /// Debug reports the counters, never the cells: reading every `seq` would claim, in a diagnostic, to
    /// know the state of slots producers may be mid-write on. And because `Debug` is a *safe* method it must
    /// not read `head` either, or `format!("{q:?}")` from a producer thread would be a data race hiding
    /// behind a formatting call.
    fn fmt(&self, fmt: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        fmt.debug_struct("MpscFreeQueue")
            .field("capacity", &Self::CAPACITY)
            .field("reserved", &self.reserved())
            .finish_non_exhaustive()
    }
}

// The queue must be reachable from threads that are not its owner; that is its entire purpose, and upstream
// does exactly that at `arena.hpp:1337`. Every field here is either an atomic or an `UnsafeCell` whose
// access is restricted to one role by the consumer-only invariant in the module docs, which is what makes
// `Sync` legitimate rather than a cast over a data race.
//
// This is spelled out because the reviewer's question is exactly "how is a plain usize shared across threads
// sound", and the honest answer is: the invariant, not the type system. The API shape is the enforcement,
// since every operation that touches `head` is `unsafe fn` and therefore requires a written `SAFETY:`
// justification at each call site.
//
// # Safety
//
// `MpscFreeQueue<N>` is `Sync` provided the consumer-only invariant holds for every instance: at most one
// thread at a time calls `ready_at`, `maybe_nonempty`, `pop`, `drain`, `drain_snapshot`, or `consumed`, and
// no thread other than that one reads or writes `head`. Those are all the `unsafe` methods on this type; the
// safe ones (`push`, `reserved`, `capacity`, `Debug`) touch only atomic storage.
unsafe impl<const N: usize> Sync for MpscFreeQueue<N> {}

/// Exponential backoff for the reservation race.
///
/// Stands in for `micron::__spin_backoff`, referenced at `mpsc_free.hpp:116`. **The upstream definition is
/// not available in this workspace**: there is no micron include tree on disk and that call site is the
/// symbol's only appearance in the vendored source, so the doubling shape, the `spin_loop` body, and the cap
/// below are this port's choice and must not be read as upstream's. No line range is cited for them because
/// there is none to cite.
///
/// What does matter: *some* delay between failed CAS attempts must exist, or N producers reload the same
/// `tail` in lockstep, all target the same slot, and every attempt fails. The schedule is a performance
/// question only; the correctness of `push` does not depend on it.
fn spin_backoff(backoff: u32) -> u32 {
    for _ in 0..backoff {
        core::hint::spin_loop();
    }
    backoff.saturating_mul(2).min(1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The performance argument for this queue is entirely the padding at `mpsc_free.hpp:58-61`, and it
    /// degrades invisibly: if a refactor lets `tail` share a line with the cells, or `head` share one with
    /// `tail`, the queue still returns correct results, just slowly, and nothing else would ever notice. So
    /// the layout is asserted rather than commented. It has to live in this module, because the fields are
    /// private from outside on purpose and there is deliberately no public setter for them.
    #[test]
    fn three_fields_three_cache_lines() {
        const N: usize = 8;
        let q = MpscFreeQueue::<N>::new();
        let base = core::ptr::addr_of!(q).cast::<u8>();
        let cells = core::ptr::addr_of!(q.cells).cast::<u8>();
        let tail = core::ptr::addr_of!(q.tail).cast::<u8>();
        let head = core::ptr::addr_of!(q.head).cast::<u8>();

        assert_eq!(cells, base, "repr(C) must place the cells first");
        assert_eq!(
            tail as usize - cells as usize,
            N * 64,
            "tail must start on the line after the last cell"
        );
        assert_eq!(head as usize - tail as usize, 64, "tail and head must be a line apart");
        assert_eq!(tail as usize % 64, 0, "tail must be line-aligned");
        assert_eq!(head as usize % 64, 0, "head must be line-aligned");
        assert_eq!(
            align_of::<MpscFreeQueue<N>>(),
            64,
            "the queue must be aligned so the first cell starts on a line boundary"
        );
    }

    /// Width fidelity with upstream: `seq` is `atomic_token<usize>` (`mpsc_free.hpp:54`), `__tail` is
    /// `atomic_token<u64>` (`:60`), `__head` is a plain `usize` (`:61`), and the payload is two native words.
    #[test]
    fn field_widths_match_upstream() {
        assert_eq!(size_of::<usize>(), 8, "riscv64 is LP64");
        assert_eq!(size_of::<Payload>(), 16, "ptr + size, no padding");
        assert_eq!(size_of::<Cell>(), 64, "one cell per line");
        assert_eq!(size_of::<Tail>(), 64, "tail padded to its own line");
        assert_eq!(size_of::<Head>(), 64, "head padded to its own line");
        assert_eq!(size_of::<MpscFreeQueue<64>>(), 64 * 66);
    }

    /// The constructor's tag initialisation is the one place an off-by-one silently breaks everything, so it
    /// is checked slot by slot rather than inferred from `push` behaviour.
    #[test]
    fn ctor_tags_are_the_slot_index() {
        let q = MpscFreeQueue::<8>::new();
        for (i, cell) in q.cells.iter().enumerate() {
            assert_eq!(cell.seq.load(Ordering::Relaxed), i, "mpsc_free.hpp:67 stores i, not i + 1");
        }
    }

    /// A stale `tail` must lose the CAS even after the tags have come full circle, which is the property
    /// `mpsc_free.hpp:59` states. Done by hand because the public protocol cannot reach this state: that is
    /// the point of the comment, and the reason there is no `probe()`.
    #[test]
    fn stale_tail_loses_even_after_a_full_lap() {
        let q = MpscFreeQueue::<2>::new();
        // Drive slot 0 through two full laps so its tag wraps back toward a small value.
        for i in 0..6 {
            assert!(q.push(block_ref(i), i));
            // SAFETY: single-threaded unit test, this thread uniquely holds the consumer role.
            unsafe { assert!(q.pop().is_some()) };
        }
        let stale_tail = 0u64;
        let slot = &q.cells[(stale_tail as usize) & MpscFreeQueue::<2>::MASK];
        // Tag is now 6 (three pops of a 2-slot ring). A producer remembering tail 0 computes
        // diff = 6 - 0 = 6, which is neither 0 nor > usize::MAX >> 1, so it neither claims nor reports full:
        // it reloads tail. It cannot publish into a live slot.
        let seq = slot.seq.load(Ordering::Relaxed);
        assert_eq!(seq, 6);
        assert_ne!(seq.wrapping_sub(stale_tail as usize), 0, "stale tail must not claim");
        // And the CAS itself cannot succeed against the real tail, which is 6.
        assert_eq!(q.tail.0.load(Ordering::Relaxed), 6);
        assert!(
            q.tail
                .0
                .compare_exchange(stale_tail, stale_tail + 1, Ordering::Relaxed, Ordering::Relaxed)
                .is_err(),
            "a stalled producer must lose the compare exchange"
        );
    }

    fn block_ref(i: usize) -> *mut u8 {
        // The queue never writes through the pointer, so an address derived from a local is enough here.
        let slot = i * 16;
        static PAD: [u8; 8192] = [0u8; 8192];
        core::ptr::from_ref(&PAD).cast_mut().cast::<u8>().wrapping_add(slot)
    }
}

//! Tests for the `__mpsc_free_queue` port. Phase 4.
//!
//! Every spin/wait here is bounded by a retry count, so a protocol bug fails the test instead of wedging
//! the board. The cache-line layout and width assertions live in `src/mpsc.rs`'s own `#[cfg(test)]` module,
//! because those fields are private from out here on purpose and the module deliberately exports no setter.
//!
//! ## The rule these tests obey
//!
//! Exactly one thread consumes. Producers only ever call `push` and `reserved`. A test that broke that rule
//! would be a data race on the plain `head` field, i.e. undefined behaviour, and would be testing something
//! the port explicitly refuses to support.

use fibmalloc_core::mpsc::MpscFreeQueue;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::vec;

/// Backing store so each payload has a distinct, stable address.
///
/// The queue never writes through `ptr` and neither do these tests: it stores and returns the address as a
/// value, which is why handing out an address into a read-only `static` is sound here.
const SLOT_BYTES: usize = 16;
static BLOCKS: [[u8; SLOT_BYTES]; 256] = [[0u8; SLOT_BYTES]; 256];

fn block(i: usize) -> *mut u8 {
    let slice: &'static [u8; SLOT_BYTES] = &BLOCKS[i % BLOCKS.len()];
    core::ptr::from_ref(slice).cast_mut().cast::<u8>()
}

#[test]
fn new_queue_is_empty() {
    let q = MpscFreeQueue::<64>::new();
    assert_eq!(q.capacity(), 64);
    assert_eq!(MpscFreeQueue::<64>::CAPACITY, 64);
    assert_eq!(q.reserved(), 0);
    // SAFETY: single-threaded test, so this thread uniquely holds the consumer role.
    unsafe {
        assert!(!q.maybe_nonempty(), "tag 0 is not position 0 + 1");
        assert!(!q.ready_at(0));
        assert!(!q.ready_at(1));
        assert_eq!(q.consumed(), 0);
        assert!(q.pop().is_none());
    }
}

#[test]
fn fifo_order_survives_repeated_wraparound() {
    let q = MpscFreeQueue::<4>::new();
    // Sizes equal their push-order number throughout, so "strictly increasing output" is exactly the FIFO
    // property and cannot be tripped by a duplicated value.
    for i in 0..4 {
        assert!(q.push(block(i), i), "push {i} must succeed");
    }
    assert!(!q.push(block(4), 4), "fifth push must report full");
    assert_eq!(q.reserved(), 4);

    // Push and drain alternately so the index crosses the mask many times: a bug in the mask or in the tag
    // comparison then shows up as broken ordering or a stall rather than passing silently.
    let mut seen = vec![];
    let mut next = 4usize;
    let target = 44usize;
    let mut stalls = 0u32;
    while next < target {
        let accepted = q.push(block(next), next);
        // `reserved == next` at the top of each iteration, so a rejection must mean the ring holds exactly
        // CAPACITY outstanding items. Anything else means push refused a slot that was actually free.
        assert!(
            accepted || next - seen.len() == q.capacity(),
            "push rejected with only {} outstanding of {}",
            next - seen.len(),
            q.capacity()
        );
        if accepted {
            next += 1;
            stalls = 0;
        } else {
            stalls += 1;
            assert!(
                stalls < 1024,
                "push stayed refused while a drain made no progress: the consumer stopped early"
            );
        }
        // SAFETY: single-threaded, consumer role holds.
        unsafe {
            while let Some(p) = q.pop() {
                seen.push(p.size);
            }
        }
    }
    // SAFETY: single-threaded consumer.
    unsafe {
        while let Some(p) = q.pop() {
            seen.push(p.size);
        }
    }
    assert_eq!(seen.len(), next, "every push must be seen exactly once");
    assert!(seen.windows(2).all(|w| w[0] < w[1]), "FIFO broken: {seen:?}");
    assert_eq!(q.reserved() as usize, next);
    // SAFETY: single-threaded consumer.
    assert_eq!(unsafe { q.consumed() } as usize, next);
    assert!(next >= 20, "the loop must wrap the 4-slot ring several times");
}

#[test]
fn full_ring_reports_full_and_consumes_no_reservation() {
    let q = MpscFreeQueue::<2>::new();
    assert!(q.push(block(0), 1));
    assert!(q.push(block(1), 2));
    assert!(!q.push(block(2), 3));
    assert_eq!(q.reserved(), 2, "a rejected push must not take a reservation");
    // SAFETY: single-threaded consumer.
    let first = unsafe { q.pop() }.unwrap();
    assert_eq!(first.size, 1);
    assert_eq!(first.ptr, block(0), "the address must round-trip unchanged");
    // One slot free, so the next push lands on the wrapped index (tail 2 -> slot 0) and is accepted.
    assert!(q.push(block(3), 4));
    assert_eq!(q.reserved(), 3);
    // SAFETY: single-threaded consumer.
    unsafe {
        assert_eq!(q.pop().unwrap().size, 2);
        assert_eq!(q.pop().unwrap().size, 4, "wrapped slot must return the new payload");
        assert!(q.pop().is_none());
    }
}

#[test]
fn stale_reservation_cannot_claim_a_live_slot() {
    // The protection `mpsc_free.hpp:59` states. Walk both slots through a full turn of the tag, then check
    // the ring still behaves: a producer that remembers an old `tail` must not overwrite a live payload.
    let q = MpscFreeQueue::<2>::new();
    assert!(q.push(block(0), 10));
    assert!(q.push(block(1), 20));
    // SAFETY: single-threaded consumer.
    unsafe {
        assert_eq!(q.pop().unwrap().size, 10);
        assert_eq!(q.pop().unwrap().size, 20);
    }
    // head == tail == 2 now, slot 0 re-tagged to 2, slot 1 to 3. A producer holding the stale 0 computes
    // diff = seq(0) - 0 = 2, which is neither 0 (claim) nor > usize::MAX >> 1 (full), so it reloads tail
    // instead of writing. It cannot claim slot 0 for round 0 a second time.
    assert_eq!(q.reserved(), 2);
    assert!(q.push(block(2), 30));
    assert!(q.push(block(3), 40));
    assert!(!q.push(block(4), 50));
    // SAFETY: single-threaded consumer.
    let order: std::vec::Vec<usize> = unsafe {
        let mut v = vec![];
        while let Some(p) = q.pop() {
            v.push(p.size);
        }
        v
    };
    assert_eq!(order, vec![30, 40]);
}

#[test]
fn ready_at_only_reports_published_positions() {
    let q = MpscFreeQueue::<8>::new();
    assert!(q.push(block(0), 1));
    // SAFETY: single-threaded consumer.
    unsafe {
        assert!(q.ready_at(0), "position 0 published");
        assert!(!q.ready_at(1), "position 1 not published");
        assert!(q.maybe_nonempty(), "one published block at the cursor makes the inbox non-empty");
    }
    assert!(q.push(block(1), 2));
    // SAFETY: single-threaded consumer.
    unsafe {
        assert!(q.ready_at(1), "position 1 now published");
        assert!(!q.ready_at(2));
        assert!(q.drain_snapshot(|_p, _s| ()));
        assert!(!q.ready_at(0), "nothing outstanding after a full snapshot drain");
    }
}

#[test]
fn drain_counts_match_payload_delivered() {
    let q = MpscFreeQueue::<16>::new();
    for i in 0..10 {
        assert!(q.push(block(i), i + 1));
    }
    let mut drained = 0usize;
    // SAFETY: single-threaded consumer; the closure does not re-enter the queue.
    let n = unsafe { q.drain(|_p, _s| drained += 1) };
    assert_eq!(n, 10);
    assert_eq!(drained, 10);
    // SAFETY: single-threaded consumer.
    let n2 = unsafe { q.drain(|_p, _s| drained += 1) };
    assert_eq!(n2, 0, "a drained queue must yield nothing");
    assert_eq!(q.reserved(), 10);
    // SAFETY: single-threaded consumer.
    assert_eq!(unsafe { q.consumed() }, 10);
}

/// The test this module exists for: many producers, one consumer, no loss and no duplication.
///
/// Values partition by producer, so a sort-and-compare against `0..TOTAL` proves the exact multiset was
/// received, and a per-producer scan proves each producer's own subsequence stayed in order.
#[test]
fn many_producers_one_consumer_no_loss_no_duplicates() {
    const PRODUCERS: usize = 6;
    const PER_PRODUCER: usize = 400;
    const TOTAL: usize = PRODUCERS * PER_PRODUCER;

    let q = MpscFreeQueue::<64>::new();
    let retries = AtomicUsize::new(0);

    std::thread::scope(|s| {
        for p in 0..PRODUCERS {
            let q = &q;
            let retries = &retries;
            s.spawn(move || {
                for k in 0..PER_PRODUCER {
                    // Unique across the whole run, so both loss and duplication are detectable.
                    let v = p * PER_PRODUCER + k;
                    let mut attempts = 0u32;
                    while !q.push(block(v), v) {
                        attempts += 1;
                        retries.fetch_add(1, Ordering::Relaxed);
                        assert!(attempts < 100_000_000, "push never found room for {v}");
                        std::hint::spin_loop();
                    }
                }
            });
        }

        // The single consumer. `q` is Sync, and the only non-atomic field is reached from here alone.
        let mut collected = vec![];
        let mut spins = 0u64;
        while collected.len() < TOTAL {
            // SAFETY: this is the one consumer thread; the producers above only call `push`, which never
            // touches `head`. The closure does not re-enter the queue.
            let more = unsafe { q.drain(|_p, size| collected.push(size)) };
            if more == 0 {
                spins += 1;
                assert!(spins < 400_000_000, "consumer stalled with items still outstanding");
                std::hint::spin_loop();
            } else {
                spins = 0;
            }
        }

        assert_eq!(q.reserved() as usize, TOTAL, "reservations must equal accepted pushes");
        // SAFETY: this thread is still the only consumer; the producers only push.
        assert_eq!(unsafe { q.consumed() } as usize, TOTAL);

        let mut all = collected.clone();
        all.sort_unstable();
        let expected: std::vec::Vec<usize> = (0..TOTAL).collect();
        assert_eq!(all, expected, "{PRODUCERS}-producer run lost or duplicated payloads");

        // Per-producer monotonicity catches an out-of-order delivery that a set comparison would accept.
        for p in 0..PRODUCERS {
            let lo = p * PER_PRODUCER;
            let sub: std::vec::Vec<usize> =
                collected.iter().copied().filter(|v| (lo..lo + PER_PRODUCER).contains(v)).collect();
            assert_eq!(sub.len(), PER_PRODUCER);
            assert!(sub.windows(2).all(|w| w[0] < w[1]), "producer {p} delivered out of order");
        }

        // 6 producers against 64 slots over 2400 pushes must hit the full path; if it never did, this run
        // would be proving less than it appears to.
        let r = retries.load(Ordering::Relaxed);
        println!("mpsc full-ring retries: {r}");
        assert!(r > 0, "the capacity path was never exercised under contention");
    });
}

/// `drain_snapshot` must wait out a producer that reserved a slot but has not published yet
/// (`mpsc_free.hpp:134-135`), which is the whole difference between it and `drain`.
#[test]
fn drain_snapshot_completes_over_gaps() {
    const PRODUCERS: usize = 4;
    const PER_PRODUCER: usize = 250;
    let q = MpscFreeQueue::<16>::new();

    std::thread::scope(|s| {
        for p in 0..PRODUCERS {
            let q = &q;
            s.spawn(move || {
                for k in 0..PER_PRODUCER {
                    let v = p * PER_PRODUCER + k;
                    let mut attempts = 0u32;
                    while !q.push(block(v), v) {
                        attempts += 1;
                        assert!(attempts < 100_000_000, "push never found room");
                        std::hint::spin_loop();
                    }
                }
            });
        }
        let mut total = 0usize;
        let mut rounds = 0u32;
        while total < PRODUCERS * PER_PRODUCER {
            rounds += 1;
            assert!(rounds < 2_000_000, "drain_snapshot never made progress");
            let mut n = 0usize;
            // SAFETY: single consumer thread; the closure does not re-enter the queue.
            let complete = unsafe { q.drain_snapshot(|_p, _s| n += 1) };
            // The bounded spin is documented as unreachable under the protocol, so giving up is a failure
            // here rather than a soft result.
            assert!(complete, "drain_snapshot gave up while producers were live");
            total += n;
        }
        assert_eq!(total, PRODUCERS * PER_PRODUCER);
    });
}

#[test]
fn debug_does_not_expose_the_consumer_cursor() {
    // `Debug` is a safe method, so it must not read `head`. If someone adds it later, the type loses the
    // property that any call outside `unsafe` is thread-safe.
    let q = MpscFreeQueue::<8>::new();
    assert!(q.push(block(0), 7));
    let text = format!("{q:?}");
    assert!(text.contains("capacity: 8"), "{text}");
    assert!(text.contains("reserved: 1"), "{text}");
    assert!(!text.contains("head"), "Debug must not expose the cursor: {text}");
}

#[test]
fn smallest_legal_ring_is_two() {
    // `mpsc_free.hpp:43` requires N >= 2. With N == 1 the mask is 0, so every index collapses to slot 0 and
    // full becomes indistinguishable from empty.
    let q = MpscFreeQueue::<2>::new();
    assert!(q.push(block(0), 1));
    assert!(q.push(block(1), 2));
    assert!(!q.push(block(2), 3));
    // The one-slot ring is the illegal shape the constructor bound exists for. With N == 1 the
    // mask is 0 and full is indistinguishable from empty; `new` must refuse it before any push can
    // use it. Measured directly rather than inferred from the N == 2 shape.
    let one_slot = std::panic::catch_unwind(|| MpscFreeQueue::<1>::new());
    assert!(one_slot.is_err(), "a one-slot ring must be rejected at construction");
    // SAFETY: single-threaded consumer.
    unsafe {
        assert_eq!(q.drain(|_p, _s| ()), 2);
        assert!(!q.maybe_nonempty());
    }
}

// The witnesses below exist for the mutation round in the tools crate
// (`fibmalloc-sam-tools/src/mutate_rounds_mpsc.rs`). The queue has no caller in the library yet, so a
// runtime kill is the only evidence a battery can give for this code, and each edit named there needs one
// deterministic witness here. Positive behaviour was already covered above; these pin the properties a
// one-line edit can break while every earlier assertion still holds.

/// Push a block from a second thread and report the answer `push` gave, or `None` if it never returned.
///
/// `push` does not wait for room: it either wins its reservation or returns `false` immediately, so a foreign
/// push is an ordinary call whose only interesting failure is not answering at all. That is what `None` means
/// here, and it is a mutant outcome (a reservation CAS that cannot advance its value spins forever), not a
/// scheduling delay, which is why the wait is bounded and every caller asserts on the result rather than
/// sleeping on it.
///
/// The address is built inside the thread, not passed in: `*mut u8` is not `Send`, which is the same fact that
/// keeps the queue's payload type from being one, and `block` only indexes a `static`.
#[rustfmt::skip]
fn push_from_other_thread<const N: usize>(q: &MpscFreeQueue<N>, idx: usize, ran: &AtomicUsize) -> Option<bool> {
    let (tx, rx) = std::sync::mpsc::channel::<bool>();
    std::thread::scope(|s| {
        s.spawn(move || {
            ran.fetch_add(1, Ordering::Relaxed);
            let _ = tx.send(q.push(block(idx), idx * 10));
        });
        rx.recv_timeout(std::time::Duration::from_secs(10)).ok()
    })
}

#[test]
fn a_foreign_push_claims_the_slot_a_full_lap_wraps_to() {
    // `push` decides a slot is free by comparing its tag against the *absolute* `tail`, and after a lap the
    // reclaimed tag is `old_head + N` while `tail` has grown by exactly `N`, so the two agree only if the
    // re-tag and the probe use the same offset. Off by one anywhere in that pair and a foreign push into a
    // slot the owner has already reclaimed either refuses (losing the block) or writes over a live payload.
    // The cross-thread call is what makes the refusal the interesting outcome rather than a local quirk.
    let q = MpscFreeQueue::<4>::new();
    for i in 0..4 {
        assert!(q.push(block(i), i * 10 + 1), "push {i}");
    }
    // A full lap: every slot is handed back with its next-round tag, `head` and `tail` both sit at 4, and the
    // ring reads as full again because position 8 is what slot 0's tag will match.
    // SAFETY: single-threaded consumer.
    assert_eq!(unsafe { q.drain(|_p, _s| ()) }, 4);
    assert_eq!(q.reserved(), 4);
    // Refilling to within one slot of full, so the foreign push lands on a slot index that wrapped past the
    // end of the array (positions 6 and 7 use slots 2 and 3 after two pops moved `head` to 4).
    assert!(q.push(block(4), 40));
    assert!(q.push(block(5), 50));
    // SAFETY: single-threaded consumer.
    assert_eq!(unsafe { q.drain(|_p, _s| ()) }, 2, "made room for two");
    assert_eq!(q.reserved(), 6, "head 4, tail 6: two free slots");
    // Positions 6 and 7 claim slots 2 and 3, i.e. the wrap, and both come from the other thread.
    let ran = AtomicUsize::new(0);
    assert_eq!(
        push_from_other_thread(&q, 6, &ran),
        Some(true),
        "a wrapped foreign claim must be accepted"
    );
    assert_eq!(
        push_from_other_thread(&q, 7, &ran),
        Some(true),
        "the second wrapped claim must be accepted too"
    );
    assert_eq!(
        ran.load(Ordering::Relaxed),
        2,
        "each foreign push must have run on the spawned thread, not the caller's"
    );
    assert_eq!(q.reserved(), 8);
    // SAFETY: single-threaded consumer; both producers have finished.
    let sizes = unsafe {
        let mut v = vec![];
        q.drain(|_p, s| v.push(s));
        v
    };
    assert_eq!(
        sizes,
        vec![60, 70],
        "the wrapped slots must deliver their own payloads in reservation order"
    );
    // SAFETY: single-threaded consumer.
    assert_eq!(unsafe { q.consumed() }, 8, "every reservation was handed out");
}

#[test]
fn a_push_onto_a_full_ring_refuses_without_reserving_and_the_owner_can_drain() {
    // The other half of the full test: a refusal must not consume a reservation, and must not move any tag,
    // or the ring stalls for the owner afterwards. Reaching it from a second thread also proves `push` is
    // callable from anywhere while `drain` is not.
    let q = MpscFreeQueue::<2>::new();
    assert!(q.push(block(0), 1));
    let ran = AtomicUsize::new(0);
    let accepted = push_from_other_thread(&q, 1, &ran);
    assert_eq!(accepted, Some(true), "one slot was free");
    assert_eq!(q.reserved(), 2);
    let refused = push_from_other_thread(&q, 2, &ran);
    assert_eq!(refused, Some(false), "a full ring must refuse");
    assert_eq!(ran.load(Ordering::Relaxed), 2, "both pushes ran on the spawned thread");
    assert_eq!(q.reserved(), 2, "a refused push must not take a reservation");
    // The refusal must have left the tags alone: two pops and nothing more.
    // SAFETY: single-threaded consumer; the producers have finished.
    let sizes = unsafe {
        let mut v = vec![];
        q.drain(|_p, s| v.push(s));
        v
    };
    assert_eq!(sizes, vec![1, 10], "the accepted foreign block must be the second one out");
    // SAFETY: single-threaded consumer.
    assert_eq!(unsafe { q.consumed() }, 2);
    assert!(q.push(block(3), 4), "space must be usable after the drain");
}

#[test]
fn drain_and_probe_agree_exactly_at_the_published_tail() {
    // The reclaim guard in `pop` compares the slot's own tag against `head + 1`. Compare it against anything
    // else, or drop it, and a drain hands back a payload nobody wrote, which is what the owner would then
    // double-free. This pins the agreement between the three consumer reads of the cursor: a drain, a probe,
    // and a snapshot must all stop at the same place and count the same thing.
    //
    // A genuinely *reserved but unpublished* slot is not reachable from one thread - `push` either publishes
    // or returns, so a gap only exists while another producer is mid-call. The witnesses that need that state
    // are the contended ones below and in `many_producers_one_consumer_no_loss_no_duplicates`; the gap case
    // `drain_snapshot` was written for is registered as a coverage limit in the mutation round, not claimed here.
    let q = MpscFreeQueue::<8>::new();
    for i in 0..3 {
        assert!(q.push(block(i), i * 10));
    }
    // SAFETY: single-threaded consumer; nothing else touches `head`.
    unsafe {
        assert_eq!(q.pop().unwrap().size, 0);
        assert_eq!(q.pop().unwrap().size, 10);
        // One published item is left and three reservations have been taken, so a drain must deliver exactly
        // the one and stop, not walk past the published prefix into the ring's empty slots.
        assert_eq!(q.drain(|_p, _s| ()), 1, "the published tail must be delivered");
        assert_eq!(q.consumed(), 3, "the cursor moved once per delivered block only");
        // And the probe must agree with the drain, or an owner polling before a reclaim mis-budgets.
        assert!(!q.maybe_nonempty(), "nothing published at the cursor");
        assert!(!q.ready_at(0));
        assert!(
            q.drain_snapshot(|_p, _s| ()),
            "a snapshot over an empty published tail must report complete, not give up"
        );
        assert_eq!(q.consumed(), 3, "the snapshot must not take anything it did not publish");
    }
}

#[test]
fn capacity_larger_than_the_inbox_instance_works() {
    // The inbox upstream instantiates is `__mpsc_free_queue<64>` (`arena.hpp:84`); check a bigger one too so
    // the const generic is not accidentally pinned to one size.
    let q = MpscFreeQueue::<128>::new();
    for i in 0..128 {
        assert!(q.push(block(i), i));
    }
    assert!(!q.push(block(0), 0));
    // SAFETY: single-threaded consumer.
    let n = unsafe { q.drain(|_p, _s| ()) };
    assert_eq!(n, 128);
    assert!(q.push(block(7), 7), "space must be reusable after a full drain");
}

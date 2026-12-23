//! Tests for the `fib_runs.hpp` port.
//!
//! Split by what they can prove without a live address map. The class table, run arithmetic, and magazine
//! transitions are all self-contained and get exhaustive or boundary coverage. Anything needing real memory
//! behind a run's `address` is either faked with an offset-only `Run` (which is enough, because `index` and
//! `take` only do arithmetic on it) or left to the phase-4 arena tests, which is stated rather than worked
//! around.

use super::*;
use crate::config::{FIB_DIAGNOSTIC, FIB_GUARD, FIB_UNIT, FIB_UNITS, SHEET_ALIGN};
use core::ptr::NonNull;
use core::sync::atomic::Ordering;

// ---------------------------------------------------------------------------
// The class table
// ---------------------------------------------------------------------------

/// 128 buckets covering requests of 32 through 4096 bytes, which is `__fib_class_small / __fib_unit`.
#[test]
fn the_table_covers_every_class_and_has_25_distinct_capacities() {
    assert_eq!(CLASSES_BY_SIZE.len(), CLASS_TABLE_ENTRIES);
    assert_eq!(CLASS_MAGAZINES, 25);
    assert_eq!(class_count(), 25);
}

/// The exact capacity sequence upstream produces: every multiple of 32 up to 512, then the nine fixed medium
/// sizes. Asserted as a list because a property test would not catch a single wrong entry, and one wrong entry
/// silently moves every later magazine index.
#[test]
fn capacities_are_multiples_then_the_nine_medium_sizes() {
    let caps: Vec<usize> = CLASSES_BY_SIZE.iter().map(|e| e.cls as usize).collect();
    let mut want: Vec<usize> = (1..=16).collect();
    want.extend([18usize, 24, 32, 40, 48, 64, 80, 96, 128]);
    assert_eq!(caps.len(), CLASS_TABLE_ENTRIES);
    // Distinct, because consecutive entries share a capacity whenever the rounding collapsed two buckets.
    // Comparing the deduplicated sequence instead of every entry keeps this honest about the rounding.
    let mut seen = Vec::new();
    for c in &caps {
        if seen.last() != Some(c) {
            seen.push(*c);
        }
    }
    assert_eq!(seen, want, "distinct capacity sequence differs from upstream");
}

#[test]
fn magazine_indices_are_dense_monotonic_and_start_at_zero() {
    let mut prev = 0u8;
    assert_eq!(CLASSES_BY_SIZE[0].magazine, 0);
    for e in CLASSES_BY_SIZE.iter() {
        assert!(e.magazine >= prev, "magazine index went backwards");
        assert!(e.magazine < CLASS_MAGAZINES as u8);
        assert!(e.cls >= 1 && e.cls <= 128);
        prev = e.magazine;
    }
    assert_eq!(prev, CLASS_MAGAZINES as u8 - 1, "last entry must reach the last magazine");
    // Dense: every index in 0..count actually appears, so no magazine slot is unreachable.
    let mut hits = [false; CLASS_MAGAZINES];
    for e in CLASSES_BY_SIZE.iter() {
        hits[usize::from(e.magazine)] = true;
    }
    assert!(hits.iter().all(|h| *h));
}

/// The two-phase rounding, at the boundary where it changes behaviour.
#[test]
fn the_512_byte_boundary_jumps_to_576() {
    // 512 bytes is bucket index 15.
    assert_eq!(CLASSES_BY_SIZE[15].cls, 16);
    assert_eq!(class_bytes(CLASSES_BY_SIZE[15].cls), 512);
    // 544 is bucket 16, and upstream gives it 576 rather than 544. The class number is not the bucket plus one.
    assert_eq!(CLASSES_BY_SIZE[16].cls, 18);
    assert_eq!(class_bytes(CLASSES_BY_SIZE[16].cls), 576);
    assert_eq!(CLASSES_BY_SIZE[16].magazine, 16);
    // 4096 is the last bucket and the largest capacity.
    assert_eq!(CLASSES_BY_SIZE[127].cls, 128);
    assert_eq!(class_bytes(CLASSES_BY_SIZE[127].cls), 4096);
    assert_eq!(CLASSES_BY_SIZE[127].magazine, 24);
}

/// Upstream's first `static_assert`, re-checked at runtime over *every* byte size rather than only the 32-byte
/// multiples the C++ loop visits. A stronger version of the same claim, because a size between buckets reuses
/// the previous slot and is therefore subject to the same interval.
#[test]
fn reuse_interval_holds_for_every_sub_page_size() {
    let t = classes_by_size();
    for n in 1..FIB_UNIT {
        let cls = t[(n - 1) / 32].cls as usize;
        assert!(cls * 32 >= n, "{n} bytes would be granted {cls}x32, which is too small");
        assert!(
            cls * 32 - n <= n / 2 + 31,
            "{n} bytes wastes {} bytes, beyond half the request plus 31",
            cls * 32 - n
        );
    }
}

/// The tier boundaries, including the one that is easy to get backwards.
#[test]
fn tiers_use_asymmetric_comparisons() {
    assert_eq!(tier(32), 0);
    assert_eq!(tier(CLASS_SMALL), 0);
    assert_eq!(tier(CLASS_SMALL + 1), 1);
    // `< medium`, so the medium boundary itself is *not* tier 1.
    assert_eq!(tier(CLASS_MEDIUM - 1), 1);
    assert_eq!(tier(CLASS_MEDIUM), 2);
    // `<= large`, so 32768 is still tier 2 and the next byte is tier 3.
    assert_eq!(tier(CLASS_LARGE), 2);
    assert_eq!(tier(CLASS_LARGE + 1), 3);
    assert_eq!(tier(CLASS_HUGE), 3);
    assert_eq!(tier(CLASS_HUGE + 1), 4);
    assert_eq!(tier(usize::MAX), 4);
}

/// The erased config-dependent members. If redzones or scrubbing are ever enabled these stop being true, and
/// that is the point of asserting them: the model is tied to the profile it was derived from.
///
/// Both `put` methods are called here as well as both `get` methods. Coverage counts an entry only when it is
/// entered, and `Claims::put` had no caller anywhere in the repository: its own definition was the single
/// occurrence, so the getter being exercised said nothing about the setter being reachable. The pair is asserted
/// together because that is the claim worth pinning - on a zero-sized type a `put` cannot record a size, so a
/// later `get` still reads 0. If a future profile gives these members storage, this is the assertion that has to
/// change, which is the failure mode that makes it worth having.
#[test]
fn lengths_and_claims_are_empty_in_this_profile() {
    assert_eq!(size_of::<Lengths>(), 0);
    assert_eq!(size_of::<Claims>(), 0);
    let mut l = Lengths;
    assert_eq!(l.get(7, 96), 96, "without redzones capacity is the length");
    l.put(7, 96);
    assert_eq!(l.get(7, 96), 96, "a put cannot shorten the capacity a zero-sized Lengths reports");
    let mut c = Claims;
    assert_eq!(c.get(0), 0);
    c.put(0, 4096);
    assert_eq!(c.get(0), 0, "a zero-sized Claims cannot hold the 4096 it was told to claim");
}

// ---------------------------------------------------------------------------
// Run arithmetic
// ---------------------------------------------------------------------------

/// A run carrying only what slot arithmetic reads, in a `Box` so the run itself stays put. `address` is the
/// backing allocation's base, because [`Run::index`] subtracts it: leaving it null would make every distance
/// an absolute address and the test would pass or fail for the wrong reason.
fn run_at(slots: u16, stride: usize, address: *mut u8) -> Box<Run> {
    let mut r = Box::new(Run::new());
    r.slots = slots;
    r.stride = stride as u16;
    r.reciprocal = reciprocal_for(stride);
    r.address = address;
    r
}

/// `Run::set` needs the liveness byte written without going through the window accounting, which only makes
/// sense for a run whose `trim` flag is deliberately clear.
fn mark_live(r: &mut Run, slot: usize) {
    r.live[slot].store(1, Ordering::Relaxed);
}

/// `allowed` keeps signed arithmetic for a reason. With `usize`, word 2 of a 100-slot run computes
/// `100 - 128`, wraps to a huge value, passes the `>= 64` test, and hands out a mask for slots that do not
/// exist.
#[test]
fn allowed_masks_the_tail_and_zeroes_beyond_the_end() {
    let r = run_at(100, 64, core::ptr::null_mut());
    assert_eq!(r.allowed(0), u64::MAX);
    assert_eq!(r.allowed(1), (1u64 << 36) - 1);
    assert_eq!(r.allowed(2), 0, "word 2 has no slots and must not get a mask");
    assert_eq!(r.allowed(9), 0);

    let full = run_at(128, 64, core::ptr::null_mut());
    assert_eq!(full.allowed(0), u64::MAX);
    assert_eq!(full.allowed(1), u64::MAX);

    let one = run_at(1, 64, core::ptr::null_mut());
    assert_eq!(one.allowed(0), 1);
    assert_eq!(one.allowed(1), 0);

    let empty = run_at(0, 64, core::ptr::null_mut());
    assert_eq!(empty.allowed(0), 0);
}

/// The division-free index must agree with the obvious division for every real slot and reject everything that
/// is not a slot start. The slots really are laid out at `stride` apart inside the backing allocation, so the
/// addresses are not invented.
#[test]
fn index_finds_every_slot_and_rejects_the_gaps() {
    const SLOTS: u16 = 40;
    for &cls in &[16u8, 24, 64, 128] {
        let stride = stride_for(cls);
        let mut backing = vec![0u8; usize::from(SLOTS) * stride];
        let base = backing.as_mut_ptr();
        let r = run_at(SLOTS, stride, base);

        for k in 0..usize::from(SLOTS) {
            let p = unsafe { base.add(k * stride) };
            assert_eq!(r.index(p), k as i32, "slot {k} at stride {stride} (class {cls})");
        }
        // Interior bytes are not slot starts, and neither is one past the end.
        for k in 0..usize::from(SLOTS) {
            for off in [1usize, 32, stride - 1] {
                if off >= stride {
                    continue;
                }
                let p = unsafe { base.add(k * stride + off) };
                assert_eq!(r.index(p), -1, "byte {off} inside slot {k} is not a slot start");
            }
        }
        assert_eq!(r.index(unsafe { base.add(usize::from(SLOTS) * stride) }), -1);
    }
}

/// A pointer *below* a run's first slot address must be rejected, not panic. Upstream computes
/// `usize d = uintptr_t(p) - uintptr_t(address)` ([runs_test-index-finds-every-slot-a-1]), so a below-address `p` wraps to a huge
/// offset and the exact-offset test fails; the answer is -1. The port originally wrote that as a plain `-`,
/// which panics on the same input in a debug build. Reachability through `extent` depends on `FIB_HEAD` being
/// nonzero (see the deviation note on [`Run::index`]); these fixtures set `address` directly, so they pin the
/// semantics regardless of profile. Measured before the fix: `index(base-1)`, `(base-32)` and `(base-4096)`
/// each panicked with "attempt to subtract with overflow" on the offset computation.
#[test]
fn index_below_the_run_address_is_minus_one_not_a_panic() {
    const SLOTS: u16 = 40;
    for &cls in &[16u8, 64, 128] {
        let stride = stride_for(cls);
        let mut backing = vec![0u8; usize::from(SLOTS) * stride];
        let base = backing.as_mut_ptr();
        let r = run_at(SLOTS, stride, base);
        for delta in [1usize, 2, 32, stride, 4096] {
            // `wrapping_sub` is a safe method on pointers; the deliberate choice, not an in-bounds
            // requirement. A pointer one below the allocation is not in bounds of any real object, and
            // `index` never dereferences, it only takes the difference.
            let p = base.wrapping_sub(delta);
            assert_eq!(
                r.index(p),
                -1,
                "{cls}-byte class: base-{delta} is below slot 0, so not a slot"
            );
        }
    }
}

/// A whole-grant run has `stride == 0` and therefore `reciprocal == 0`. Only the base address matches slot 0,
/// which is correct, but correct by coincidence rather than by construction. Pinned so the coincidence cannot
/// silently become a dependency.
#[test]
fn a_zero_stride_run_matches_only_its_base_address() {
    let base = 0x8000usize as *mut u8;
    let r = run_at(1, 0, base);
    assert_eq!(r.reciprocal, 0);
    assert_eq!(r.index(base), 0);
    assert_eq!(r.index(unsafe { base.add(32) }), -1);
    assert_eq!(r.index(unsafe { base.add(1) }), -1);
}

#[test]
#[allow(
    clippy::manual_div_ceil,
    reason = "re-derives the values in upstream's raw (x + d - 1) / d spelling on purpose; with div_ceil the \
              comparison would check the implementation against itself"
)]
fn stride_and_reciprocal_match_the_arena_formula() {
    // Re-derived independently rather than by calling the function, so a wrong formula cannot validate itself.
    for cls in 1..=128u8 {
        let capacity = usize::from(cls) * 32;
        let want = (capacity + FIB_HEAD + FIB_RZ + 31) / 32 * 32;
        let stride = stride_for(cls);
        assert_eq!(stride, want, "stride for class {cls}");
        assert_eq!(stride % 32, 0, "strides stay 32-byte aligned");
        assert!(stride >= capacity + FIB_HEAD, "a stride must hold the grant and its header");
        let units = stride / 32;
        assert!(units >= 1);
        assert_eq!(reciprocal_for(stride), ((65536 + units - 1) / units) as u32);
        // The reciprocal is a multiplier applied to a 32-byte-quantised distance, so it has to fit u32 the way
        // upstream's `u32(stride / 32)` assumes.
        assert!(stride / 32 <= u32::MAX as usize);
    }
    assert_eq!(reciprocal_for(0), 0, "a zero stride must not divide by zero");
    // FIB_HEAD is the diagnostic-plus-redzone header, which is 0 for this profile. Asserted so the stride
    // numbers below are tied to the profile rather than to an accident.
    assert_eq!(FIB_HEAD, FIB_DIAGNOSTIC + FIB_RZ);
}

/// `set` stores liveness, only touches the window's counter when `trim` is set, and reports emptiness on the
/// transition to zero. Every branch is covered because the early return is easy to lose.
#[test]
fn set_updates_liveness_and_counts_only_when_trim_is_enabled() {
    let window = Box::new(Window::new());
    let mut r = Run::new();

    r.trim = false;
    assert!(!r.set(3, true, &window), "trim off means no emptiness report");
    assert!(r.has(3));
    assert_eq!(window.live_objects.load(Ordering::Relaxed), 0, "trim off means no accounting");

    r.trim = true;
    assert!(!r.set(4, true, &window));
    assert_eq!(window.live_objects.load(Ordering::Relaxed), 1);
    // A second live slot: clearing the first must not report empty.
    assert!(!r.set(5, true, &window));
    assert_eq!(window.live_objects.load(Ordering::Relaxed), 2);
    assert!(!r.set(4, false, &window), "one object still live");
    assert_eq!(window.live_objects.load(Ordering::Relaxed), 1);
    // Dropping the last one is the only case that returns true.
    assert!(r.set(5, false, &window));
    assert_eq!(window.live_objects.load(Ordering::Relaxed), 0);
    assert!(!r.has(5));
}

#[test]
fn live_bytes_are_per_slot_and_independent() {
    let mut r = Run::new();
    assert!(!r.has(0));
    mark_live(&mut r, 0);
    assert!(r.has(0));
    assert!(!r.has(1), "setting one slot must not disturb its neighbour");
    assert!(!r.has(RUN_SLOTS - 1));
    // `has` is a non-zero test, not an equality test, so any liveness value reads back as live.
    r.live[2].store(0x80, Ordering::Relaxed);
    assert!(r.has(2));
}

// ---------------------------------------------------------------------------
// Magazine, non-batch form (the shipped one)
// ---------------------------------------------------------------------------

/// Two runs the magazine can point at. The stack form never dereferences them; the batch form does, in `take`
/// and `evict`, so those tests set up real backing separately.
struct Fixture {
    a: Run,
    b: Run,
}

#[test]
fn a_new_stack_magazine_is_empty_and_holds_the_full_depth() {
    let m = StackMagazine::new();
    assert!(m.empty());
    assert_eq!(m.count, 0);
    assert_eq!(m.slots.len(), MAGAZINE_DEPTH);
}

#[test]
fn stack_put_and_take_are_lifo_and_refuse_when_full() {
    let f = Fixture { a: Run::new(), b: Run::new() };
    let mut m = StackMagazine::new();
    for i in 0..MAGAZINE_DEPTH {
        assert!(m.put(i as *mut u8, &f.a, i), "depth {i} should be accepted");
    }
    assert!(!m.empty());
    assert!(
        !m.put(core::ptr::null_mut(), &f.a, MAGAZINE_DEPTH),
        "put {} must be refused",
        MAGAZINE_DEPTH + 1
    );
    for i in (0..MAGAZINE_DEPTH).rev() {
        let s = m.take();
        assert_eq!(s.slot, i, "LIFO order");
        assert_eq!(s.ptr, i as *mut u8);
        assert!(core::ptr::eq(s.run.as_ptr(), core::ptr::from_ref(&f.a).cast_mut()));
    }
    assert!(m.empty());
    // Refilling after draining works, so `count` reached zero rather than underflowing.
    assert!(m.put(core::ptr::null_mut(), &f.b, 2));
    assert_eq!(m.take().slot, 2);
    assert!(m.empty());
}

/// `refill` on the stack form hands the word back and caches nothing. That is the behaviour gap between the two
/// specialisations: the batch form takes ownership of the same word instead.
#[test]
fn stack_refill_only_returns_the_word() {
    let mut r = Box::new(Run::new());
    let mut m = StackMagazine::new();
    m.refill(&mut r, 1, 0xdead_beef);
    assert_eq!(r.vacant_bits[1], 0xdead_beef);
    assert_eq!(r.vacant_bits[0], 0, "only the named word is touched");
    assert_eq!(r.used, 0, "the stack form does not charge used");
    assert!(m.empty());
}

#[test]
fn stack_evict_removes_only_matching_runs_exactly_once() {
    let mut f = Fixture { a: Run::new(), b: Run::new() };
    let mut a = NonNull::from(&mut f.a);
    let mut b = NonNull::from(&mut f.b);
    let mut m = StackMagazine::new();
    // Three entries for `a` spanning both bitmask words, plus one for `b` between two of them. The interleaving
    // is what exercises swap-with-last: evicting `a` moves `b`'s entry into an already-visited index, and the
    // descending loop is what keeps it from being re-examined or lost.
    m.put(core::ptr::null_mut(), unsafe { a.as_ref() }, 0);
    m.put(core::ptr::null_mut(), unsafe { b.as_ref() }, 1);
    m.put(core::ptr::null_mut(), unsafe { a.as_ref() }, 65);
    m.put(core::ptr::null_mut(), unsafe { a.as_ref() }, 127);
    unsafe {
        a.as_mut().used = 3;
        b.as_mut().used = 3;
    }

    m.evict(|run| run == a);

    unsafe {
        assert_eq!(a.as_ref().used, 0, "all three of a's slots went back");
        assert_eq!(b.as_ref().used, 3, "b was not evicted");
        // a owns slots 0, 65 and 127. Slot 1 is b's, so word 0 regains one bit and word 1 two.
        assert_eq!(a.as_ref().vacant_bits[0], 0b1, "slot 0 of word 0");
        assert_eq!(a.as_ref().vacant_bits[1], (1 << 1) | (1 << 63), "slots 65 and 127 of word 1");
        assert_eq!(b.as_ref().vacant_bits, [0; 2], "b keeps its own bits");
    }
    // Only b's entry survives, with its slot number intact.
    assert_eq!(m.count, 1);
    assert_eq!(m.slots[0].run, b);
    assert_eq!(m.slots[0].slot, 1);

    // Evicting everything leaves an empty magazine that still accepts entries.
    m.evict(|run| run == b);
    assert!(m.empty());
    assert!(m.put(core::ptr::null_mut(), unsafe { a.as_ref() }, 7));
    assert_eq!(m.take().slot, 7);
}

// ---------------------------------------------------------------------------
// Magazine, batch form (profile parity)
// ---------------------------------------------------------------------------

// Both specialisations are tested regardless of which one the `Magazine` alias resolves to, since both types are
// compiled either way. The feature only decides which one arena uses, and that is asserted on its own below.

/// `put` never dereferences the run, so plain stack runs suffice.
#[test]
fn batch_put_refuses_a_different_run_or_word() {
    let a = Run::new();
    let b = Run::new();
    let mut m = BatchMagazine::new();
    assert!(m.empty());
    assert!(m.put(core::ptr::null_mut(), &a, 5), "first slot is adopted");
    assert!(!m.empty());
    assert!(m.put(core::ptr::null_mut(), &a, 9), "same run, same word");
    assert!(!m.put(core::ptr::null_mut(), &a, 70), "same run, different word");
    assert!(!m.put(core::ptr::null_mut(), &b, 6), "different run, same word");
    assert_eq!(m.word, 0);
    assert_eq!(m.bits, (1 << 5) | (1 << 9), "a refused put must not write");
    assert_eq!(m.run.unwrap().as_ptr(), core::ptr::from_ref(&a).cast_mut());
    // The pointer argument is genuinely unused: batch slots are recomputed on take.
    assert!(m.put(core::ptr::null_mut(), &a, 10));
    assert_eq!(m.bits, (1 << 5) | (1 << 9) | (1 << 10));
}

/// Adoption is the only moment the batch form charges `used`, and only from an empty state. A refill while bits
/// are held must stay a plain write-back, or the same slots get charged twice.
#[test]
fn batch_refill_adopts_a_whole_word_only_when_empty() {
    let mut r = Box::new(Run::new());
    r.slots = 128;
    let mut m = BatchMagazine::new();

    m.refill(&mut r, 0, 0b1011);
    assert_eq!(r.used, 3, "adoption charges the popcount");
    assert_eq!(r.vacant_bits[0], 0, "the magazine owns those slots now");
    assert_eq!(m.bits, 0b1011);
    assert_eq!(m.word, 0);
    assert_eq!(m.run.unwrap().as_ptr(), core::ptr::from_ref(&*r).cast_mut());

    m.refill(&mut r, 1, 0xf000);
    assert_eq!(r.used, 3, "no re-adoption, so no second charge");
    assert_eq!(r.vacant_bits[1], 0xf000, "the other word is returned untouched");
    assert_eq!(m.bits, 0b1011, "held bits unchanged");
    assert_eq!(m.word, 0, "still holding word 0");
}

/// `take` recomputes the pointer as `address + slot * stride` rather than storing it, which is what lets one word
/// cache 64 slots. Real backing makes this a check against actual addresses instead of a tautology.
#[test]
fn batch_take_recomputes_the_pointer_from_the_run() {
    let stride = stride_for(16); // the 512-byte class
    let mut backing = vec![0u8; 128 * stride];
    let base = backing.as_mut_ptr();

    let mut r = Box::new(Run::new());
    r.address = base;
    r.stride = stride as u16;
    r.slots = 128;
    let rp = NonNull::from(&*r);

    let mut m = BatchMagazine::new();
    m.refill(&mut r, 0, 0b1001);
    for slot in [0usize, 3] {
        let s = m.take();
        assert_eq!(s.slot, slot, "countr_zero order");
        assert_eq!(s.ptr, unsafe { base.add(slot * stride) });
        assert_eq!(s.run, rp);
    }
    assert!(m.empty());

    // Word 1 shifts the slot number by 64, so the pointer has to move with it.
    m.refill(&mut r, 1, 1 << 2);
    let s = m.take();
    assert_eq!(s.slot, 64 + 2);
    assert_eq!(s.ptr, unsafe { base.add(66 * stride) });
}

/// Evicting returns the bits and restores the zero state, which is what makes the next `refill` adopt again
/// instead of merging into a stale word.
#[test]
fn batch_evict_returns_bits_and_reinitialises() {
    let mut r = Box::new(Run::new());
    r.slots = 128;
    r.stride = stride_for(16) as u16;
    let mut m = BatchMagazine::new();
    m.refill(&mut r, 0, 0b1110);
    assert_eq!(r.used, 3);

    // A predicate that refuses has to leave the run and the magazine alone.
    m.evict(|run| run != NonNull::from(&*r));
    assert_eq!(r.used, 3, "refusal must not uncharge");
    assert_eq!(r.vacant_bits[0], 0);
    assert!(!m.empty());

    m.evict(|_| true);
    assert_eq!(r.used, 0, "the charge is given back");
    assert_eq!(r.vacant_bits[0], 0b1110, "the slots are vacant again");
    assert!(m.run.is_none(), "evict reinitialises the run, not just the bits");
    assert_eq!(m.bits, 0);
    assert_eq!(m.word, 0);
    assert!(m.empty());

    // An empty magazine evicts as a no-op rather than unwrapping a null run.
    m.evict(|_| true);
    assert!(m.empty());
    // And it adopts cleanly afterwards.
    m.refill(&mut r, 0, 1);
    assert_eq!(r.used, 1);
}

/// The two specialisations must stay the sizes upstream's are, because a batch-enabled build pays for the choice.
/// This is exactly the regression the single-enum model would have introduced, so it is pinned numerically.
#[test]
fn magazine_sizes_match_the_upstream_specialisations() {
    // `__fib_cached_slot` is three machine words, so the stack is 48 of them plus a count.
    assert_eq!(size_of::<CachedSlot>(), 3 * size_of::<usize>());
    assert_eq!(
        size_of::<StackMagazine>(),
        MAGAZINE_DEPTH * size_of::<CachedSlot>() + size_of::<usize>()
    );
    // The batch form is a pointer, a u64 and a word index. Measured on this target: CachedSlot 24,
    // StackMagazine 1160, BatchMagazine 24, so the ratio is 48.3. The batch form's advantage is exactly that
    // factor, which is why collapsing the two into one type would have defeated the design.
    assert_eq!(size_of::<BatchMagazine>(), 3 * size_of::<usize>());
    assert!(
        size_of::<StackMagazine>() > 40 * size_of::<BatchMagazine>(),
        "the point of the batch form is compactness, so the gap has to stay large"
    );
    // The alias is one type or the other, with no discriminant overhead added to either.
    if MAGAZINE_IS_BATCH {
        assert_eq!(size_of::<Magazine>(), size_of::<BatchMagazine>());
    } else {
        assert_eq!(size_of::<Magazine>(), size_of::<StackMagazine>());
    }
}

/// The flag must agree with the type the alias really resolved to. The two forms have different sizes, so this
/// comparison can fail: it is the value-level check, while assignability in `batching_is_*` below is the
/// type-level one. Checking `MAGAZINE_IS_BATCH` against `RUN_BATCH` alone would prove nothing, since both read
/// the same `cfg!`.
#[test]
fn the_batch_switch_agrees_with_config() {
    let flag_says_batch = MAGAZINE_IS_BATCH;
    let type_is_batch = size_of::<Magazine>() == size_of::<BatchMagazine>();
    assert_eq!(
        flag_says_batch, type_is_batch,
        "MAGAZINE_IS_BATCH disagrees with the resolved Magazine type"
    );
}

/// The shipped profile has batching off, matching `FIBMALLOC_RUN_BATCH` defaulting to 0
/// ([runs_test-the-batch-switch-agrees-1]). Gated on the feature so it asserts the default rather than being trivially true in a [runs_test-the-batch-switch-agrees--1]
/// batch build; enabling the feature is legitimate, and then this test simply does not exist.
#[cfg(not(feature = "run-batch"))]
#[test]
fn batching_is_off_in_the_default_profile() {
    // Type identity, checked by construction rather than by name: `Magazine` must be assignable from exactly one
    // of the two specialisations, so a wrong alias resolution is a compile error, not a passing test.
    let m: Magazine = StackMagazine::new();
    assert!(m.empty());
}

// ---------------------------------------------------------------------------
// Window and region composition
// ---------------------------------------------------------------------------

/// A `Window` is roughly 240 KiB, which is too much for a test thread's stack. One boxed instance is shared by
/// the tests that need a real one rather than allocating it per test.
fn window() -> Box<Window> {
    Box::new(Window::new())
}

/// Upstream value-initialises a window, so the inherited region is all zeros until `back()` fills it. `back()`
/// is phase 4's call; what this file owes is that a fresh window claims nothing.
#[test]
fn a_new_window_has_an_empty_region_and_no_published_runs() {
    let w = window();
    assert!(w.region.owner.is_none());
    assert!(w.region.base.is_null());
    assert_eq!(w.region.bytes, 0);
    assert_eq!(w.region.reservation, 0);
    assert!(!w.region.direct, "a window is not a direct region; `back` sets the tag");
    assert_eq!(w.runs_in_use, 0);
    assert_eq!(w.pages_in_use, 0);
    assert_eq!(w.live_objects.load(Ordering::Relaxed), 0);
    assert!(w.start.iter().all(|s| s.load(Ordering::Relaxed) == 0), "a fresh window owns no pages");
    assert!(w.next.is_none() && w.prev.is_none());
    assert!(w.next_rank.iter().zip(w.prev_rank.iter()).all(|(n, p)| n.is_none() && p.is_none()));
    assert!(w.runs.iter().all(|r| r.window.is_none() && !r.listed && r.address.is_null()));
}

/// The page-to-run map: one entry per usable page, and genuinely atomic storage rather than `u16` reached
/// through an intrinsic, because `run_at` reads it while `publish_run` writes it.
#[test]
fn the_page_to_run_map_is_one_entry_per_page_and_atomic() {
    assert_eq!(size_of::<AtomicU16>(), 2, "start[] stays two bytes per page");
    let w = window();
    assert_eq!(w.start.len(), FIB_UNITS);
    assert_eq!(w.start.len(), w.runs.len(), "one slot per page, one run per page");
    // A 1-based run id has to fit, since 0 means "no run here".
    assert!(FIB_UNITS <= usize::from(u16::MAX));

    // Round-trip through the atomic, including the 1-based encoding the arena stores.
    w.start[7].store(42, Ordering::Release);
    assert_eq!(w.start[7].load(Ordering::Acquire), 42);
    assert_eq!(w.start[8].load(Ordering::Acquire), 0, "neighbours are independent");
    w.start[7].store(0, Ordering::Release);
    assert_eq!(w.start[7].load(Ordering::Acquire), 0);
}

/// The run array is one per usable page, and a sheet is exactly `FIB_UNITS` pages plus the guard. Pinned
/// because a change to either constant silently truncates the window.
#[test]
fn window_sizing_follows_the_sheet_geometry() {
    let w = window();
    assert_eq!(w.runs.len(), FIB_UNITS);
    assert_eq!(FIB_UNITS, (SHEET_ALIGN - FIB_GUARD) / FIB_UNIT);
    assert_eq!(SHEET_ALIGN, (FIB_UNITS * FIB_UNIT) + FIB_GUARD);
    // The 512 ceiling on FIB_UNITS is a compile-time check in `config.rs`, so it is not repeated here as a
    // runtime assert: a constant cannot change between the two.
    assert_eq!(w.runs[0].live.len(), RUN_SLOTS);
}

/// Every class, every slot, every gap byte between them.
///
/// The reciprocal multiplier is an approximation, and upstream only trusts it because the exact test follows it.
/// Whether the approximation ever lands on the wrong slot for a real stride is not obvious from the formula, so
/// it is checked exhaustively over all 128 classes and all 128 possible slots rather than sampled. A stride
/// whose reciprocal rounded badly would fail here, and that failure would be in `index`, not in a phase-4
/// allocation path where it would be much harder to attribute.
#[test]
fn the_reciprocal_is_exact_for_every_class_and_slot() {
    for cls in 1..=128u8 {
        let stride = stride_for(cls);
        // A 128-slot run at the largest stride is 64 KiB of backing; using one allocation per class keeps the
        // addresses real without holding all of them at once.
        let mut backing = vec![0u8; 128 * stride];
        let base = backing.as_mut_ptr();
        let r = run_at(128, stride, base);
        for k in 0..128usize {
            let p = unsafe { base.add(k * stride) };
            assert_eq!(r.index(p), k as i32, "class {cls}, slot {k}, stride {stride}");
            // The byte just before the next slot start must not resolve to anything.
            let near = unsafe { base.add(k * stride + stride - 1) };
            assert_eq!(r.index(near), -1, "class {cls}: tail byte of slot {k}");
        }
    }
}

/// A run inside a window is the real configuration. `set` takes `&self` on the run and `&Window` separately,
/// which is what lets both borrows coexist; deriving the window from `self.window` would not, since that field
/// is an untracked pointer. Only the shared borrows are needed, because the liveness write is atomic.
#[test]
fn a_run_in_a_window_can_update_its_own_window() {
    let mut w = window();
    w.trim = true;
    w.runs[3].trim = true;
    let before = w.live_objects.load(Ordering::Relaxed);

    let r = &w.runs[3];
    assert!(!r.set(0, true, &w));
    assert_eq!(w.live_objects.load(Ordering::Relaxed), before + 1);
    assert!(r.has(0));
    assert!(r.set(0, false, &w), "the window had nothing else live");
    assert_eq!(w.live_objects.load(Ordering::Relaxed), before);
    assert!(!r.has(0));
}

/// A window is a lot of memory, so say how much rather than let a future change grow it unnoticed: `FIB_UNITS`
/// runs of roughly 480 bytes each plus the tree. The figure is asserted loosely (bounds, not equality) because
/// exact byte parity with C++ would need a compiler probe, which this host does not have.
#[test]
fn window_footprint_is_in_the_expected_order_of_magnitude() {
    let run = size_of::<Run>();
    let w = size_of::<Window>();
    assert!(run >= RUN_SLOTS, "a run must hold one liveness byte per slot at minimum");
    assert!(run < 1024, "runs are small; a 1 KiB run means a stray array was added");
    assert!(w > run * FIB_UNITS / 2, "the window is dominated by its run array");
    assert!(w < 1024 * 1024, "a window fits in a sheet-sized budget");
    // `Direct` and `Run` both embed a `Deferred`, so its size is paid twice per window; recording it here means
    // a growth in that struct shows up as a failure with a name instead of as an unexplained footprint change.
    assert!(size_of::<Deferred>() <= size_of::<Run>(), "deferred must not dominate a run");
}

/// `Direct::live` was changed from `bool` to `AtomicBool` on the argument that it costs nothing. The load-bearing
/// fact behind that is that the two types are interchangeable in any layout: same size, same alignment. Given
/// that, substituting one for the other cannot change the size, alignment, or field order of a struct in any
/// repr, so that is what gets checked.
///
/// An earlier version of this test compared `Direct` against a `#[repr(C)]` mirror with `live: bool`. That was
/// invalid, and it failed loudly: `Direct` carries no repr attribute, so Rust is free to order its fields, and
/// the `offset_of` comparison reported 128 against 72. Its size assertion had passed only by coincidence of
/// padding. Comparing a default-repr struct field-by-field against a C-layout mirror tests the repr, not the
/// change, so the same-repr pair below is the comparison that actually means something.
#[test]
fn atomic_bool_is_layout_interchangeable_with_bool() {
    assert_eq!(size_of::<AtomicBool>(), size_of::<bool>());
    assert_eq!(align_of::<AtomicBool>(), align_of::<bool>());
    #[repr(C)]
    struct WithBool {
        region: Region,
        capacity: usize,
        live: bool,
        temporal: bool,
    }
    #[repr(C)]
    struct WithAtomic {
        region: Region,
        capacity: usize,
        live: AtomicBool,
        temporal: bool,
    }
    assert_eq!(size_of::<WithBool>(), size_of::<WithAtomic>());
    assert_eq!(align_of::<WithBool>(), align_of::<WithAtomic>());
    assert_eq!(
        core::mem::offset_of!(WithBool, temporal),
        core::mem::offset_of!(WithAtomic, temporal),
        "the field following live must not move"
    );
}

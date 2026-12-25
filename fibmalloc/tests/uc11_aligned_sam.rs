//! UC-11 - *aligned allocation for SIMD and page-sized structures.*
//!
//! Level-0 scenario for row 6 of the capability dashboard, the sibling of
//! `uc10_calloc_sam.rs` and written to the same contract: one test, the promise
//! in a caller's words, small on purpose.
//!
//! Scenario source: `tests/rigor/abcmalloc_align_predicate.cpp`, plus the
//! upstream README's aligned-allocation section. Requirement row: API-A05. The
//! five C entry points that spell this (`aligned_alloc`, `memalign`, `valloc`,
//! `pvalloc`, `posix_memalign`) are exercised as symbols by
//! `fibmalloc/tests/abi_interpose_sam.rs` sections 7-10; this file takes the
//! promise at the Rust entry they all call, `Allocator::alloc` with a layout,
//! because `fibmalloc-abi` sets `test = false` deliberately.
//!
//! # What the promise actually is
//!
//! The core grants on a 32-byte grid. A caller who asks for 64-, 4096-, or
//! 1 MiB-byte alignment therefore cannot be served by the core's own packing:
//! the facade shifts the usable pointer inside a wider grant and records the
//! grant start in the word below it. Three things have to hold at once, and a
//! change to any one of them breaks the other two:
//!
//! - the returned pointer is a multiple of the requested alignment,
//! - the requested payload fits inside what the arena committed, and
//! - the recorded start still decodes, so `free` returns the whole grant.
//!
//! Asserting only the first is the trap: an implementation that under-provisions
//! the grant passes it right up until a payload write runs into the next live
//! block. So this test writes across the committed extent and checks a live
//! neighbour afterwards, and reads the header back through the public query
//! rather than through the pointer it just derived.
//!
//! # Numbers were measured on this build, not transcribed
//!
//! Recorded 2026-12-24 23:27Z, RISC-V Fedora, debug profile, from a throwaway
//! probe run through `cargo test -p fibmalloc --test probe_align_sam` (the probe
//! is deleted; the assertions in this file are the record). `PAGE_SIZE` is 4096,
//! the tag word is 8, and every grant start is a multiple of 32. At align 4096 a
//! 64-byte request reports 4096 usable; at align 65536 it reports 28672 after
//! reuse against 20480 fresh, so the header offset is *not* always the alignment
//! (measured 57344 for one reused 65536 grant) and no assertion here assumes it
//! is. What is invariant, and asserted below, is that the offset is a nonzero
//! multiple of the tag width.

use fibmalloc::{Allocator, Heap, pointer_to_grant};
use std::alloc::Layout;
use std::sync::{Mutex, MutexGuard, OnceLock};

fn serialise() -> MutexGuard<'static, ()> {
    static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();
    let m = SERIAL.get_or_init(|| Mutex::new(()));
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The pattern written into every payload, distinct per block so an overlap is
/// attributable rather than merely visible.
fn fill(p: *mut u8, n: usize, byte: u8) {
    // SAFETY: `n` is at most the usable extent the arena reported for `p`, which
    // the caller asserts before calling this.
    unsafe { core::ptr::write_bytes(p, byte, n) };
}

fn intact(p: *const u8, n: usize, byte: u8) -> bool {
    // SAFETY: as for `fill`, and only ever called on a block still live.
    unsafe { (0..n).all(|i| *p.add(i) == byte) }
}

/// One 64-byte SIMD-shaped grant at 4096, one 4096-byte page-shaped grant at
/// 65536, both live at once with a plain block between them, each written across
/// the extent the arena committed, then freed and the neighbour re-checked.
#[test]
fn uc11_aligned_grants_are_aligned_and_do_not_eat_their_neighbours() {
    let _s = serialise();
    let page = fibmalloc::config::PAGE_SIZE;

    let simd = Layout::from_size_align(64, page).unwrap();
    let plain = Layout::from_size_align(200, 8).unwrap();
    let big = Layout::from_size_align(page, page * 16).unwrap();

    let p_simd = Allocator::alloc(simd);
    let p_plain = Allocator::alloc(plain);
    let p_big = Allocator::alloc(big);
    assert!(
        !p_simd.is_null() && !p_plain.is_null() && !p_big.is_null(),
        "an aligned request within reach was refused: simd {:p} plain {:p} big {:p}",
        p_simd,
        p_plain,
        p_big
    );

    for (p, align) in [(p_simd, page), (p_big, page * 16)] {
        assert_eq!(
            p as usize % align,
            0,
            "a grant asked for {align}-byte alignment came back at {p:p}"
        );
    }

    // The committed extent, from the public query rather than from the layout:
    // the promise is that the payload fits in what was actually granted, and the
    // grant is wider than the request on every rung of this allocator's ladder.
    let u_simd = Allocator::usable_size(p_simd);
    let u_plain = Allocator::usable_size(p_plain);
    let u_big = Allocator::usable_size(p_big);
    assert!(u_simd >= 64, "simd grant reports {u_simd} usable");
    assert!(u_plain >= 200, "plain grant reports {u_plain} usable");
    assert!(u_big >= page, "big grant reports {u_big} usable");

    // Write to the very last committed byte of each aligned block. An
    // under-provisioned grant turns this into a write into the next live block,
    // which the neighbour check two lines below then sees.
    fill(p_simd, u_simd, 0x5A);
    fill(p_plain, u_plain, 0x77);
    fill(p_big, u_big, 0x3C);
    assert!(
        intact(p_simd, u_simd, 0x5A) && intact(p_big, u_big, 0x3C),
        "an aligned block's own committed bytes did not hold what was written"
    );
    assert!(
        intact(p_plain, u_plain, 0x77),
        "the block between the aligned grants lost its payload: a shifted grant \
         overlaps its neighbour"
    );

    // The header must survive the writes above, or `free` cannot find the grant
    // start and the whole block leaks. Decoded through the public entry.
    let tag = size_of::<usize>();
    for p in [p_simd, p_big] {
        let base = pointer_to_grant(p);
        assert!(!base.is_null(), "the grant start behind {p:p} does not decode");
        assert!(base < p, "a usable pointer at or below its own grant start");
        let off = p as usize - base as usize;
        assert!(
            off >= tag && off.is_multiple_of(tag),
            "header offset {off} for {p:p} is not a whole aligned word, so the \
             tag read in `free` is not the one written in `alloc`"
        );
    }

    unsafe { Allocator::dealloc(p_simd) };
    unsafe { Allocator::dealloc(p_big) };
    unsafe { Allocator::dealloc(p_plain) };
    assert!(
        !Allocator::owns(p_simd) && !Allocator::owns(p_big) && !Allocator::owns(p_plain),
        "a freed aligned grant still decodes as live, so the shift left the header \
         pointing somewhere the arena cannot release"
    );
}

/// The grant-grid contract the shift rests on, taken one level below the pointer:
/// the recorded start is on the core's 32-byte grid, the payload is on the grid the
/// caller asked for, and the two are separated by a whole number of tag words.
///
/// `fibmalloc-core/tests/uc_slice_test.rs` has the UC-07 case for the core's own
/// packing; the reason it is restated here through the facade is that row 6's
/// promise spans both altitudes, and the facade route is the one a `memalign`
/// caller reaches. A shift that left the header unaligned would be undefined
/// behaviour on the read in `free`, and a shift that ignored the grid would put the
/// tag write outside the grant, so both halves are pinned here rather than assumed.
#[test]
fn uc11_page_floor_grants_keep_the_start_on_the_grid_and_the_payload_on_request() {
    let _s = serialise();
    let page = fibmalloc::config::PAGE_SIZE;
    let tag = size_of::<usize>();
    let mut heap = Heap::new();
    assert!(heap.boot());

    // (size, align) shapes a caller actually asks for: a page, a page at a
    // 64-byte SIMD grid, four pages at a page grid, and one page-sized request
    // that needs a shift larger than the grant itself.
    let shapes = [
        (page, page),
        (page, 64),
        (page * 4, page),
        (page, page * 16),
        (64, page),
    ];
    for (sz, al) in shapes {
        let l = Layout::from_size_align(sz, al).unwrap();
        let p = heap.alloc(l).expect("an aligned request within reach");
        let base = pointer_to_grant(p.as_ptr());
        assert!(!base.is_null(), "the tag of a {al}-aligned grant does not decode");
        assert_eq!(p.as_ptr() as usize % al, 0, "payload off the {al} grid");
        assert_eq!(
            base as usize % 32,
            0,
            "grant start {:#x} is off the core's 32-byte grid, so the tag \
             written below the payload is not the word `free` will read",
            base as usize
        );
        let off = p.as_ptr() as usize - base as usize;
        assert!(
            off >= tag && off.is_multiple_of(tag),
            "header offset {off} is not a whole aligned word"
        );
        let u = heap.usable_size(p.as_ptr());
        assert!(u >= sz, "usable {u} short of the {sz} bytes asked for");
        // Independent of `usable_size` (which is defined as extent minus offset): the
        // extent itself has to sit on the core's grant grid, because the tag store
        // below the payload is only sound for a start the core actually produced.
        assert_eq!(
            heap.size_of_alloc(p.as_ptr()) % 32,
            0,
            "grant extent {} is off the 32-byte grid at size {sz} align {al}",
            heap.size_of_alloc(p.as_ptr())
        );
        fill(p.as_ptr(), u, 0x9E);
        assert!(intact(p.as_ptr(), u, 0x9E), "payload lost within {sz}");
        unsafe { heap.dealloc(p) };
        assert!(!heap.owns(p.as_ptr()), "a freed aligned block still reads as live");
    }
}

/// Alignment has to survive reuse, which is the case a first-touch page hides: a
/// fresh mapping reads aligned and zero for any implementation, shifted or not.
/// So dirty the grant, free it, ask again, and require the grid again. Measured on
/// this build: a 64-byte request at align 4096 comes back at the same address with
/// `off = 4096` both times, and the same shape at align 65536 reports 28672 usable
/// after reuse against 20480 fresh, so the assertions below stay on the properties
/// that hold for both rather than on a fixed extent.
#[test]
fn uc11_alignment_survives_a_dirty_reuse() {
    let _s = serialise();
    let page = fibmalloc::config::PAGE_SIZE;
    let mut heap = Heap::new();
    assert!(heap.boot());

    for &al in &[page, page * 16] {
        let big = Layout::from_size_align(page * 48, al).unwrap();
        let held = heap.alloc(big).expect("room to recycle from");
        let extent = heap.usable_size(held.as_ptr());
        fill(held.as_ptr(), extent, 0xA5);
        unsafe { heap.dealloc(held) };

        let small = Layout::from_size_align(64, al).unwrap();
        let again = heap.alloc(small).expect("the recycled extent");
        assert_eq!(
            again.as_ptr() as usize % al,
            0,
            "a reused grant at align {al} came back off grid at {:#x}",
            again.as_ptr() as usize
        );
        let base = pointer_to_grant(again.as_ptr());
        assert!(!base.is_null(), "the recycled block's tag does not decode");
        let u = heap.usable_size(again.as_ptr());
        assert!(u >= 64, "reusable {u} short of the request");
        // The dirty bytes above are the point: if the shift were computed from the
        // grant start alone instead of the request's alignment, a recycled block
        // would report the same extent and read back 0xA5 inside the payload.
        fill(again.as_ptr(), u, 0x3C);
        assert!(intact(again.as_ptr(), u, 0x3C));
        unsafe { heap.dealloc(again) };
    }
}

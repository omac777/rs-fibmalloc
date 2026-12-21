//! UC-02 and UC-03 at level 1: the `resize` drill-down the scenario slice does not have.
//!
//! Method (the user's, 2026-12-21): *"the small test cases should map 1:1 with any use case scenario described
//! in a system requirements specification ... then drill them down into lower-level test cases for breadth."*
//! `tests/uc_slice_test.rs` supplies the level-0 pair (`uc02_grow_preserves_content`,
//! `uc03_shrink_is_in_place_and_keeps_the_block_live`). This file is the level-1 matrix for the same two use
//! cases: size ladder, boundary values, negative cases, profile variants. `docs-sam/api-crust-rtm-sam.md` §5
//! lists the owed cases and §7.1 ranks this file's neighbour-isolation case as the highest-value gap in the
//! audit, because `abcmalloc_realloc.cpp:10-17` records that the C++ test exists after a real defect: a
//! `realloc` that over-reported a block's usable size wrote past the grant and corrupted an adjacent live
//! block. Rust had **zero** unit-level `resize` call sites before this file.
//!
//! # Provenance, and why it is not `tests/realloc.cpp`
//!
//! The spec cites `tests/realloc.cpp` for UC-02/UC-03. That file never calls `realloc`; it allocates,
//! `std::memcpy`s 16 bytes, and frees (`:20-27`, `:30-37`). The real semantic sources are:
//!
//! * `rigor/abcmalloc_realloc.cpp:60-66` - `kBoundaries`, the 22 tier-edge sizes used as the ladder here
//!   verbatim, and `:203-226`, the ascending/descending walk whose running-minimum check this file ports.
//! * `rigor/abcmalloc_realloc.cpp:115-145` - "realloc preserves min(keep, old, n)", with
//!   `require_true(q1 >= n1);` (`:131`) and `require_true(full_check(c, keep, 0xAA, ...));` (`:136`).
//! * `rigor/abcmalloc_realloc.cpp:147-200` - "growing one block never tramples another", with
//!   `require_true(full_check(p[i], qs[i], i, gen[i]));` (`:183`, `:194`).
//! * `rigor/abcmalloc_realloc.cpp:236-237` (`realloc(a, 0)` acts as free: `require_true(b == nullptr);`) and
//!   `:242` (request == usable size: no move needed).
//! * `abi/standalone.c:16-21` - `unsigned char *q = realloc(p, 8192); ... if ( q[31] != 42 ) return 3;`.
//!
//! Substitution, as in the slice: `abc::realloc(p, n)` -> `Arena::resize(p, n, keep)`, because no C ABI or
//! thread-local arena exists yet (`lib.rs:15`, zero `extern "C"` in the crate). `keep` is explicit in Rust
//! where C++ defaults it to `~usize{}` (`arena.hpp:1185`), so `usize::MAX` is the C++-equivalent call and gets
//! its own case below.
//!
//! # Measured behaviour that the assertions encode (RISC-V Fedora, this profile)
//!
//! * An in-place shrink leaves the **reported usable length unchanged**: `allocate(4096)` ->
//!   `size_of_alloc == 4096`, `resize(p, 2048, 4096)` -> still 4096. C++ only promises
//!   `query_size(c) >= kBoundaries[j]` (`abcmalloc_realloc.cpp:218`), so the assertions below state the
//!   promise's own bounds (`n <= len <= old`) and record the measured value in the message rather than
//!   pinning equality the reference does not require.
//! * A grown grant's length is the tier-rounded capacity, not the request: `resize(p, 4096, MAX)` from a
//!   64-byte block yields `size_of_alloc == 4096`.
//! * The freed original returns to circulation immediately: the next `allocate` of that size re-grants the
//!   same address (measured), which is `fib/reuse.cpp:25-26`'s reincarnation claim.
//! * `total_usage()` is flat across 256 allocations and 256 in-place doublings (319488 in both), and does not
//!   fall on free - the capacity-not-live-payload polarity of upstream `README.md:210`.
//!
//! # Serialisation
//!
//! Same reason as the slice (`uc_slice_test.rs:22-29`): `VA_BASE`/`VA_OFFSET` and the region tables are one
//! per process, so the bodies are mutually exclusive by a process-wide mutex.

use std::sync::{Mutex, MutexGuard, OnceLock};

use fibmalloc_core::arena::Arena;

/// The 22 tier-edge sizes from `abcmalloc_realloc.cpp:60-66`, verbatim, including the precise/small/medium/
/// large/huge edges 255/256/257, 511/512/513, 4095/4096/4097, 32767/32768/32769, 262143/262144.
const K_BOUNDARIES: [usize; 22] = [
    1, 8, 32, 255, 256, 257, 511, 512, 513, 1024, 4095, 4096, 4097, 8192, 16384, 32767, 32768,
    32769, 65536, 131072, 262143, 262144,
];

/// Deterministic xorshift, the same shape `fib/teardown.cpp:35-39` uses, so the free order and the grown
/// subset are reproducible without pulling a RNG into an allocator's test graph.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % (n as u64)) as usize
    }
}

/// Position-keyed byte, mirroring `abcmalloc_realloc.cpp`'s `full_fill(b, len, 0xC0 + start, 7)` tag: it
/// depends on both the block's identity and the offset, so a copy from a neighbouring block cannot produce it.
fn pattern(id: usize, i: usize) -> u8 {
    (((id.wrapping_mul(0x9E37_79B1) >> 8) ^ (i.wrapping_mul(31)) ^ 7) & 0xFF) as u8
}

fn fill(p: *mut u8, len: usize, id: usize) {
    for i in 0..len {
        unsafe { core::ptr::write_volatile(p.add(i), pattern(id, i)) };
    }
}

fn check(p: *const u8, len: usize, id: usize, ctx: &str) {
    for i in 0..len {
        let got = unsafe { core::ptr::read_volatile(p.add(i)) };
        let want = pattern(id, i);
        assert_eq!(got, want, "{ctx}: byte {i} of block {id} is {got:#04x}, want {want:#04x}");
    }
}

fn serialise() -> MutexGuard<'static, ()> {
    static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();
    SERIAL.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|e| e.into_inner())
}

/// UC-02/03 breadth, first arm: **every** tier edge shrinks in place, keeps its prefix, and stays freeable
/// exactly once. One `#[test]`, 22 cases, because the C++ witness is one loop
/// (`abcmalloc_realloc.cpp:203-226`) and the failure mode it hunts is off-by-one per edge.
#[test]
fn every_class_edge_shrinks_in_place_and_keeps_its_prefix() {
    let _s = serialise();
    for (start, &n) in K_BOUNDARIES.iter().enumerate() {
        let mut a = Arena::new();
        let c = a.allocate(n);
        assert!(
            !c.ptr.is_null(),
            "UC-03: `{n}` is a legitimate request, so an idle arena must grant it"
        );
        assert!(c.len >= n, "UC-03: grant {} under-provisions a request of {n}", c.len);
        let old = a.state.size_of_alloc(c.ptr);
        assert_eq!(
            old, c.len,
            "UC-03: size_of_alloc must agree with the granted chunk length ({n})"
        );
        // Fill the whole grant, then ask for half of it. `keep == old` is the widest preservation the caller
        // can request, which is what C++'s default `~usize{}` means.
        fill(c.ptr, old, start);
        let half = (n / 2).max(1);
        let same = a.resize(c.ptr, half, old);
        assert!(
            !same.is_null(),
            "UC-03: shrink of a live owned block to {half} returned null (n={n})"
        );
        assert_eq!(
            same, c.ptr,
            "UC-03: `n <= old` is the in-place arm, so the pointer must not move (n={n})"
        );
        let after = a.state.size_of_alloc(same);
        assert!(
            after >= half,
            "UC-03: usable length {after} must cover the new request {half} (n={n})"
        );
        assert!(
            after <= old,
            "UC-03: an in-place shrink must not invent capacity ({after} > {old}, n={n})"
        );
        check(same, after, start, &format!("UC-03: after shrinking {n} to {half}"));
        assert!(a.state.present(same), "UC-03: the shrunk block is still live (n={n})");
        assert!(a.pop(same, 0), "UC-03: and freeable once (n={n})");
        assert!(!a.pop(same, 0), "UC-03: and not twice (n={n})");
        assert_eq!(
            a.state.size_of_alloc(same),
            0,
            "UC-03: a freed block reports no length (n={n})"
        );
    }
}

/// UC-02/UC-03 breadth, second arm: the C++ boundary walk. From each of six starting edges, resize through
/// every boundary in `K_BOUNDARIES`, up then down, asserting the *running minimum* of the surviving prefix at
/// each step. That is the exact invariant `abcmalloc_realloc.cpp:213-221` computes
/// (`surviving = mn(surviving, kBoundaries[j])`) and the reason the loop, not a set of round numbers, is the
/// witness: a shrink truncates permanently, so an implementation that re-extends a truncated prefix would
/// pass a single-step test and fail this one.
#[test]
fn boundary_walk_ascending_and_descending_preserves_only_the_running_min() {
    let _s = serialise();
    let mut a = Arena::new();
    for (start, &edge) in K_BOUNDARIES.iter().enumerate() {
        // Only six starts get the full 22-step walk in a debug build for time; the selection is the widest
        // and narrowest edges plus the four class boundaries, so every tier transition is still entered.
        if !matches!(start, 0 | 4 | 7 | 11 | 16 | 21) {
            continue;
        }
        let b = a.allocate(edge);
        assert!(!b.ptr.is_null(), "UC-02: start grant {edge} failed");
        let head = edge.min(64);
        fill(b.ptr, head, start);
        let mut p = b.ptr;
        let mut surviving = head;
        // Ascending then descending over the whole table: 22 forward + 21 reverse steps, each a `resize`.
        let mut walk: Vec<usize> = K_BOUNDARIES.to_vec();
        walk.extend(K_BOUNDARIES.iter().copied().rev().skip(1));
        for (step, &n) in walk.iter().enumerate() {
            let r = a.resize(p, n, usize::MAX);
            assert!(
                !r.is_null(),
                "UC-02: resize to {n} at step {step} from start {edge} returned null"
            );
            surviving = surviving.min(n);
            assert!(
                a.state.size_of_alloc(r) >= n,
                "UC-02: `query_size >= n` must hold at step {step} (n={n}), which is `abcmalloc_realloc.cpp:218`"
            );
            check(r, surviving, start, &format!("UC-02: step {step} resized {edge} -> {n}"));
            p = r;
        }
        assert!(a.pop(p, 0), "UC-02: the walked block is freeable at the end (start {edge})");
        assert!(!a.pop(p, 0), "UC-02: and only once");
    }
}

/// UC-02's own clause, not UC-03's: **grow keeps exactly `min(keep, old, n)`** and the fresh grant is a
/// different address with capacity >= n. Six `keep` values per case because the clamping is the whole
/// promise, and `uc02_grow_preserves_content` exercises only `keep == old` (it passes 64 for a 64-byte block).
#[test]
fn grow_clamps_keep_to_min_of_keep_old_and_n() {
    let _s = serialise();
    for &old_req in &[64usize, 512, 4096] {
        // keep values: zero, one, below old, equal old, above old, and the C++ default (`~usize{}` -> MAX).
        // Each keep needs its *own* source block: a grow releases the original, so re-using one across the
        // ladder would resize a freed pointer rather than test the clamp.
        for (id, &keep) in [0usize, 1, 8, 64, 4096, usize::MAX].iter().enumerate() {
            let mut a = Arena::new();
            let c = a.allocate(old_req);
            let old = a.state.size_of_alloc(c.ptr);
            assert!(old >= old_req, "UC-02: setup grant {old} under-provisions {old_req}");
            fill(c.ptr, old, old_req);
            let new_req = old * 2 + 1;
            let fresh = a.resize(c.ptr, new_req, keep);
            assert!(!fresh.is_null(), "UC-02: grow {old} -> {new_req} failed (keep={keep})");
            assert_ne!(
                fresh, c.ptr,
                "UC-02: a grow past the old length takes a new grant (keep={keep})"
            );
            let want = keep.min(old).min(new_req);
            check(fresh, want, old_req, &format!("UC-02: kept prefix (keep={keep}, old={old})"));
            // The rest of the new grant must be the caller's to write, which is
            // `abcmalloc_realloc.cpp:139-140` ("the whole new usable region must be writable").
            let len = a.state.size_of_alloc(fresh);
            assert!(
                len >= new_req,
                "UC-02: fresh grant {len} must cover the request {new_req} (keep={keep})"
            );
            fill(fresh, len, 0xF000 + id);
            check(
                fresh,
                len,
                0xF000 + id,
                &format!("UC-02: grown region writable end to end (keep={keep})"),
            );
            assert!(a.pop(fresh, 0), "UC-02: the grown block frees (keep={keep})");
            assert!(
                !a.pop(c.ptr, 0),
                "UC-02: the old block was released by the move (keep={keep})"
            );
        }
    }
}

/// UC-02's highest-value case, ported from `abcmalloc_realloc.cpp:147-200`: grow random members of a dense
/// field of live blocks and re-verify **all** of them. The C++ comment (`:10-17`) names the bug class this
/// hunts - an over-reported usable size in `resize` writes through the neighbour - so the assertions cover
/// both directions: the neighbour's own prefix must survive, and the grown block's *unkept* tail must be
/// writable without having been pre-poisoned by a neighbour's data.
#[test]
fn growing_one_block_never_tramples_another() {
    let _s = serialise();
    let mut a = Arena::new();
    const N: usize = 256;
    let mut ptrs: Vec<*mut u8> = Vec::with_capacity(N);
    let mut lens: Vec<usize> = Vec::with_capacity(N);
    for i in 0..N {
        // Mixed strides so neighbours land in the same run, the same run, across a page edge, and in whole
        // grants: 96 is run-resident, 700 straddles two pages, 1025 forces the next class, 4096 is a page.
        let size = [96, 700, 1025, 4096][i % 4];
        let c = a.allocate(size);
        assert!(!c.ptr.is_null(), "UC-02: setup grant {i} of {size} failed");
        let len = a.state.size_of_alloc(c.ptr);
        assert!(len >= size, "UC-02: grant {len} under-provisions {size}");
        fill(c.ptr, len, i);
        ptrs.push(c.ptr);
        lens.push(len);
    }
    let mut rng = Rng(0x2f6e_2b1a_ce55_0390);
    // `valid[i]` is the number of leading bytes of block i that must still hold `pattern(i, _)`, the role
    // `qs[i]` plays in the C++ (`abcmalloc_realloc.cpp:147-200`). A grow copies `min(old, n) >= valid` bytes,
    // so a block's own valid prefix survives its own growth; a *neighbour*'s valid region changing is the
    // corruption this case hunts.
    let mut valid = lens.clone();
    for round in 0..4 {
        for i in 0..N {
            if rng.below(4) != 0 {
                continue;
            }
            let n = lens[i] * 2;
            let g = a.resize(ptrs[i], n, usize::MAX);
            assert!(
                !g.is_null(),
                "UC-02: round {round} grow of block {i} ({} -> {n}) failed",
                lens[i]
            );
            assert_ne!(g, ptrs[i], "UC-02: a grow past the usable length must move (block {i})");
            let new_len = a.state.size_of_alloc(g);
            assert!(new_len >= n, "UC-02: grown block {i} reports {new_len}, need {n}");
            check(
                g,
                valid[i],
                i,
                &format!("UC-02: grown block {i} lost its own prefix (round {round})"),
            );
            ptrs[i] = g;
            lens[i] = new_len;
            // Re-key the whole new grant so a later round's neighbour check covers the grown tail too.
            fill(g, new_len, i);
            valid[i] = new_len;
        }
        for i in 0..N {
            check(ptrs[i], valid[i], i, &format!("UC-02: round {round}: a grow damaged block {i}"));
        }
        // No two live grants may overlap. This is the assertion that makes an over-reported usable length in
        // `resize` fail even when the copy itself lands inside the destination: `arena.rs:7202`'s
        // `debug_assert!(fresh.len >= n)` protects the *copy*, not the capacity the caller is handed, so the
        // caller's own writes would land in a neighbour.
        for i in 0..N {
            for j in (i + 1)..N {
                let (a1, a2) = (ptrs[i] as usize, ptrs[j] as usize);
                let (b1, b2) = (a1 + lens[i], a2 + lens[j]);
                assert!(
                    a2 >= b1 || a1 >= b2,
                    "UC-02: blocks {i} [{a1:#x},{b1:#x}) and {j} [{a2:#x},{b2:#x}) overlap"
                );
            }
        }
    }
    // Releasing the whole field must succeed exactly once per block: a double-grant from a botched move would
    // show up here as a second successful free.
    let mut freed = 0;
    for (i, &p) in ptrs.iter().enumerate() {
        if a.pop(p, 0) {
            freed += 1;
        }
        assert!(!a.pop(p, 0), "UC-02: block {i} was freeable twice, so two owners hold it");
    }
    assert_eq!(freed, N, "UC-02: every grown block must be releasable exactly once");
}

/// UC-02/03 negative cases in one place, ported from `abcmalloc_realloc.cpp:230-245` and
/// `fib/reuse.cpp:16`/`:18`: `resize(p, 0)` frees and reports null; a foreign, interior, dead, stack, or
/// wild pointer is refused with null and leaves the original block untouched and still owned.
#[test]
fn resize_refuses_every_pointer_that_is_not_a_live_base_of_mine() {
    let _s = serialise();
    let mut a = Arena::new();
    let mut b = Arena::new();

    // resize(p, 0, keep) is a free: null back, and the block is gone. `abcmalloc_realloc.cpp:236-237`.
    let z = a.allocate(512);
    assert!(a.resize(z.ptr, 0, 8).is_null(), "UC-02: `resize(p, 0)` must report null (`:237`)");
    assert!(!a.state.present(z.ptr), "UC-02: `resize(p, 0)` must have released the block");
    assert!(!a.pop(z.ptr, 0), "UC-02: and the caller must not be able to free it a second time");
    let z2 = a.allocate(512);
    assert!(!z2.ptr.is_null(), "UC-05-adjacent: the arena still serves after a zero resize");
    assert!(a.pop(z2.ptr, 0), "UC-05-adjacent: and that grant frees normally");

    // Foreign: refused, and the *owner* still frees it. This is uc04's no-side-effect shape at `uc_slice`
    // `:163`, applied to resize.
    let f = b.allocate(1024);
    assert!(
        a.resize(f.ptr, 2048, usize::MAX).is_null(),
        "UC-04-adjacent: another arena's block must be refused"
    );
    assert!(!a.state.present(f.ptr), "UC-04-adjacent: and never adopted");
    assert!(b.pop(f.ptr, 0), "UC-04-adjacent: the real owner can still free it after the refusal");

    // Interior pointers, the `fib/reuse.cpp:16` pair: +32 inside a run, +699 across a page boundary.
    let d = a.allocate(700);
    let dlen = a.state.size_of_alloc(d.ptr);
    assert_eq!(
        dlen, 768,
        "measured: a 700-byte request rounds to a 768-byte stride, so +699 is the tail byte"
    );
    unsafe {
        assert!(
            a.resize(d.ptr.add(32), 1024, usize::MAX).is_null(),
            "UC-02: an interior pointer is not a base"
        );
        assert!(
            a.resize(d.ptr.add(699), 1024, usize::MAX).is_null(),
            "UC-02: neither is a tail-byte pointer"
        );
    }
    assert!(!a.pop(unsafe { d.ptr.add(32) }, 0), "UC-02: and an interior free is refused too");
    assert!(a.state.present(d.ptr), "UC-02: the block survives all three refusals");
    assert!(a.pop(d.ptr, 0), "UC-02: and the base still frees");

    // Dead pointer: refused, and not resurrected.
    assert!(
        a.resize(d.ptr, 4096, usize::MAX).is_null(),
        "UC-02: a freed block is not a resize subject"
    );
    assert!(!a.state.present(d.ptr), "UC-02: and the refusal must not bring it back");

    // Wild and non-heap addresses: refused without a write. `0x10` is unmapped; a stack address is mapped but
    // outside every reservation, which is the case `doctor/wild.cpp` reaches by signal and we reach by value.
    let wild = 0x10usize as *mut u8;
    assert!(
        a.resize(wild, 64, usize::MAX).is_null(),
        "UC-04-adjacent: an unmapped address is refused"
    );
    let stack = [0u8; 64];
    let sp = stack.as_ptr() as *mut u8;
    assert!(a.resize(sp, 64, usize::MAX).is_null(), "UC-04-adjacent: a stack address is refused");
    assert_eq!(stack, [0u8; 64], "UC-04-adjacent: and a refusal must not write through it");
    let null = core::ptr::null_mut();
    // resize(null, n) is the documented allocate path (`arena.rs:7143`-`:7147`), so assert it still grants.
    let from_null = a.resize(null, 128, 0);
    assert!(!from_null.is_null(), "UC-05: `resize(null, n)` allocates, it is not a refusal");
    assert!(a.pop(from_null, 0), "UC-05: and the result is an ordinary grant");
}

/// UC-02's fourth clause, which no existing test states at any altitude: a **failed** grow leaves the original
/// block live, owned, and untouched. Forced with a request the profile cannot back.
#[test]
fn a_failed_grow_leaves_the_original_block_owned_and_intact() {
    let _s = serialise();
    let mut a = Arena::new();
    let c = a.allocate(4096);
    let len = a.state.size_of_alloc(c.ptr);
    fill(c.ptr, len, 42);
    let before_usage = a.state.total_usage();
    let failed = a.resize(c.ptr, usize::MAX, usize::MAX);
    assert!(failed.is_null(), "UC-02: an unbackable grow must report null");
    assert!(a.state.present(c.ptr), "UC-02: the original must still be live after the failure");
    check(c.ptr, len, 42, "UC-02: a failed grow must not touch the original's contents");
    assert_eq!(
        a.state.total_usage(),
        before_usage,
        "UC-02: and a refused grow must not map anything"
    );
    assert!(a.pop(c.ptr, 0), "UC-02: the original is still the caller's to free");
    assert_eq!(
        a.state.total_usage(),
        before_usage,
        "UC-06-adjacent: freeing does not lower reported capacity"
    );
}

/// UC-02/03 boundary case the C++ test calls out separately (`abcmalloc_realloc.cpp:242`, "request == usable:
/// no move needed"), and the only witness that kills a `n <= old` -> `n < old` mutation: with `n` exactly the
/// usable length the in-place arm must still run. `uc03` asks for `old_len / 2`, so it cannot see this.
#[test]
fn resizing_to_the_current_usable_length_is_the_in_place_identity() {
    let _s = serialise();
    let mut a = Arena::new();
    for &n in &[100usize, 700, 4096, 32768, 262144] {
        let c = a.allocate(n);
        let len = a.state.size_of_alloc(c.ptr);
        fill(c.ptr, len, n);
        let same = a.resize(c.ptr, len, len);
        assert_eq!(
            same, c.ptr,
            "UC-03: resizing {n} to its own usable length {len} must not move it"
        );
        check(same, len, n, "UC-03: and the identity resize must not rewrite anything");
        assert!(a.state.present(same), "UC-03: still live");
        assert!(a.pop(same, 0), "UC-03: freeable once");
        // `n == 1` request against a 32-byte floor: the equal-length arm again at the bottom edge.
        if len > 32 {
            let d = a.allocate(n);
            let dl = a.state.size_of_alloc(d.ptr);
            let down = a.resize(d.ptr, dl - 1, dl);
            assert_eq!(
                down,
                d.ptr,
                "UC-03: `old - 1` is still the in-place arm ({dl} -> {})",
                dl - 1
            );
            assert!(a.pop(down, 0));
        }
    }
}

/// UC-08's missing breadth, reached through `resize` because that is where the reference tests it: releasing
/// the original must put the slot back in circulation, so the next request of that size re-grants it. This is
/// `fib/reuse.cpp:25-26`'s reincarnation claim (`if ( again != b.ptr || !abc::is_present(a.ptr) ) return 6;`).
/// It is the assertion `uc08_churn_alloc_and_free_without_aliasing` deliberately omits (`uc_slice_test.rs:247`
/// `-249`), and without it a `release` that forgets to relist a run still passes the churn scenario.
#[test]
fn resize_returns_the_old_slot_to_circulation_and_it_comes_back() {
    let _s = serialise();
    let mut a = Arena::new();
    let keepalive = a.allocate(64);
    let b = a.allocate(96);
    let blen = a.state.size_of_alloc(b.ptr);
    fill(b.ptr, blen, 7);
    let grown = a.resize(b.ptr, 8192, usize::MAX);
    assert!(!grown.is_null(), "UC-08: grow must succeed");
    assert_eq!(
        a.state.size_of_alloc(b.ptr),
        0,
        "UC-08: the moved-from block must report no length"
    );
    assert!(!a.state.present(b.ptr), "UC-08: and no presence");
    // The vacated 96-class slot has to be grantable again while nothing else is outstanding in that class.
    let again = a.allocate(96);
    assert!(!again.ptr.is_null(), "UC-08: the class must still serve");
    assert_eq!(
        again.ptr, b.ptr,
        "UC-08: a freed slot must be re-granted, not leaked (`reuse.cpp:26`)"
    );
    assert_eq!(a.state.size_of_alloc(again.ptr), blen, "UC-08: and with the same capacity");
    assert!(a.pop(again.ptr, 0), "UC-08: the re-granted slot frees");
    assert!(a.pop(grown, 0), "UC-08: the grown grant frees");
    assert!(a.pop(keepalive.ptr, 0), "UC-08: the untouched neighbour is unaffected by all of it");
}

/// UC-02's clamp, made *falsifiable in the other direction*: not only must `min(keep, old, n)` bytes survive,
/// the bytes past them must not be written. A `keep` clamp that drops the `old` term (the shape
/// `arena.rs:7194` guards against) copies past the source grant's end and into the destination's tail, which
/// an ordinary prefix check cannot see because the tail is unspecified. It becomes visible if the destination
/// is pre-poisoned, which is arranged by freeing a target-sized grant first and proving `push` re-grants that
/// same address: the sentinel bytes then have to survive verbatim.
#[test]
fn grow_does_not_write_past_min_of_keep_old_and_n() {
    let _s = serialise();
    const TARGET: usize = 8192;
    const SENTINEL: u8 = 0x5C;
    let mut a = Arena::new();

    // A target-sized grant, poisoned, then released so the class cache holds it.
    let spare = a.allocate(TARGET);
    assert!(!spare.ptr.is_null(), "UC-02: setup: a {TARGET}-byte grant must be available");
    let spare_len = a.state.size_of_alloc(spare.ptr);
    // A flat byte, not `pattern`, so the comparison below is against a constant the reader can see.
    unsafe { core::ptr::write_bytes(spare.ptr, SENTINEL, spare_len) };
    assert!(a.pop(spare.ptr, 0), "UC-02: setup: the poison block frees");

    // A small block whose grant is far shorter than TARGET.
    let small = a.allocate(64);
    let old = a.state.size_of_alloc(small.ptr);
    assert!(old < TARGET, "UC-02: setup: the source grant is {old} bytes, well under {TARGET}");
    fill(small.ptr, old, 99);

    let grown = a.resize(small.ptr, TARGET, usize::MAX);
    assert!(!grown.is_null(), "UC-02: grow {old} -> {TARGET} with keep=MAX must succeed");
    assert_eq!(
        grown, spare.ptr,
        "UC-02: precondition of the poison trick: the freed {TARGET} grant is re-granted"
    );
    let len = a.state.size_of_alloc(grown);
    assert!(len >= TARGET, "UC-02: the grown grant reports {len}, need {TARGET}");

    // Bytes [0, old) are the kept prefix...
    check(grown, old, 99, "UC-02: kept prefix");
    // ...and everything past it must be untouched poison. Correct code copies `min(MAX, old, TARGET) == old`
    // bytes, so the tail survives. Dropping the `old` term copies up to `TARGET` bytes and shreds it.
    for i in old..len {
        let got = unsafe { core::ptr::read_volatile(grown.add(i)) };
        assert_eq!(
            got, SENTINEL,
            "UC-02: byte {i} past the kept {old}-byte prefix was overwritten ({got:#04x} != {SENTINEL:#04x}), so resize copied more than min(keep, old, n)"
        );
    }
    assert!(a.pop(grown, 0), "UC-02: the grown block frees once");
    assert!(!a.pop(small.ptr, 0), "UC-02: and the source was released by the move");
}

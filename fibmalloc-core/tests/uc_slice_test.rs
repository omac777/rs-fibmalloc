//! Use-case scenarios, one small test each, mapped 1:1 to the C++ reference tests.
//!
//! Method (the user's, 2026-12-21): *"the small test cases should map 1:1 with any use case scenario
//! described in a system requirements specification. Extract that as the C++ high-level API use cases ...
//! map each into a test case at a high level, then drill them down into lower-level test cases for breadth."*
//! And: *depth is the vertical slice of coverage for one capability; breadth is the horizontal slice across
//! all capabilities.*
//!
//! So this file is deliberately **thin and tall**: one scenario per test, the first test per capability,
//! written against the top of the stack a caller actually touches. Breadth lives elsewhere (the unit tests in
//! `src/arena_test.rs` and `tests/gate_test.rs`); widening each UC into a matrix is the follow-up.
//!
//! # Why these call `Arena` directly and not `malloc`
//!
//! The C++ scenarios run through `abc::malloc` / `abc::free` / `abc::realloc`, which resolve the calling
//! worker's arena through a thread-local boot hook (`malloc-c.hpp`, `__current_arena`). None of that top layer
//! is ported: `fibmalloc-core` has zero `extern "C"`, zero `GlobalAlloc`, no thread-local arena registry
//! (measured 05:34, `lib.rs:15`, `arena.rs:975`). The honest thin slice therefore enters at `Arena`, which is
//! where every one of those C++ scenarios bottoms out anyway. Each mapping below states the substitution.
//!
//! # Serialisation, and why it is mandatory here
//!
//! `src/test_lock.rs` is `pub(crate)` and invisible to an integration test, and the crate cannot export it
//! for a test (`lib.rs` is `no_std`; the lock names `std::sync::Mutex`). The globals this suite touches -
//! `VA_BASE`, `VA_OFFSET`, the region tables (`va.rs:45`-`:68`) - are one per process, so two of these tests
//! granting concurrently would corrupt each other. The local `serialise` below is the same shape as the
//! internal one: a process-wide mutex guard every test holds for its whole body. It costs parallelism and
//! buys determinism, which is the right trade in a suite whose point is provable claims.
//!
//! # Cleanup, and what it now guarantees
//!
//! `Arena` implements `Drop`, which calls `Arena::teardown`, so an arena leaving scope releases its windows,
//! dedicated ranges, spare, standby, and idle descriptors instead of leaking them. UC-09 tests the promise
//! from both sides: the arena's own ledger reaching zero, and a fresh arena re-acquiring the same address.

use fibmalloc_core::arena::Arena;
use fibmalloc_core::config::{FIB_UNIT, FIB_UNITS};
use fibmalloc_core::va;
use std::sync::{Mutex, MutexGuard, OnceLock};

/// One per process, held for the body of every test here. See the module note.
fn serialise() -> MutexGuard<'static, ()> {
    static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();
    let m = SERIAL.get_or_init(|| Mutex::new(()));
    // Poisoning here can only come from a prior test's panic - there are no other lockers - so continuing
    // with the same guard is what `src/test_lock.rs` does and keeps the rest of the suite running.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// UC-01 - *allocate, write every byte, read every byte back, free.*
///
/// Scenario source: `tests/simple.cpp` (`abc::malloc(1024)`, fill `mem[i] = i & 0xFF`, read back,
/// `abc::free`). Requirement rows: API-A01 (malloc promise), API-B01/B03 (alloc/dealloc), API-C04 (failure is
/// a value), API-C05 (the memory really comes from the kernel, not from libc).
///
/// Substitution: `abc::malloc`/`abc::free` -> `Arena::allocate`/`Arena::pop`, for the reason in the module
/// note. This is the full top-to-bottom path: `allocate` -> `push` -> window provisioning -> `va.rs` mapping
/// -> `region.rs` publish -> run slot -> writable memory -> release.
#[test]
fn uc01_alloc_write_read_free() {
    let _s = serialise();
    const SIZE: usize = 1024;
    let mut a = Arena::new();
    let c = a.allocate(SIZE);
    assert!(!c.ptr.is_null(), "UC-01: a booted-on-demand arena must serve {} bytes", SIZE);
    assert!(c.len >= SIZE, "UC-01: grant {} must be at least the request {}", c.len, SIZE);

    unsafe {
        for i in 0..SIZE {
            *c.ptr.add(i) = (i & 0xFF) as u8;
        }
        for i in 0..SIZE {
            assert_eq!(*c.ptr.add(i), (i & 0xFF) as u8, "UC-01: byte {} did not read back", i);
        }
    }
    assert!(a.state.present(c.ptr), "UC-01: the arena must recognise its own live grant");
    assert!(a.pop(c.ptr, 0), "UC-01: freeing a pointer it owns must be accepted");
}

/// UC-02 - *grow an allocation and keep the leading bytes.*
///
/// Scenario source: `tests/realloc.cpp` steps 2-3 (grow 16 -> 16+(i%64) preserving 16 bytes; shrink
/// preserving `shrink_size`) and `tests/rigor/abcmalloc_realloc.cpp`. Requirement rows: API-A03 (realloc
/// promise), API-C02 (liveness proven by the callee).
///
/// Substitution: `abc::realloc` -> `Arena::resize(p, n, keep)`, which is the U10 port of `__arena::resize`
/// (`arena.hpp:1187`-`:1224`). The C++ routes through `__route_*` first; that routing is U12, so this is a
/// resize test, not a realloc test, and is named as such.
#[test]
fn uc02_grow_preserves_content() {
    let _s = serialise();
    let mut a = Arena::new();
    let old = a.allocate(64);
    assert!(!old.ptr.is_null(), "UC-02: base grant");
    unsafe { core::ptr::write_bytes(old.ptr, 0xA5, 64) };

    // `keep` semantics from `arena.rs:7194`: exactly `min(keep, size_of_alloc(p), n)` bytes are copied.
    let grown = a.resize(old.ptr, 4096, 64);
    assert!(!grown.is_null(), "UC-02: growing a live owned block must succeed");
    assert_ne!(grown, old.ptr, "UC-02: a grow past the old length takes a fresh grant");
    unsafe {
        for i in 0..64 {
            assert_eq!(*grown.add(i), 0xA5, "UC-02: kept byte {} did not survive the move", i);
        }
    }
    assert!(a.state.present(grown), "UC-02: the new pointer is the arena's");
    assert!(a.pop(grown, 0), "UC-02: release the grown grant");
}

/// UC-03 - *shrink in place: same pointer, same content, more room reported to no one.*
///
/// Scenario source: `tests/realloc.cpp` step 3 (shrink) - the in-place arm of `__arena::resize`
/// (`arena.hpp:1195`-`:1209`). Requirement rows: API-A03, and the U10 deviation note at `arena.rs:7179`-`:7182`
/// ("the pointer and the contents are unchanged").
///
/// This is the arm the whole function exists for, and the one with no test at HEAD: it must not move, and it
/// must not free the block.
#[test]
fn uc03_shrink_is_in_place_and_keeps_the_block_live() {
    let _s = serialise();
    let mut a = Arena::new();
    let c = a.allocate(FIB_UNIT);
    assert!(!c.ptr.is_null(), "UC-03: base grant");
    let old_len = a.state.size_of_alloc(c.ptr);
    assert_ne!(old_len, 0, "UC-03: own live grant must report a length");
    unsafe { core::ptr::write_bytes(c.ptr, 0x3C, old_len) };

    let same = a.resize(c.ptr, old_len / 2, old_len);
    assert_eq!(same, c.ptr, "UC-03: `n <= old` is the in-place arm (`arena.rs:7172`-`:7182`)");
    unsafe {
        assert_eq!(*same, 0x3C, "UC-03: first byte intact after in-place shrink");
        assert_eq!(*same.add(old_len - 1), 0x3C, "UC-03: last byte intact");
    }
    assert!(a.state.present(same), "UC-03: an in-place shrink must not free anything");
    assert!(a.pop(same, 0), "UC-03: still freeable exactly once");
    assert!(!a.pop(same, 0), "UC-03: and not freeable twice");
}

/// UC-04 - *a foreign pointer is refused, never adopted.*
///
/// Scenario source: `tests/broad.cpp` declared scope ("edge cases: zero allocation, NULL pointers, boundary
/// conditions") and `tests/doctor/wild.cpp` (wild-pointer handling). Requirement rows: API-C02 (ownership
/// proven by the callee - the port's strongest safety claim), API-A04 (free of a foreign pointer is not UB).
///
/// The C++ test that most nearly matches is `doctor/wild.cpp`, which cannot be run here (upstream does not
/// build on riscv64), so the scenario is taken from its stated intent and the negative assertions already
/// proven correct in `src/arena_test.rs:10187`-`:10208`.
#[test]
fn uc04_second_arena_refuses_a_foreign_block() {
    let _s = serialise();
    let mut a = Arena::new();
    let mut b = Arena::new();
    assert!(a.boot() && b.boot(), "UC-04: both arenas provisioned");
    let ca = a.allocate(FIB_UNIT);
    assert!(!ca.ptr.is_null(), "UC-04: grant from a");

    // `b` sees the same address space but must not see the ownership.
    assert_eq!(b.state.size_of_alloc(ca.ptr), 0, "UC-04: foreign block reports no length");
    assert!(!b.state.present(ca.ptr), "UC-04: foreign block is not present");
    assert!(!b.pop(ca.ptr, 0), "UC-04: foreign free is refused, not accepted");
    // `a` still owns it after `b` was asked: a refusal must have no side effects.
    assert!(a.state.present(ca.ptr), "UC-04: the refusal must not have touched a's metadata");
    assert!(a.pop(ca.ptr, 0), "UC-04: the owner can still free it");
}

/// UC-05 - *zero-size and null requests are values, not errors.*
///
/// Scenario source: `tests/broad.cpp` edge cases; the C ABI contract in `malloc-c.hpp` and `abc::alloc`
/// (`malloc.hpp:199`-`:205`: `size == 0` returns null). Requirement rows: API-A01 (n=0), API-C04.
///
/// Note the polarity difference, which is upstream's and is pinned here rather than smoothed over: the C++
/// `alloc(0)` yields a null pointer, while the port's `allocate(0)` yields `Chunk::EMPTY` (whose `ptr` is
/// null, `arena.rs:6561`-`:6563`), and `pop(null)` *succeeds* (`arena.rs:6962`-`:6964`, porting `:1095`).
#[test]
fn uc05_zero_and_null_are_not_errors() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot(), "UC-05: booted, so an empty result is a choice not a failure");
    let c = a.allocate(0);
    assert!(c.ptr.is_null(), "UC-05: `allocate(0)` is the empty chunk (`arena.rs:6562`)");
    assert_eq!(c.len, 0, "UC-05: with no length");
    assert!(a.pop(core::ptr::null_mut(), 0), "UC-05: `pop(null)` is success (`:1095`)");
    assert!(!a.ts_pop(core::ptr::null_mut(), 0), "UC-05: `ts_pop(null)` is not (`:1122`)");
    assert!(!a.gate.is_active(), "UC-05: no path here leaks the owner scope");
    // resize(null, n) is documented as a plain allocation (`arena.rs:7143`-`:7147`).
    let p = a.resize(core::ptr::null_mut(), 128, 0);
    assert!(!p.is_null(), "UC-05: resize from null allocates");
    assert!(a.pop(p, 0), "UC-05: and the result is a real grant");
}

/// UC-06 - *usage is reported, and reporting does not change anything.*
///
/// Scenario source: `tests/core/abcmalloc_info.cpp` (`abc::musage()`, per-class `musage<class>()`).
/// Requirement rows: API-B07 (musage), API-C09 (introspection safe from another thread).
///
/// `total_usage` is `mapped_bytes` (`arena.rs:6184`-`:6187`), i.e. the committed footprint, so the promise
/// under test is "nonzero once windows exist, and monotone across allocation".
///
/// Corrected 2026-12-21 after the review (defect 2, confirmed by dromedary
/// at 06:26): an earlier revision asserted the side-effect-free clause as **self-equality** -
/// `assert_eq!(a.available_buffer(), a.available_buffer())` and
/// `assert_eq!(a.size_of_alloc(p), a.size_of_alloc(p))`. Those are tautologies: they compare an expression
/// against itself and cannot fail whatever the code does, so they were a false PASS on the requirement. What a
/// side-effect-free claim actually needs is a snapshot of the state a query could plausibly change, taken
/// before and after the query, and a diff. That is what this now does.
#[test]
fn uc06_usage_is_reported_and_queries_are_side_effect_free() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot(), "UC-06: boot maps the initial window");
    let before = a.state.total_usage();
    assert_ne!(before, 0, "UC-06: a booted arena has committed bytes");

    let c = a.allocate(FIB_UNIT);
    assert!(!c.ptr.is_null(), "UC-06: a page request must be served");
    let after = a.state.total_usage();
    assert!(after >= before, "UC-06: footprint cannot shrink because a query happened");

    // The snapshot a query could falsify: the four read-only introspectors' values for two pointers (one
    // ours, one not), the liveness and provenance answers, the gate's owner flag, and the footprint.
    let foreign = std::ptr::null_mut();
    #[rustfmt::skip]
    let snap = |a: &Arena| {
        (
            a.state.total_usage(),
            a.state.available_buffer(),
            a.state.size_of_alloc(c.ptr),
            a.state.shared_size_of_alloc(c.ptr),
            a.state.size_of_alloc(foreign),
            a.state.present(c.ptr),
            a.state.has_provenance(c.ptr),
            a.gate.is_active(),
        )
    };
    let first = snap(&a);
    // Six full rounds of every query. A query with a side effect moves one of these eight values.
    for _ in 0..6 {
        let _ = snap(&a);
    }
    assert_eq!(
        snap(&a),
        first,
        "UC-06: nine queries in a row moved none of: usage, available_buffer, \n         size_of_alloc (ours and null), shared_size_of_alloc, present, has_provenance, gate ownership"
    );
    // The wrapper identity, which *is* a real comparison: two different functions, one contract
    // (`arena.rs:6164`-`:6170` transcribing `:1140`). Asserted once, not as `x == x`.
    assert_eq!(
        first.3, first.2,
        "`shared_size_of_alloc` is `size_of_alloc` (`:1140`) and must agree"
    );
    assert_eq!(first.4, 0, "UC-06: a null pointer is nobody's allocation and reads as 0");
    assert!(first.5, "UC-06: our own live grant reads as present");
    assert!(a.pop(c.ptr, 0), "UC-06: the queries did not consume the grant");
    // And after the release the queries are still inert, i.e. the read path did not leave a stale answer
    // behind for a block that is gone.
    let post = snap(&a);
    assert_eq!(post.2, 0, "UC-06: a released block reports no length");
    assert!(!post.5, "UC-06: and it is not present");
    for _ in 0..3 {
        let _ = snap(&a);
    }
    assert_eq!(snap(&a), post, "UC-06: queries remain side-effect free on a released pointer");
}

/// UC-07 - *grants honour the alignment the class promises.*
///
/// Scenario source: `tests/alignment.cpp` (`is_aligned(ptr, a)` over a ladder of alignments),
/// `tests/rigor/abcmalloc_c_aligned.cpp`, `tests/rigor/abcmalloc_align_predicate.cpp`.
/// Requirement rows: API-A05 (alignment family - the entry point is absent, so this tests the guarantee the
/// entry point would have to deliver), API-C06 (layout is compile-time checkable).
#[test]
fn uc07_page_class_grants_are_page_aligned() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    for n in [FIB_UNIT, FIB_UNIT * 4, FIB_UNIT * 16] {
        let c = a.allocate(n);
        assert!(!c.ptr.is_null(), "UC-07: request {n} must be served");
        let addr = c.ptr as usize;
        assert_eq!(
            addr % FIB_UNIT,
            0,
            "UC-07: a >= page request is page-aligned (addr {:#x})",
            addr
        );
        assert!(c.len >= n, "UC-07: grant {} covers request {}", c.len, n);
        assert!(a.pop(c.ptr, 0), "UC-07: release {n}");
    }
}

/// UC-08 - *freeing makes a block available again.*
///
/// Scenario source: `tests/fib/reuse.cpp` and `tests/fib/spare.cpp` (a released slot is handed back),
/// `tests/core/abcmalloc_leak.cpp` (alloc/free churn). Requirement rows: API-B03 (dealloc), API-C07 (memory
/// is genuinely returned to the allocator, not just forgotten).
///
/// The C++ asserts exact slot reuse. Kept here as churn plus "every grant is distinct while live", which is
/// the part that catches a free path that never returns anything to circulation: a broken `release` shows up
/// as exhaustion or an aliased grant long before a leak test could see it.
#[test]
fn uc08_churn_alloc_and_free_without_aliasing() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    const N: usize = 64;
    let mut live = [core::ptr::null_mut::<u8>(); N];
    for round in 0..4 {
        for slot in live.iter_mut() {
            let c = a.allocate(96);
            assert!(!c.ptr.is_null(), "UC-08: round {round} exhausted on a 96-byte request");
            *slot = c.ptr;
        }
        // While a set is live, no two grants may overlap. A free path that handed out a live slot aliases.
        for i in 0..N {
            for j in (i + 1)..N {
                assert_ne!(live[i], live[j], "UC-08: round {round} aliased slots {i} and {j}");
            }
        }
        for slot in live.iter_mut() {
            assert!(a.pop(*slot, 0), "UC-08: round {round} refused a pointer it just handed out");
            *slot = core::ptr::null_mut();
        }
    }
    // And the arena still works after 256 free/re-grant cycles.
    let c = a.allocate(96);
    assert!(!c.ptr.is_null(), "UC-08: arena still serves after churn");
    assert!(a.pop(c.ptr, 0));
}

/// UC-09 - *the whole heap can be handed back.*
///
/// Scenario source: `tests/fib/teardown.cpp` (destroy an arena after use), `tests/leak.cpp`, and the C++
/// destructor `~__arena()` which opens with `__remote_drain()` (`arena.hpp:866`). Requirement rows: API-C07
/// (memory returned to the OS is provably unused). API-C08 (cross-thread free) stays out of reach: U12's remote
/// drain is not ported, which is why `teardown` asserts `pending == 0`.
///
/// Three halves, each deterministic and every-test-serialised (see `serialise`):
///
/// 1. The ledger. `teardown` on an arena that holds windows, a dedicated range, and a parked spare drives
///    `total_usage` to zero and empties every list. A parked spare is required here: the earlier version
///    asserted `spare.base.is_null()` on an arena that never parked one, so removing `release_spare` from
///    `teardown` still passed - a false green this rewrite closes.
/// 2. The address. A released reservation-backed region returns to `va`'s LIFO stack, so the next
///    `va::carve(FIB_UNIT)` yields the freed spare base exactly. This sees the `region::unback` that clearing
///    the field does not: a body that nulled `spare` without unbacking passes half 1 and fails here.
/// 3. The destructor. Same address test after a scope-exit drop with no explicit call, which is the promise
///    `Drop` exists for. The prior version used "a fresh arena re-acquires the same address", measured flaky
///    (a fresh arena does not necessarily re-grant a released VA); the LIFO carve is the reliable form.
#[test]
fn uc09_arena_teardown_returns_its_memory() {
    let _s = serialise();
    assert!(core::mem::needs_drop::<Arena>(), "UC-09: scope-exit handback needs a destructor");
    let mut a = Arena::new();
    assert!(a.boot(), "UC-09: the teardown scenario needs a footprint to release");
    let c = a.allocate(FIB_UNIT);
    assert!(!c.ptr.is_null(), "UC-09: and a grant taken from it");
    assert!(a.state.total_usage() > 0, "UC-09: a booted arena reports committed bytes");

    // Park a spare so the `release_spare` leg of teardown is actually exercised. `region::back`'s whole-window
    // shape is what `discard_window(recycle = true)` reaches only when `trim` is set, and `trim` is set by the
    // unit layer, so this seam is driven by hand exactly as the matrix cell does (measured: a bare
    // `prepare_window` leaves `trim` false and parks nothing).
    // SAFETY: `a` is booted; the window is this arena's own head, live, owner thread.
    let spare_base = unsafe {
        assert!(a.state.prepare_window(FIB_UNITS, 12u8), "UC-09: the spare leg needs a window");
        let mut head = a.state.windows.expect("UC-09: prepare_window linked the window");
        let w = head.as_mut();
        assert_eq!(
            w.region.bytes,
            FIB_UNITS * FIB_UNIT,
            "UC-09: the discarded window must be a full spare shape"
        );
        let base = w.region.base;
        w.trim = true;
        a.state.discard_window(w, true);
        assert_eq!(
            a.state.spare.base, base,
            "UC-09: recycle = true must hand the window's region to the spare"
        );
        assert!(!a.state.spare.base.is_null(), "UC-09: the spare is parked before teardown");
        base
    };

    a.teardown();

    // Half 1: the ledger.
    assert_eq!(a.state.total_usage(), 0, "UC-09: every mapped byte is handed back");
    assert!(a.state.windows.is_none(), "UC-09: no window survives teardown");
    assert!(a.state.large.is_none(), "UC-09: no dedicated range survives");
    assert!(a.state.standby.is_none(), "UC-09: no half-prepared window survives");
    assert!(a.state.idle_window.is_none(), "UC-09: idle descriptors are unmapped, not parked");
    assert!(a.state.idle_direct.is_none(), "UC-09: and the dedicated idle list too");
    assert!(a.state.spare.base.is_null(), "UC-09: the spare is released, not retained");
    a.teardown();
    assert_eq!(a.state.total_usage(), 0, "UC-09: a second pass must not double-free");

    // Half 2: the released spare address is the top of the va stack (the unback ran, not just the field clear).
    assert!(
        va::carve(FIB_UNIT) == spare_base,
        "UC-09: teardown did not return the parked spare's address {spare_base:p} to the va stack (a body that \
         cleared `spare` without region::unback passes the ledger half and fails here)"
    );

    // Half 3: the destructor does the same with no explicit call. The prior form (a fresh arena re-acquires the
    // same allocation address) was measured flaky, so the handback is witnessed through the LIFO stack instead.
    let dropped_spare = {
        let mut b = Arena::new();
        assert!(b.boot(), "UC-09: the dropped arena needs a footprint");
        // SAFETY: b's own just-published head window, live, owner thread.
        let base = unsafe {
            assert!(b.state.prepare_window(FIB_UNITS, 12u8), "UC-09: the drop leg needs a window");
            let mut head = b.state.windows.expect("UC-09: linked");
            let w = head.as_mut();
            let base = w.region.base;
            w.trim = true;
            b.state.discard_window(w, true);
            base
        };
        drop(b); // runs teardown -> release_spare -> drop_spare -> unback, with no explicit call
        base
    };
    assert!(
        va::carve(FIB_UNIT) == dropped_spare,
        "UC-09: dropping an arena with a parked spare did not return its address {dropped_spare:p}: the \
         destructor's release path did not run"
    );
}

/// UC-10 - *a zeroed grant arrives cleared across the extent the arena committed.*
///
/// Scenario source: `is_zeroed.cpp:24-38` (recycled grant read back all-zero, byte by byte) and
/// `abi/standalone.c:13-14` (`calloc(32, 1)` with `p[31] == 0`), which is the shape of the promise: an object
/// array, not one byte.
/// Requirement rows: P4, UC-10, API-C02-adjacent (`push_zeroed`).
///
/// Altitude, stated because it is the whole reason this test exists: the level-0 file enters at `Arena`, and
/// `fibmalloc/tests/uc10_calloc_sam.rs` enters at the facade `Allocator::alloc_zeroed`. Per the dashboard rule
/// (README: `S` is a level-0 scenario here; a facade test proves an entry, which is `E`), the promise is only
/// credited as a scenario when something runs it at core. So this is the core half: `Arena::push_zeroed`, no
/// facade, no ABI, no `GlobalAlloc`.
///
/// Substitution, the same one UC-01..UC-09 make: upstream's `calloc` resolves the calling worker's arena through
/// a thread-local boot hook. That layer is not ported (`D2` is unratified), so the scenario enters at the arena
/// the C++ call bottoms out in. What it does *not* substitute away is the interesting part of the promise:
/// upstream zeroes `mem.len` (`micron::bzero(mem.ptr, mem.len)`), not the requested size, so the extent asserted
/// below is the grant the arena committed, which is wider than what was asked.
///
/// The width is deliberate rather than incidental. A request below a page cannot separate "clear the grant" from
/// "clear one page", because the two are the same expression at that size, and that is exactly the gap that made
/// two width mutants survive a core-unit battery. Here the grant is measured above `4096`, so a short clear
/// leaves a byte that this test reads.
#[test]
fn uc10_zeroed_grant_is_cleared_across_its_committed_extent() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot(), "UC-10: booted, so a null grant would be a refusal not an absence");

    // 1. Take and dirty an extent, then hand it back, so the next grant is recycled memory and not a page the
    //    OS happened to deliver as zeros. This is the half of `is_zeroed.cpp` that a fresh allocation cannot test.
    //
    // The request is deliberately *not* a rung size. Measured: `push_zeroed(8192)` commits exactly 8192, so a
    // request that lands on the Fibonacci ladder has no extent past it, and the byte-width claim below would have
    // no subject. 5000 sits between rungs, so the committed grant is wider than what was asked.
    let n = 5_000;
    let first = a.push_zeroed(n);
    assert!(
        !first.ptr.is_null(),
        "UC-10: a legitimate zeroed request must not fail in a booted arena"
    );
    assert!(
        first.len > n,
        "UC-10: this scenario needs a grant wider than the request to test the grant-width claim; measured {} for request {n}",
        first.len
    );
    assert!(
        first.len > 4096,
        "UC-10: and above a page, or a one-page clear is indistinguishable from a whole-grant clear; measured {}",
        first.len
    );
    unsafe { core::ptr::write_bytes(first.ptr, 0xA5, first.len) };
    assert!(a.pop(first.ptr, 0), "UC-10: the owner accepts its own grant back");

    // 2. Ask again. Reuse is what makes the zeroing load-bearing: without it the recycled extent comes back filthy.
    let again = a.push_zeroed(n);
    assert_eq!(again.ptr, first.ptr, "UC-10: expected the freed extent back, not a fresh one");
    assert_eq!(again.len, first.len, "UC-10: and the same committed extent");
    let bytes = unsafe { core::slice::from_raw_parts(again.ptr, again.len) };
    let dirty = bytes.iter().filter(|&&b| b != 0).count();
    assert_eq!(dirty, 0, "UC-10: {dirty} of {} committed bytes survived as non-zero", again.len);
    // Tail past the request, which is the part a request-width clear would leave dirty. Safe to index because
    // the assertion above pins `len > n`.
    assert_eq!(bytes[again.len - 1], 0, "UC-10: last committed byte not cleared");
    assert_eq!(bytes[n], 0, "UC-10: first byte past the request not cleared");

    // 3. Writability: a zeroed grant is still a grant.
    unsafe { core::ptr::write_bytes(again.ptr, 0x5C, again.len) };
    assert_eq!(unsafe { *again.ptr }, 0x5C, "UC-10: the cleared extent is writable");
    assert!(a.pop(again.ptr, 0), "UC-10: and freeable");

    // 4. The documented degenerate answers, at core. `push(0)` falls through to `allocate(0)` and the empty
    //    chunk, so a zero request is the empty chunk rather than an error (`arena.rs:7521`-`:7524`).
    let z = a.push_zeroed(0);
    assert!(z.ptr.is_null() && z.len == 0, "UC-10: `push_zeroed(0)` is the empty chunk");
    assert!(!a.gate.is_active(), "UC-10: no path here leaks the owner scope");
}

/// UC-13 - *pre-warm a worker's arena before the latency-critical loop.*
///
/// Scenario source: README `:214` (`__boot_abcmalloc()` pre-maps a worker's first window so the hot loop does
/// not pay for it), requirement P8. The C++ reaches this through a thread-local boot hook (`__current_arena`)
/// that is not ported; the honest substitution is the `Arena::boot` / `Heap::boot` entry that *is* ported, which
/// is where `__boot_abcmalloc` bottoms out anyway (see the module note).
///
/// The promise is about *when* the mapping happens, not whether an allocation succeeds, so the witness is the
/// backing byte count around the loop rather than the returned pointers:
///   * Control: an unbooted arena maps nothing (`window_count == 0`, `mapped_bytes == 0`); its first `allocate`
///     pays for provisioning, so `mapped_bytes` jumps from 0 to one window.
///   * Pre-warm: `boot()` moves that jump before the loop. After boot, `window_count == 1` and `mapped_bytes`
///     is already one window; a run of grants that fit the warmed window leaves `mapped_bytes` flat, so the hot
///     loop does no mapping. `INITIAL_WINDOWS` is 1 on this profile (`[c298]`, `BYTES_PER_WORKER` 0), which is
///     why boot provisions exactly one window here; the byte-budget curve behind that count is `initial_windows`
///     in `config.rs`, tested at level 0 against non-shipped budgets.
///   * Memo: `boot()` is idempotent, so calling it again is not a second provision.
#[test]
fn uc13_boot_prewarms_the_first_window_so_the_hot_loop_maps_nothing() {
    let _s = serialise();
    let map = |a: &Arena| a.state.mapped_bytes.load(std::sync::atomic::Ordering::Relaxed);
    // One maximal window's backing, measured at `boot_provisions_one_window_and_leaves_the_demand_loop_at_the_end`:
    // a layout-0 window from `prepare_window(FIB_UNITS, 0)` maps 61_440 bytes.
    const ONE_WINDOW: usize = 61_440;

    // --- Control: without boot the arena is unbacked and the *first allocation* pays for provisioning.
    {
        let mut a = Arena::new();
        assert_eq!(a.state.window_count, 0, "UC-13 control: fresh arena has no window");
        assert_eq!(map(&a), 0, "UC-13 control: and maps nothing until first use (`[c298]`)");
        let c = a.allocate(FIB_UNIT);
        assert!(!c.ptr.is_null(), "UC-13 control: allocate still succeeds (lazy boot)");
        assert!(a.state.provisioned, "UC-13 control: allocate booted the arena itself");
        assert_eq!(
            map(&a),
            ONE_WINDOW,
            "UC-13 control: the mapping cost landed inside the first allocate"
        );
        a.teardown();
    }

    // --- Pre-warm: boot pays for the window up front, then the loop is served from it with no new mapping.
    let mut a = Arena::new();
    assert_eq!(map(&a), 0, "UC-13: pre-warm starts unbacked");
    assert!(a.boot(), "UC-13: boot must succeed on an idle arena");
    assert!(a.state.provisioned, "UC-13: boot sets the memo flag (`[arena-boot-10]`)");
    assert_eq!(
        a.state.window_count, 1,
        "UC-13: one window provisioned (`INITIAL_WINDOWS` = 1 here)"
    );
    assert_eq!(map(&a), ONE_WINDOW, "UC-13: the window is backed *before* the loop");

    // The hot loop: page-sized whole grants, which fit the warmed window. A rank-0/1 grant runs through
    // `reserve_run`, whose provisioning arm is gated on `provisioned` - the very flag boot just set - so these
    // allocations also exercise the downstream effect of the pre-warm, not merely the mapped bytes.
    let mut kept = Vec::new();
    for _ in 0..6 {
        let c = a.allocate(FIB_UNIT);
        assert!(!c.ptr.is_null(), "UC-13: a warmed grant must be served, not refused");
        assert_eq!(map(&a), ONE_WINDOW, "UC-13: no new mapping while the warmed window has room");
        kept.push(c);
    }

    // Idempotence: a second boot is the memo returning true, not another provision.
    let before = (a.state.window_count, map(&a));
    assert!(a.boot(), "UC-13: second boot is true, not a failure");
    assert_eq!((a.state.window_count, map(&a)), before, "UC-13: and it provisions nothing further");

    for c in kept {
        assert!(a.pop(c.ptr, 0), "UC-13: the warmed grants are freeable");
    }
    a.teardown();
    assert_eq!(map(&a), 0, "UC-13: teardown hands the pre-warmed window back");
}

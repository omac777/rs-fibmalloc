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
//! `src/arena_test.rs` and `tests/gate_test.rs`); widening each UC into a matrix is the follow-up, tracked in
//! `API-REQUIREMENTS-sam.md` §5.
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
//! # Cleanup, and the hole it papers over
//!
//! There is no `Drop for Arena` (U11/U12 not landed), so each test leaks its windows at scope end. That is
//! what the C++ `fib/teardown.cpp` exercises and we cannot yet exercise; UC-09 records the promise as a known
//! gap rather than testing something weaker and calling it coverage.

use fibmalloc_core::arena::Arena;
use fibmalloc_core::config::FIB_UNIT;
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
/// Corrected 2026-12-21 after the audit (`docs-sam/api-crust-rtm-sam.md` §7.1 defect 2, confirmed by dromedary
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
/// destructor `~__arena()` which opens with `__remote_drain()` (`arena.hpp:866`).
/// Requirement rows: API-C07 (memory returned to the OS is provably unused), API-C08 (cross-thread free).
///
/// **Recorded as a gap, not tested.** There is no `Drop for Arena`, `remote_drain`/`consume`/`drain_inbox`
/// are U12 (0 of 8 names landed), and `freeze`/`reset_page` are U11. The only honest assertion available
/// today is the negative one the README already makes: no teardown path exists, so a caller cannot return an
/// arena's memory at all. Writing a test that "passes" by draining internals through `#[doc(hidden)]` hooks
/// would be exactly the weak-test failure this project has been correcting, so it is a `#[ignore]`d stub that
/// names its unblocking condition instead.
#[test]
#[ignore = "blocked on U11 (freeze/reset_page) and U12 (remote drain); see uc09_gap_arena_has_no_destructor"]
fn uc09_arena_teardown_returns_its_memory() {
    // On unblock: allocate a known footprint, drop the Arena, assert the mapping is gone and that a fresh
    // arena can re-acquire the same VA range. Two-sided, like the C++ teardown test.
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot(), "UC-09: the teardown scenario needs a footprint to release");
    let before = a.state.total_usage();
    assert!(before > 0, "UC-09: a booted arena reports committed bytes");
    // `drop(a)` is deliberately absent here while `Arena: !Drop`: it would be a no-op, and clippy says so.
    // `uc09_gap_arena_has_no_destructor` below asserts the absence instead, and fails when it changes.
    // (the unmapping assertion itself needs the mmap probe from C-06 / H-12)
}

/// **UC-09 gap sentinel, and it runs.** The scenario above cannot assert the mapping disappears, because
/// `Arena` does not implement `Drop` — there is no destructor to return memory, so no drop statement belongs
/// in the ignored test either. Asserting the *absence* is stronger than a comment claiming it: the moment
/// U11/U12 land `Drop` and this flips, this test fails and forces the real scenario above to be un-ignored.
/// Negative space, made testable.
#[test]
fn uc09_gap_arena_has_no_destructor() {
    let _s = serialise();
    assert!(
        !core::mem::needs_drop::<Arena>(),
        "Arena grew a destructor: UC-09 teardown now exists, so un-ignore \
         uc09_arena_teardown_returns_its_memory and delete this sentinel"
    );
}

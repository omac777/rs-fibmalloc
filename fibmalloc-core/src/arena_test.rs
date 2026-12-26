//! U1 layout/hint tests for [`super::arena`]: the golden hint slots, the `run_hint` tag semantics, the fresh
//! state's field-by-field initialisers, and the derived counts.
//!
//! Every expected number below was obtained by **measuring**, not by reasoning, and the derivation of each is
//! written next to it. That matters more here than in a normal module: the layout this file asserts is the
//! premise for twelve later sub-units, and an assertion whose expected value came from the same (possibly
//! wrong) mental model as the code proves nothing.
//!
//! ```text
//! cargo test -p fibmalloc-core arena_test -- --nocapture     # the measured sizes, as a record
//! ```

use super::*;
// The rest (size_of, align_of, NonNull, the config constants, Magazine, Window, Direct, MpscFreeQueue, Gate)
// arrive through the glob, which picks up arena.rs's own `use` declarations.
use crate::config::{FIB_HEAD, FIB_RZ, RUN_BATCH, RUN_SLOTS};
use crate::runs::{BatchMagazine, CLASS_MAGAZINES, StackMagazine};
use crate::test_lock::serialise;
use crate::topology::RANK_COUNT;

/// A `NonNull<Run>` that is never dereferenced. Every use in this file either stores it or compares it, which
/// is inside [`remember_hint`]'s contract: its `r` clause bites only when a hint is later *followed*
/// (`__hint_pop` dereferences at [arena_test-top-1]), and nothing here follows one.
fn run_sentinel() -> NonNull<Run> {
    NonNull::<Run>::dangling()
}

/// The pages in one window: `__sheet_align / __fib_unit`, i.e. 2 MiB / 4 KiB = 512.
const PAGES_PER_WINDOW: usize = SHEET_ALIGN / FIB_UNIT;

/// The low byte of the golden-ratio multiplier in [arena_test-run-sentinel-1]. Derived here from the literal rather than typed as a
/// magic number, so a change to the hash is visible as a change in this constant instead of a silent failure.
const WINDOW_SLOT_STRIDE: usize = (0x9e37_79b9usize) & 0xff;

#[test]
fn measured_layout() {
    // The four `#[repr(C)]` types U1 owns, and the two derived tables. Values are the ones the const guards at
    // the foot of arena.rs pin; restated as runtime asserts so a failure names the type instead of only the
    // line, and so `--nocapture` runs leave a record of this profile's sizes.
    assert_eq!(size_of::<RunHint>(), 16, "run_hint: uintptr tag + run pointer ([c25])");
    assert_eq!(align_of::<RunHint>(), 8, "the alignas(64) is on the array, not the element");
    assert_eq!(size_of::<HintTable>(), 4096, "256 * 16, [c26]");
    assert_eq!(align_of::<HintTable>(), 64, "alignas(64) on the declarator");
    assert_eq!(size_of::<HotSlot>(), 24, "last_slot: 8 + 8 + 4 + 1 padded to 8 ([c27])");
    assert_eq!(align_of::<HotSlot>(), 8);
    assert_eq!(size_of::<Chunk>(), 16, "__chunk<byte>: ptr + len ([c28])");
    assert_eq!(
        align_of::<Chunk>(),
        16,
        "alignas(16) on the micron struct, not a padding coincidence"
    );
    // Literal, and deliberately not `143 * 16`: the product form restates the array-size law against the two
    // assertions above and so cannot fail. 2288 is the figure the C++ probe produced. Caveat recorded in
    // `Chunk`'s doc: dropping `align(16)` leaves this array at 2288 anyway, so the alignment assertion above is
    // the one that actually guards that mistake.
    assert_eq!(size_of::<[Chunk; LAST_TEMPORAL_LEN]>(), 2288);
    assert_eq!(core::mem::offset_of!(Chunk, ptr), 0);
    assert_eq!(core::mem::offset_of!(Chunk, len), 8);

    // The whole arena. A range, not an equality: the embedded non-repr(C) types can move with a runs.rs edit.
    // The lower bound is a literal 4096 rather than `size_of::<HintTable>()`, because `Arena` embeds a
    // `HintTable` by value (the `hints` field), so the comparison against it holds by construction.
    let arena = size_of::<Arena>();
    assert!(arena > 4096, "must exceed the hint table it embeds");
    assert!(arena < (1 << 20));
    println!(
        "size_of Arena = {arena}  state = {}  hints = {}  inbox = {}",
        size_of::<ArenaState>(),
        size_of::<HintTable>(),
        size_of::<MpscFreeQueue<64>>()
    );
    println!(
        "recent = {} bytes over {CLASS_MAGAZINES} magazines",
        size_of::<[Magazine; CLASS_MAGAZINES]>()
    );
}

#[test]
fn hint_index_golden_values() {
    // Measured with an independent re-implementation of [arena_test-hint-index-golden-values-1], not by evaluating hint_index against
    // itself. Each row is (page, expected slot) and the reason the row is interesting.
    let golden: &[(usize, u32)] = &[
        (0, 0), // window 0, page 0: the empty mix leaves the low bits alone
        (1, 1), // window 0: identity map over the first 256 pages
        (3, 3),
        (255, 255),  // last page whose index still fits the table directly
        (256, 0),    // wraps inside window 0, because the mask is all that separates it from 0
        (511, 255),  // last page of window 0
        (512, 185),  // first page of window 1: the mix moves it off slot 0
        (515, 186),  // window 1, offset 3
        (1024, 114), // window 2
        (1536, 43),  // window 3
        (2048, 228), // window 4
        (4096, 200), // window 8
        (6144, 172), // window 12
        (8192, 144), // window 16
    ];
    for &(page, want) in golden {
        assert_eq!(hint_index(page), want, "page {page} (window {})", page / PAGES_PER_WINDOW);
    }

    // The same slots from the byte addresses a caller would actually pass, i.e. the division at [arena_test-hint-index-golden-values-2] folded
    // in. 0x200000 is the first sheet-aligned window base at this profile.
    for &(addr, page, want) in
        &[(0x200000usize, 512, 185), (0x203000, 515, 186), (0x400000, 1024, 114)]
    {
        assert_eq!(addr / FIB_UNIT, page, "page derivation for {addr:#x}");
        assert_eq!(hint_index(page), want);
    }
}

#[test]
fn hint_index_maps_window_zero_identically() {
    // In window 0 the quotient is 0, so the mix contributes nothing and the low bits of the page are the slot.
    // Consequence: inside one window the table is a direct page map, which is the property `__hint_pop` leans
    // on for locality, and it is exactly what a "just use page % hint_count" simplification would also give -
    // i.e. the difference between the two only shows up *across* windows, see the next test.
    for page in 0..PAGES_PER_WINDOW {
        assert_eq!(hint_index(page) as usize, page % HINT_COUNT, "window-0 page {page}");
    }
}

#[test]
fn hint_index_spreads_windows_but_would_not_without_the_mix() {
    // The C++ comment at [arena_test-hint-index-spreads-windo-1] states the purpose of the multiply: "provisioned runs often start at the same
    // offset". Both halves of that claim are testable, and the negative half is the one that would otherwise
    // go unnoticed: if `window` were dropped the function would still look reasonable and still pass every
    // single-window test.
    let base_slot = hint_index(0);
    let mut slots = [0u32; HINT_COUNT];
    for window in 0..HINT_COUNT {
        let slot = hint_index(window * PAGES_PER_WINDOW);
        slots[slot as usize] = slot;
    }
    // 1. Spread: offset-0 pages of successive windows step by the multiplier's low byte, mod the table size.
    //    Verified against `(window * 185) % 256` rather than against the function.
    for window in 0..HINT_COUNT {
        assert_eq!(
            hint_index(window * PAGES_PER_WINDOW) as usize,
            (window * WINDOW_SLOT_STRIDE) % HINT_COUNT,
            "window {window} offset 0"
        );
    }
    // 2. Bijection: the stride is odd, so it is coprime with 256 and the first 256 windows occupy all 256
    //    slots. That is the strong form of "spread" - no collisions at this offset at all.
    assert_eq!(WINDOW_SLOT_STRIDE, 185);
    // A compile-time fact about the stride, not a runtime one: if it were even the loop below would still pass
    // for the windows it visits, so checking it at build time is strictly stronger than checking it per-run.
    const { assert!(WINDOW_SLOT_STRIDE % 2 == 1, "an even stride would not be a permutation") };
    assert_eq!(
        slots[..HINT_COUNT].iter().enumerate().filter(|&(i, &v)| v as usize != i).count(),
        0,
        "slots[w] == w, so every slot was hit exactly once"
    );

    // 3. The counterfactual, stated as a fact about the hash's inputs: without the xor the sheet-aligned base
    //    of every window would hash to the same slot, because 512 pages is a whole multiple of the 256-entry
    //    table. One slot for the whole heap. Window 0 is skipped because mixed and unmixed agree there by
    //    construction - the quotient is 0, so the mix xor's in nothing - and that agreement is asserted
    //    separately at the top of this test.
    let no_mix = |page: usize| (page & (HINT_COUNT - 1)) as u32;
    assert_eq!(no_mix(0), 0);
    for window in 1..64 {
        assert_eq!(
            no_mix(window * PAGES_PER_WINDOW),
            0,
            "unmixed: window {window} collapses onto slot 0"
        );
        assert_ne!(hint_index(window * PAGES_PER_WINDOW), no_mix(window * PAGES_PER_WINDOW));
    }
    assert_eq!(base_slot, 0);
}

#[test]
fn remember_hint_stores_page_plus_one() {
    // [arena_test-remember-hint-stores-pag-1]: `hints[hint_index(page)] = { page + 1, r }`. The tag is the *allocation's* page plus one
    // not the window base, not a run address, not a timestamp. A real buffer backs `p` so the live-pointer
    // clause of the contract is actually satisfied rather than asserted.
    let mut table = HintTable::new();
    let buf = [0u8; 4096];
    let r = run_sentinel();

    // First, the contract as a property over a real stack address: wherever `p` points, the entry must land in
    // `hint_index(addr / FIB_UNIT)` with `tag == addr / FIB_UNIT + 1`. Deriving the expected slot from the
    // pointer rather than naming it is what makes this a test - a bug in the division or the slot choice shows
    // up even though the address itself is arbitrary.
    let real_page = buf.as_ptr() as usize / FIB_UNIT;
    // SAFETY: `buf` is a live 4 KiB object containing the pointer, and `r` is stored, never followed.
    unsafe { remember_hint(&mut table, buf.as_ptr(), r) };
    let got = table.peek(hint_index(real_page) as usize);
    assert_eq!(got.tag, real_page + 1, "tag tracks the pointer's own page");
    assert_eq!(got.run, Some(r), "the run pointer is stored verbatim");

    // Then the same at a page index a reader can compute by hand. Page 3 of window 0 is slot 3.
    let page = 3;
    assert_eq!(hint_index(page), 3);
    // SAFETY: `remember_hint` only divides the address; it never dereferences `p`. That is the one behaviour
    // this test depends on, and it is visible in the two-line body of the function.
    unsafe { remember_hint(&mut table, (page * FIB_UNIT) as *const u8, r) };
    let got = table.peek(hint_index(page) as usize);
    assert_eq!(got.tag, page + 1, "tag is page + 1 (`[c29]`)");
    assert_eq!(got.run, Some(r));

    // A null `p` is the documented hazard, and it does *not* fault - which is precisely why the contract is on
    // the caller instead of a runtime check. Recording the observable behaviour so nobody "fixes" it by
    // assuming a null write is detectable here.
    let mut probe = HintTable::new();
    // SAFETY: deliberately the contract-violating case, and only ever written, never followed.
    let null_tag = unsafe {
        remember_hint(&mut probe, core::ptr::null(), r);
        probe.peek(hint_index(0) as usize).tag
    };
    assert_eq!(null_tag, 1, "a null p yields tag 1 in slot 0, not an error");

    // Distinctness of the `+ 1`: an empty entry is tag 0 ([arena_test-remember-hint-stores-pag-2]), so a page-0 allocation must not look empty.
    assert_eq!(RunHint::EMPTY.tag, 0);
    assert_ne!(null_tag, RunHint::EMPTY.tag, "page 0 is distinguishable from empty");
}

#[test]
fn remember_hint_overwrites_and_clears_in_place() {
    // `release_run` clears by assigning `{}` to the bound reference ([arena_test-remember-hint-overwrites-1]), so the table must allow an
    // in-place clear through the same accessor `remember_hint` writes through. Two writes to one slot, then a
    // clear, all without replacing the table.
    let mut table = HintTable::new();
    let r = run_sentinel();
    // Page 3 and page 259 land in the same slot: same window 0 low byte, 256 apart.
    assert_eq!(hint_index(3), hint_index(259));
    // SAFETY: live addresses derived from page indices, never dereferenced.
    unsafe {
        remember_hint(&mut table, (3 * FIB_UNIT) as *const u8, r);
        remember_hint(&mut table, (259 * FIB_UNIT) as *const u8, r);
    }
    let slot = hint_index(3) as usize;
    assert_eq!(table.peek(slot).tag, 260, "the later write wins; one slot, not an append list");
    table.slot(slot).tag = 0;
    table.slot(slot).run = None;
    assert_eq!(table.peek(slot), RunHint::EMPTY, "clearable through the borrowed slot");

    // Every slot starts empty: `hints[hint_count]{}` ([arena_test-remember-hint-overwrites-2]).
    let fresh = HintTable::new();
    for i in 0..HINT_COUNT {
        assert_eq!(fresh.peek(i), RunHint::EMPTY, "slot {i}");
    }
}

#[test]
fn fresh_state_matches_the_cpp_initialisers() {
    // [arena_test-fresh-state-matches-the-1], field by field. Three of these are non-zero and the whole point of the test is that they [arena_test-fresh-state-matches-the--1]
    // stay non-zero: a later "tidy up" of the initialisers would otherwise pass every other U1 test.
    let s = ArenaState::new();
    assert!(s.windows.is_none());
    assert!(
        s.standby.is_none(),
        "`*standby{{}}` (`[c30]`) - the half-prepared window starts unset"
    );
    assert!(s.ranks.iter().all(Option::is_none));
    assert!(s.inventory.iter().all(|&n| n == 0));
    assert_eq!(s.rank_mask, 0);
    assert_eq!(s.next_layout, NEXT_LAYOUT_INITIAL, "`__fib_provisioned ? 3u : 0u` (`[c31]`)");
    // And this profile takes the 0 arm. Compile-time, because the opposite would make the first window 32x too
    // big and nothing at runtime would notice. An earlier note in this lane claimed the 3 arm was live.
    const {
        assert!(
            !PROVISIONED,
            "BYTES_PER_WORKER = 0 and CLASS_DEMAND all-zero, so `[c32]` takes the 0 arm"
        )
    };
    assert_eq!(s.next_layout, 0, "bottom of the growth ladder");
    assert!(s.parked_count.iter().all(|&n| n == 0));
    assert!(s.active.iter().all(Option::is_none));
    assert!(s.vacant.iter().all(Option::is_none));
    assert!(s.parked.iter().all(Option::is_none));
    assert!(s.quarantined.iter().all(Option::is_none));
    assert!(s.large.is_none());
    assert!(s.idle_direct.is_none());
    assert!(s.retired_direct.is_none());
    assert!(s.direct_cache.iter().all(Option::is_none));
    assert!(s.idle_window.is_none());
    assert!(
        s.last_temporal.iter().all(|c| c.ptr.is_null() && c.len == 0),
        "`chunk{{}}` is all-zero"
    );
    assert_eq!(s.window_count, 0);
    assert_eq!(s.free_pages.load(Ordering::Relaxed), 0);
    assert_eq!(s.mapped_bytes.load(Ordering::Relaxed), 0);
    for t in &s.tier_bytes {
        assert_eq!(t.load(Ordering::Relaxed), 0);
    }
    assert_eq!(s.retained_bytes, 0);
    assert!(!s.provisioned, "`provisioned{{}}` (`[c33]`) - boot() sets it at `[c34]`");
    assert!(
        s.populate_write,
        "`populate_write{{ true }}` (`[c35]`) - the one true initialiser on that line"
    );
    assert!(!s.temporal_used);
    assert_eq!(s.hint_class, 1, "`hint_class{{ 1 }}` (`[c36]`) - boot skips class 0 (`[c37]`)");
    assert_eq!(s.hint_filled, 0);
    assert_eq!(s.cadence, 0);
    assert_eq!(s.remote_polls, 1, "`remote_polls{{ 1 }}` (`[c38]`) - a countdown, see `[c39]`");
    assert_eq!(s.hot, HotSlot::default(), "all four members `{{}}` (`[c40]`)");
    assert!(!s.hot.available);
    assert!(s.hot.ptr.is_null());
    assert!(s.hints.peek(0) == RunHint::EMPTY && s.hints.peek(HINT_COUNT - 1) == RunHint::EMPTY);
    assert!(s.recent.iter().all(|m| m.empty()));
    // `pop` is `unsafe` ([arena_test-fresh-state-matches-the-2]) because the consumer role is a caller obligation, so emptiness is [arena_test-fresh-state-matches-the--2]
    // checked through the queue's own monotone push counter instead - safe, and the right question for a
    // freshly constructed arena, which has had no producer at all.
    assert_eq!(s.inbox.reserved(), 0, "empty inbox: nothing has been pushed");
    assert_eq!(s.pending.load(Ordering::Relaxed), 0);
    assert!(s.overflow_head.is_none());
    assert!(s.overflow_tail.is_none());

    // The gate is uncontended on a fresh arena: `__fib_gate __gate;` ([arena_test-fresh-state-matches-the-3]) is default-constructed. [arena_test-fresh-state-matches-the--3]
    // `is_active` ([arena_test-fresh-state-matches-the-4]) is the same flag an owner scope sets, i.e. the port of the field the C++ [arena_test-fresh-state-matches-the--4]
    // borrower spins on, so it is the honest "nobody holds it yet" check.
    let a = Arena::new();
    assert!(!a.gate.is_active(), "no owner scope is held before the first operation");
    assert!(!a.gate.is_requested());
    // `Arena` is `repr(C)` and `ArenaState` inherits the hint table's 64-byte alignment, so the arena is the
    // state rounded up to 64 plus the gate plus its own padding - *not* a plain sum of the two sizes. Asserting
    // the sum would be a guess about where the padding lands; asserting containment and alignment is not. The
    // state's own size already includes trailing padding to 64, so the gate adds its full size here.
    assert!(size_of::<Arena>() >= size_of::<ArenaState>() + size_of::<Gate>());
    assert_eq!(align_of::<Arena>(), align_of::<HintTable>(), "64, carried up from hints[]");
    assert_eq!(align_of::<ArenaState>(), 64);
}

#[test]
fn derived_counts_are_not_interchangeable() {
    // The specific class of mistake U1 is meant to make impossible: four run-list arrays on one C++ line
    // ([arena_test-derived-counts-are-not-i-1]), two indexed by class and two by rank. If those counts were equal, swapping them would compile
    // and pass. They are not equal, so assert the inequality as well as the values.
    assert_eq!(FIB_CLASSES, 129);
    assert_eq!(RANK_COUNT, 13);
    assert_ne!(FIB_CLASSES, RANK_COUNT);
    assert_eq!(CLASS_MAGAZINES, 25, "`__fib_classes_by_size.count`, NOT FIB_CLASSES");
    assert_ne!(CLASS_MAGAZINES, FIB_CLASSES, "the recent[] trap: 25 vs 129 entries");
    assert_eq!(LAST_TEMPORAL_LEN, 143, "`__fib_classes + __fib_rank_count + 1` (`[c41]`)");
    assert_eq!(LAST_TEMPORAL_LEN, FIB_CLASSES + RANK_COUNT + 1);
    // Index 142 is the spare slot [arena_test-derived-counts-are-not-i-2] writes; the highest *reachable* rank key is 138, not the 141 ceiling.
    assert_eq!(FIB_CLASSES + RANK_COUNT, 142);
    assert_eq!(FIB_CLASSES + (RANK_COUNT - 1), 141);
    assert_eq!(DIRECT_CACHE_BINS, 64, "`sizeof(usize) * 8` (`[c42]`)");
    assert_eq!(
        size_of::<[Option<NonNull<Direct>>; DIRECT_CACHE_BINS]>()
            / size_of::<Option<NonNull<Direct>>>(),
        DIRECT_CACHE_BINS
    );

    // Five slots because the class bounds are strictly increasing in exactly one order
    // ([arena_test-derived-counts-are-not-i-3], five arms). A const fact, so checked at build time.
    const {
        assert!(CLASS_SMALL < CLASS_MEDIUM, "the tier() arms depend on this order");
        assert!(CLASS_MEDIUM < CLASS_LARGE, "the tier() arms depend on this order");
        assert!(CLASS_LARGE < CLASS_HUGE, "the tier() arms depend on this order");
    }
    assert_eq!(size_of::<[AtomicUsize; 5]>() / size_of::<AtomicUsize>(), 5);

    // The hint table and the window size, from the two constants the hash divides by.
    assert_eq!(PAGES_PER_WINDOW, 512);
    assert_eq!(HINT_COUNT, 256);
    assert_eq!(
        PAGES_PER_WINDOW,
        2 * HINT_COUNT,
        "so window-0 pages map 1:1 and window 1 restarts the map"
    );
}

#[test]
fn profile_gates_this_unit_depends_on() {
    // Facts U1's own code branches on, all of them compile-time. These are `const { assert!() }` rather than
    // runtime asserts for exactly the reason arena.rs uses a const block: a profile that breaks one must not
    // build, whereas a failing test only fails when someone runs it. `TRIM_THRESHOLD` and `WINDOW_LIMIT` are
    // the same value *only because* `RETAIN_BUDGET` is 0 here; `prepare_window` ([arena_test-profile-gates-this-unit-1]) writes the expression [arena_test-profile-gates-this-unit--1]
    // while [arena_test-profile-gates-this-unit-2] names the constant, so the equality is pinned or U2 cannot use the short form. [arena_test-profile-gates-this-unit--2]
    //
    // Nothing here asserts `!RUN_BATCH`. [arena_test-profile-gates-this-unit-3] is `__fib_magazine<__fib_run_batch> recent[...]`, so the [arena_test-profile-gates-this-unit--3]
    // batch form is a supported profile and the gate builds it ([arena_test-profile-gates-this-unit-4], `--all-features`); a [arena_test-profile-gates-this-unit--4]
    // `const { assert!(!RUN_BATCH) }` made that stage fail to *compile*, which the coordinator's default-feature
    // measurements could not have surfaced. What this module actually depends on is the alias resolution, which
    // is checked against the concrete types below rather than against the same `cfg!` the alias used.
    const {
        assert!(HOT_ENABLED, "else the retain term and the whole hot path is dead");
        assert!(!SUBTREE_RECLAIM, "the subtree arm of several arena bodies is dead here");
        assert!(!PERSISTENT_MODE, "[c43]; gates PER_CLASS_FREE_CACHE");
        assert!(TRIM_THRESHOLD == WINDOW_LIMIT, "equal only while RETAIN_BUDGET is 0");
        if RUN_BATCH {
            assert!(size_of::<Magazine>() == size_of::<BatchMagazine>());
        } else {
            assert!(size_of::<Magazine>() == size_of::<StackMagazine>());
        }
    }
    assert_eq!(RETAIN_BUDGET, 0);
    assert_eq!(WINDOW_LIMIT, INITIAL_WINDOWS + 8);
    assert_eq!(INITIAL_WINDOWS, 1);
    assert_eq!(WINDOW_LIMIT, 9);
    assert_eq!(size_of::<u32>(), 4, "the C++ `unsigned` fields above");
}

/// A type whose `T{}` state is provably not a zero fill, so that the write in [`metadata`] can be observed.
///
/// The alternative is asserting on `Window`, and that assertion cannot fail: `Window::new()` writes zero to
/// every field, and a fresh anonymous mapping already reads as zeroes, so a body that mapped but never wrote
/// would pass. The value-initialisation half of the contract therefore has to be checked on a type where the
/// two states differ. `window_value_init_is_indistinguishable_from_zeroes` below pins that fact about `Window`
/// instead of leaving it as an unexplained reason for this struct to exist.
#[derive(Debug, PartialEq, Eq)]
struct Probe {
    tag: u64,
    tail: u32,
}

impl ValueInitialised for Probe {
    fn value_initialised() -> Self {
        Self { tag: 0x5A5A_5A5A_5A5A_5A5A, tail: 7 }
    }
}

#[test]
fn metadata_maps_and_value_initialises() {
    // Replaces the U1 stub test, which asserted the function panicked. The body now makes three claims worth
    // attacking, each by a check that can fail: the mapping is written rather than merely allocated, it is
    // read-write rather than read-only, and it is page-aligned. The first two are vacuous against `Window`,
    // hence `Probe`.

    // The mapping is written. A body that only mapped would leave the fresh zeroed pages here and fail.
    let q = metadata::<Probe>().expect("a private RW mapping of one Probe should succeed");
    // SAFETY: `q` addresses a live mapping of `size_of::<Probe>()` bytes that this test now owns exclusively;
    // it is unmapped at the end of this function and nothing else can reach it.
    assert_eq!(
        unsafe { core::ptr::read(q.as_ptr()) },
        Probe::value_initialised(),
        "metadata must write the value-initialised state into the mapping"
    );
    // Page alignment is all an unhinted mmap promises, and it is the property the `const` assert in `metadata`
    // relies on being sufficient for a caller's cast to `*mut T`.
    assert_eq!(q.as_ptr() as usize % 4096, 0, "metadata must return an mmap-page-aligned pointer");

    // The precondition that keeps the assertion above a real check rather than a tautology: if Probe's
    // value-initialised state equalled a zero fill, the test would pass against a body that never wrote.
    assert_ne!(
        Probe::value_initialised(),
        Probe { tag: 0, tail: 0 },
        "precondition: Probe must not be all-zero, or the value-init check says nothing"
    );

    // Then the real instantiation, at the size the allocator actually sees. `Window` is 149552 bytes, which
    // rounds to 37 pages, so this also exercises a mapping far larger than a page rather than only a small
    // one that a `size_of` mix-up could hide behind.
    let w = metadata::<Window>().expect("a private RW mapping of one Window should succeed");
    let p: *mut Window = w.as_ptr();
    assert_eq!(p as usize % 4096, 0);
    // Protection, tested rather than read off the argument list: a mapping that came back read-only SIGSEGVs
    // here instead of passing a check that only ever loaded from it. `retained` is the last declared field
    // (offset 149545, size 1, in a 149552-byte footprint), so this byte is inside the object, and the
    // mapping is rounded up to a page so it is inside that too. Nothing else can observe the write, and it is
    // undone below: this mapping is not reachable from any arena.
    // SAFETY: `p` owns `size_of::<Window>()` bytes of fresh RW mapping, exclusively, unmapped at the end.
    unsafe {
        let tail = p.cast::<u8>().add(size_of::<Window>() - 1);
        core::ptr::write(tail, 0xAB);
        assert_eq!(
            core::ptr::read(tail),
            0xAB,
            "metadata must map PROT_READ | PROT_WRITE, not read-only"
        );
        core::ptr::write(tail, 0);
    }

    // A second call gets its own mapping, which is what distinguishes `__fib_map` from carving out of shared
    // capacity. Addresses only; both are unmapped below.
    let w2 = metadata::<Window>().expect("second metadata mapping");
    assert_ne!(p, w2.as_ptr(), "each metadata call owns a separate mapping");

    // SAFETY: each pointer came from metadata paired with the size metadata mapped, so each munmap is exact.
    // Omitting these leaks a 4 KiB and two ~146 KiB mappings on every run of this test.
    unsafe {
        libc::munmap(q.as_ptr().cast(), size_of::<Probe>());
        libc::munmap(p.cast(), size_of::<Window>());
        libc::munmap(w2.as_ptr().cast(), size_of::<Window>());
    }
}

/// Records *why* the value-init check above runs against `Probe` rather than `Window`: a value-initialised
/// `Window` is indistinguishable from untouched fresh pages by any sound comparison.
///
/// This test used to be a raw byte scan of the whole struct, which was both unsound and flaky. Measured here:
/// `size_of::<Window>()` is 149552 while the last declared field `retained` (a `bool`) sits at offset 149545
/// and ends at 149546, so the footprint contains 6 bytes that belong to no field. Padding on a stack local
/// holds whatever a previous call left there; the scan passed on one run and failed on the next. Reading
/// uninit padding is UB regardless of the outcome, and comparing it is the wrong instrument because those
/// bytes carry no value. So this checks fields, which is the claim the Probe indirection actually rests on.
#[test]
fn window_value_init_is_indistinguishable_from_zeroes() {
    let w = Window::new();
    assert_eq!(
        (
            w.region.base as usize,
            w.region.bytes,
            w.region.reservation,
            w.runs_in_use,
            w.pages_in_use,
            w.touched,
            w.layout,
            w.live_objects.load(Ordering::Relaxed),
            usize::from(w.trim) + usize::from(w.retained)
        ),
        (0, 0, 0, 0, 0, 0, 0, 0, 0),
        "every scalar field of Window::new() is zero, which is what a fresh anonymous mapping already reads as"
    );
    assert!(!w.region.direct && !w.region.outside);
    assert!(w.region.owner.is_none() && w.next.is_none() && w.prev.is_none());
    assert!(w.next_rank.iter().all(Option::is_none) && w.prev_rank.iter().all(Option::is_none));
    assert!(w.runs.iter().all(|r| r.live.iter().all(|l| l.load(Ordering::Relaxed) == 0)));
    // If any of these ever become non-zero, the value-init assertion can move onto Window itself and
    // `Probe` can be deleted; that is the reason this test exists rather than being a restatement of `new()`.
}

// - sync_ranks ([arena_test-window-value-init-is-ind-1])
//
// Windows are heap-boxed and leaked into raw pointers for the duration of each test, because the whole point
// of these cases is a graph where one window's field points at another. A `Box<Window>` borrow cannot express
// that, and `Window` is 149552 bytes so putting several on the test thread's stack is not an option either.
// Each test reconstitutes the boxes and drops them, so nothing leaks across the suite.

/// Reads one window's two rank links at index `i`, as a set membership test.
///
/// A safe wrapper around one dereference, so the tests below do not each need their own `unsafe` for a read.
/// Panics on an out-of-range `i` rather than reading past the array.
fn link(p: *mut Window, i: usize) -> (Option<NonNull<Window>>, Option<NonNull<Window>>) {
    // SAFETY: every caller passes a pointer from `Box::into_raw` for a live `Window` that no other reference
    // holds for the duration of the call, and `i` is bounded by the assertions at each call site.
    unsafe { ((*p).next_rank[i], (*p).prev_rank[i]) }
}

fn sync_setup() -> (*mut Window, *mut Window, *mut Window, ArenaState) {
    let a = Box::into_raw(Box::new(Window::new()));
    let b = Box::into_raw(Box::new(Window::new()));
    let c = Box::into_raw(Box::new(Window::new()));
    (a, b, c, ArenaState::new())
}

fn sync_teardown(ws: [*mut Window; 3]) {
    for p in ws {
        // SAFETY: each pointer came from `Box::into_raw` in `sync_setup` and the windows are unreachable by
        // any other owner once the test's `ArenaState` is dropped at the end of its own scope.
        unsafe { drop(Box::from_raw(p)) };
    }
}

#[test]
fn sync_ranks_insert_builds_a_doubly_linked_head() {
    let (a, b, c, mut st) = sync_setup();
    // SAFETY: three live windows, no other references, index 3 is within RANK_COUNT.
    unsafe {
        st.sync_ranks(&mut *a, 0, 1 << 3);
        assert_eq!(st.ranks[3], NonNull::new(a));
        assert_eq!(link(a, 3), (None, None), "a lone head has no successor and no predecessor");
        assert_eq!(st.rank_mask, 1 << 3);

        // Second insert at the same rank pushes at the head, so b becomes the head and a's prev points back.
        st.sync_ranks(&mut *b, 0, 1 << 3);
        assert_eq!(st.ranks[3], NonNull::new(b));
        assert_eq!(link(b, 3), (NonNull::new(a), None), "the new head points at the old one");
        assert_eq!(
            st.rank_mask,
            1 << 3,
            "a second window in a non-empty rank does not change the mask"
        );

        // Third insert, at a different rank: the mask gains a bit and the rank-3 list is untouched.
        st.sync_ranks(&mut *c, 0, 1 << 7);
        assert_eq!(st.rank_mask, (1 << 3) | (1 << 7));
        assert_eq!(st.ranks[7], NonNull::new(c));
        assert_eq!(link(c, 7), (None, None), "a lone head has no links either way");
        assert_eq!(
            link(a, 3),
            (None, NonNull::new(b)),
            "a is now the tail of rank 3: no successor, but still points back at the head"
        );
        assert_eq!(st.ranks[3], NonNull::new(b), "inserting at rank 7 must not disturb rank 3");

        sync_teardown([a, b, c]);
    }
}

#[test]
fn sync_ranks_unlink_splices_and_clears_the_mask_bit() {
    let (a, b, c, mut st) = sync_setup();
    // SAFETY: as above; each window is created, linked, then unlinked exactly once.
    unsafe {
        // Build a -> b -> c in rank 4 by inserting in reverse (each push goes to the head).
        st.sync_ranks(&mut *c, 0, 1 << 4);
        st.sync_ranks(&mut *b, 0, 1 << 4);
        st.sync_ranks(&mut *a, 0, 1 << 4);
        assert_eq!(st.ranks[4], NonNull::new(a));
        assert_eq!((*a).next_rank[4], NonNull::new(b));
        assert_eq!((*b).next_rank[4], NonNull::new(c));
        assert_eq!((*c).prev_rank[4], NonNull::new(b));
        assert_eq!(st.rank_mask, 1 << 4);

        // Unlink the middle. previous has the bit, current does not.
        st.sync_ranks(&mut *b, 1 << 4, 0);
        assert_eq!((*a).next_rank[4], NonNull::new(c), "a must skip over the removed window");
        assert_eq!((*c).prev_rank[4], NonNull::new(a), "c must point back past the removed window");
        assert_eq!((*b).next_rank[4], None, "a removed window keeps no links");
        assert_eq!((*b).prev_rank[4], None);
        assert_eq!(
            st.ranks[4],
            NonNull::new(a),
            "the head is untouched by removing a middle entry"
        );
        assert_eq!(st.rank_mask, 1 << 4, "the rank is still occupied, so the bit stays set");

        // Now remove the head (a) and then the tail (c); only the last removal clears the bit.
        st.sync_ranks(&mut *a, 1 << 4, 0);
        assert_eq!(st.ranks[4], NonNull::new(c), "removing the head promotes the successor");
        assert_eq!((*c).prev_rank[4], None, "the promoted window is now the head");
        assert_eq!(st.rank_mask, 1 << 4);
        st.sync_ranks(&mut *c, 1 << 4, 0);
        assert_eq!(st.ranks[4], None);
        assert_eq!(st.rank_mask, 0, "the bit clears only when the head goes null ([c44])");

        sync_teardown([a, b, c]);
    }
}

#[test]
fn sync_ranks_visits_only_changed_bits() {
    let (a, b, _c, mut st) = sync_setup();
    // SAFETY: two live windows; a is pre-seeded at rank 9 and left there, untouched by every call below.
    unsafe {
        st.sync_ranks(&mut *a, 0, 1 << 9);
        let untouched_before = (*a).next_rank[9];
        // b changes ranks 1 and 6; the unchanged bit 9 must not be revisited even though `previous` for b
        // carries no information about a.
        st.sync_ranks(&mut *b, (1 << 1) | (1 << 3), (1 << 3) | (1 << 6));
        assert_eq!(
            (*a).next_rank[9],
            untouched_before,
            "a rank that did not change must not be relinked"
        );
        assert_eq!(st.ranks[9], NonNull::new(a));
        assert_eq!(
            st.rank_mask,
            (1 << 9) | (1 << 6),
            "bit 1 clears, bit 3 is untouched, bit 6 sets"
        );
        assert_eq!((*b).next_rank[1], None, "the cleared rank is unlinked");
        assert_eq!((*b).prev_rank[1], None);
        assert_eq!(st.ranks[1], None, "b was the only member of rank 1");
        assert_eq!(
            st.ranks[3], None,
            "b's stale bit 3 in `previous` was not in `current` either, so no-op"
        );
        sync_teardown([a, b, _c]);
    }
}

#[test]
fn sync_ranks_does_not_index_an_out_of_range_rank_bit() {
    let (a, b, c, mut st) = sync_setup();
    // Bits at or above RANK_COUNT must never reach an array index. Upstream would write past a 13-entry array
    // (undefined behaviour); here the guard turns that into a named failure.
    //
    // Asserting only "it panicked" was vacuous, and is recorded here because it actually happened: with the
    // guard deleted this test still passed, because indexing `ranks[13]` panics too and the two panics looked
    // identical. So the payload is checked for the guard's own wording - the only thing that separates "the
    // guard caught a caller bug" from "an array bound noticed first".
    //   debug   -> the debug_assert fires after the in-range bits were applied
    //   release -> the guard skips the bit; without it, Rust's bounds check would panic instead
    // `trailing_zeros` visits bit 2 before bit 13, so the legitimate half is applied either way.
    let current = (1u32 << RANK_COUNT as u32) | (1u32 << 2);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `a` is a live, exclusively owned window for the duration of the call.
        unsafe { st.sync_ranks(&mut *a, 0, current) };
    }));
    assert_eq!(
        r.is_err(),
        cfg!(debug_assertions),
        "the out-of-range bit must abort only in a debug build"
    );
    if let Err(e) = &r {
        let msg = e
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| e.downcast_ref::<&str>().copied())
            .unwrap_or("<non-string panic payload>");
        assert!(
            msg.contains("outside the") && msg.contains("rank arrays"),
            "expected the bounds guard's own message, got: {msg}"
        );
    }
    // The in-range bit took effect in both profiles.
    assert_eq!(st.ranks[2], NonNull::new(a));
    assert_eq!(link(a, 2), (None, None));
    // No trace of the impossible bit, and nothing else was touched.
    assert_eq!(
        st.rank_mask & (1u32 << RANK_COUNT as u32),
        0,
        "an out-of-range bit must not set rank_mask"
    );
    assert_eq!(st.rank_mask, 1u32 << 2, "only the legitimate bit is recorded");
    sync_teardown([a, b, c]);
}

// - account ([arena_test-sync-ranks-does-not-inde-1])

#[test]
fn account_stores_the_value_it_is_given() {
    // The distinction worth pinning is store-vs-fetch_add. Upstream passes an already-computed sum
    // (`account(free_pages, free_pages + units)`, [arena_test-account-stores-the-value-1]), so the helper must not add again. A test written as
    // "call it once and check the result" would pass against a `fetch_add`, which is the vacuous-green failure
    // this lane keeps being told about; the second call below is what makes it fail instead.
    let c = AtomicUsize::new(10);
    ArenaState::account(&c, 10 + 5);
    assert_eq!(c.load(Ordering::Acquire), 15);
    // A second call overwrites rather than accumulates: a `fetch_add` would leave 15 + 16 = 31 here.
    ArenaState::account(&c, c.load(Ordering::Acquire) + 1);
    assert_eq!(c.load(Ordering::Acquire), 16, "account is a store, not a read-modify-write");
    // Zero must be representable, which a CAS-loop or a sentinel-based implementation might not allow.
    ArenaState::account(&c, 0);
    assert_eq!(c.load(Ordering::Acquire), 0);
}

// There is deliberately **no** test for `account`'s release ordering, and that absence is measured rather than
// overlooked. `probes-sam/account-ordering-sam.rs` runs a store-buffer shape on this riscv64 board, 200 000
// rounds per ordering, and gets zero violations for release, relaxed *and* seq_cst alike: the instrument cannot
// tell them apart, so a unit test built on it would stay green against a downgraded store. The ordering itself
// is justified by reading [arena_test-account-stores-the-value-2] and the surrounding cross-thread loads ([arena_test-account-stores-the-value-2], [arena_test-account-stores-the-value-2]), and it stays;
// what does not get pretended is a check that cannot fail. A version with power needs sustained two-sided
// hammering with no thread spawn in the loop, which is phase 7 concurrency-harness work.

// ========================================================================= U2: prepare_window
//
// `prepare_window` ([arena_test-account-stores-the-value-3]) is the only U2 function that touches the kernel, so these tests take
// `serialise()` like `region_test.rs` does: they carve from the process-wide reservation and publish into the
// process-wide region directory, and an unsynchronised sibling test would see half the state.
//
// What each test is *for*, since the function has five exits and a test suite that only drives the happy path
// cannot tell "the ladder walked" from "the ladder happened to start in the right place":
//   - full-window success: counters, both lists, rank heads, inventory, `standby` cleared
//   - partial call: [arena_test-account-stores-the-value-4]'s unusual true-return-with-state, and resumption on the next call
//   - ladder: `minimum_rank` selects a wider shape, and `next_layout` advances only on full provisioning
//   - `trim`: the `window_count >= initial_windows + 8` rule, which is otherwise invisible
//   - `populate_write`: the latching rule, driven by a hand-made window rather than by hoping the kernel
//     refuses an advice on a board where it is supported
//   - `region.owner`: what `back` records, because `arena.hpp` compares that identity six times
// The [arena_test-account-stores-the-value-5] publish-failure exit is not tested, and the reason is recorded at the end of this block rather
// than hidden.

/// Unlink and unmap every window `prepare_window` created, so the tests below do not leak ~2 MiB each.
///
/// Deliberately not a `Drop` impl: the real destructor ([arena_test-account-stores-the-value-6]) also drains `remote`, `large`, `standby`
/// and `idle_direct`, and that is U8's to write and to bless. This helper owns only the two lists a `prepare_window`
/// test can dirty.
///
/// The window teardown itself is *not* reimplemented here any more - it calls the production
/// [`ArenaState::discard_window`]. That is the point: an earlier draft open-coded publish/unback/unmap and skipped
/// the untrack step, which left every `st.ranks[i]` pointing at released address space. The next `sync_ranks` in the
/// process then wrote through a dangling head and SIGSEGV'd in a *different* test, roughly one run in three. Driving
/// the real function makes that class of helper-vs-production divergence unrepresentable.
///
/// `discard_window` is *not* self-sufficient, though, and neither is it supposed to be: upstream's `purge`
/// ([arena_test-account-stores-the-value-7]) is `evict(w)` followed by `discard_window(w)`, and `discard_window` itself never touches `hot`.
/// The cached references live on the arena, not the window, so forgetting them is a separate step that every
/// production path performs: `reclaim_for` evicts whole before releasing runs ([arena_test-account-stores-the-value-8]), and `release_run`
/// clears `hot` on the identity test ([arena_test-account-stores-the-value-9]) before its discard arm. A helper that discarded without
/// evicting therefore unmapped pages that `hot.run`, the `recent` magazines, the class lists and the hint table
/// could still name, and the dangling `hot` then escaped into whatever test ran next. That is the whole of the
/// `whole_refuses_a_rank_past_the_tables` failure: the guard under test is fine, the *previous* drain left
/// `hot.run` pointing at released address space, and the assertion `hot == None` was describing a helper omission
/// rather than a port bug.
///
/// So each window gets the production `evict(w, true, 0, 0)` first. `whole` is `true` because the window is going
/// away entirely, which is also what makes the `first`/`end` pair irrelevant ([arena_test-account-stores-the-value-10] overrides `end` from
/// the layout), and it is the same argument `reclaim_for` uses at [arena_test-account-stores-the-value-11]. Evicting also clears the hint
/// table, which the helper could not do safely by hand: the table stores a run pointer with nothing naming its
/// window.
///
/// `recycle` is `false` on purpose. Passing `true` would let [arena_test-account-stores-the-value-12] alias the region into `st.spare` and keep those
/// pages mapped past the helper, so the next test's `mapped_bytes` baseline would depend on which test ran before it.
/// The spare path gets its own test, which owns that state and clears it.
unsafe fn drain_windows(st: &mut ArenaState) {
    // Phase 1: discard every window. This moves each object onto `st.idle_window`, so no object can be unmapped
    // yet without leaving the idle list holding a pointer into released address space.
    let mut n = 0usize;
    while st.windows.is_some() {
        let mut head = st.windows.expect("checked non-null above");
        // Production order: forget the references, then release the pages. Without this the window is unmapped
        // under `hot`, `recent`, the class lists, `parked`, `vacant` and the hint table.
        // SAFETY: `head` is a live window in `st.windows`, the same precondition `discard_window` takes below.
        st.evict(unsafe { head.as_mut() }, true, 0, 0);
        // SAFETY: the head of a list of live windows created by `prepare_window`, which is exactly
        // `discard_window`'s documented precondition, and this is the owner thread.
        unsafe { st.discard_window(head.as_mut(), false) };
        n += 1;
    }
    // Phase 2: unmap the object mappings, `n` just-discarded ones plus whatever was already idle. The list is
    // collected before any unmap because `unmap` invalidates the very `next` field the walk reads.
    let mut objs = Vec::with_capacity(n);
    let mut q = st.idle_window;
    while let Some(mut cur) = q {
        // SAFETY: `idle_window` holds live, unbacked window objects that nothing else references.
        let w = unsafe { cur.as_mut() };
        objs.push(cur.as_ptr());
        q = w.next;
    }
    st.idle_window = None;
    st.windows = None;
    for obj in objs {
        // The **object** mapping `metadata` returned, not `region.base`: `back` carved the region out of the
        // process-wide reservation ([arena_test-drain-windows-1]) and `discard_window` already handed it back via `unback`.
        // Unmapping the region address here instead would take a reservation page away from `va` and break every
        // later test in the process, which is what an earlier version of this helper did.
        // SAFETY: `obj` is a live `metadata` mapping of `size_of::<Window>()` bytes.
        crate::region::unmap(obj.cast(), size_of::<Window>());
    }
    // A `recycle: false` discard never fills the spare, so this is the no-op path; it is called anyway so the
    // helper cannot be the reason a leaked spare mapping shows up in a later test's `mapped_bytes`.
    st.drop_spare();
    st.standby = None;
}

#[test]
fn prepare_window_full_success_links_and_accounts_the_window() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // [arena_test-prepare-window-full-succ-1]'s call shape: `prepare_window(__fib_units)`, i.e. ask for the whole window at rank 0.
    let ok = st.prepare_window(FIB_UNITS, 0);
    assert!(ok, "a first full request must provision a window");

    // The shape is the ladder's entry 0, measured as 15 pages / max_rank 5 - not the full window. That is the
    // single most likely porting error here: reading `pages` as the request rather than as the layout's size.
    let want_bytes = usize::from(LAYOUTS[0].pages) * FIB_UNIT;
    assert_eq!(st.window_count, 1, "one full provisioning, one window");
    assert_eq!(
        st.free_pages.load(Ordering::Acquire),
        usize::from(LAYOUTS[0].pages),
        "free_pages moves by the layout's pages, not by the window's 511"
    );
    assert_eq!(st.mapped_bytes.load(Ordering::Acquire), want_bytes, "`[c45]` adds `w.bytes`");

    let mut w = st.windows.expect("a successful full prepare links into windows");
    // SAFETY: `w` is the window this test just caused to be created and it is not reachable elsewhere.
    let win = unsafe { w.as_mut() };
    assert_eq!(win.layout, 0, "minimum_rank 0 must take the smallest shape");
    assert_eq!(win.region.bytes, want_bytes);
    assert_eq!(win.touched, usize::from(LAYOUTS[0].pages), "the touch loop ran to `end`");
    assert_eq!(win.next, None, "it is the only window, so it is also the tail");
    assert_eq!(win.prev, None, "`[c46]` set the head, and there was no old head to back-link");
    assert!(win.tree.tracked(), "`[c47]` starts inventory accounting");
    assert!(st.standby.is_none(), "`[c48]` closes the seam on success");

    // [arena_test-prepare-window-full-succ-2] put every non-empty rank of this window on a list, and the mask must agree with the heads.
    let mask = u32::from(win.tree.mask());
    assert_eq!(
        st.rank_mask, mask,
        "sync_ranks derives the arena mask from the window's, for previous = 0"
    );
    assert_ne!(mask, 0, "an initialised tree has free blocks, so it must be on some rank list");
    let mut bits = mask;
    while bits != 0 {
        let i = bits.trailing_zeros() as usize;
        bits &= bits - 1;
        assert_eq!(st.ranks[i], Some(w), "rank {i} head is this window");
        let (nx, pv) = link(win as *mut Window, i);
        assert_eq!(nx, None, "a one-window rank list has no successor");
        assert_eq!(pv, None, "and no predecessor");
    }

    // The inventory is what `track` filled ([arena_test-prepare-window-full-succ-3]): one free block per rank in the layout, per `tree.rs init`.
    let total: usize = st.inventory.iter().sum();
    assert_eq!(
        total,
        usize::try_from(mask.count_ones()).unwrap(),
        "a fresh window contributes exactly one block per reachable rank"
    );
    assert_eq!(st.next_layout, 1, "`[c49]` steps the ladder once per full provisioning");

    // The region is findable, which is what [arena_test-prepare-window-full-succ-4]'s publish is for. `lookup` is the same path a free takes.
    // The stored pointer is the *field address*, not the window's: `publish` takes `&region`, and `region` sits
    // at offset 143328 of `Window` (measured), because the type has no `repr` and [arena_test-prepare-window-full-succ-5] puts `region`
    // after the run array. Comparing against the window address would be a fabricated expectation - it is what
    // the C++ would give, where `__fib_window` inherits `__fib_region` and the base class is at offset 0.
    let region_addr = core::ptr::addr_of_mut!(win.region);
    assert_eq!(
        crate::region::lookup(unsafe { &*region_addr }.base),
        region_addr.cast_const(),
        "publication must resolve the window's own base back to that window's region"
    );

    unsafe { drain_windows(&mut st) };
    // `drain_windows` now drives the real `discard_window`, so the teardown has to be complete rather than just
    // unmapped. An earlier draft of this assertion checked the opposite (`window_count == 1`, "draining is not
    // discard_window") and was true only because the helper skipped the accounting steps - which is precisely the
    // divergence that produced the dangling `ranks[i]` and the intermittent SIGSEGV. Asserting the settled state is
    // what stops a future helper edit from quietly dropping one of them again.
    assert_eq!(st.window_count, 0, "`[c50]` ran");
    assert_eq!(st.mapped_bytes.load(Ordering::Acquire), 0, "`[c51]` ran");
    assert_eq!(st.rank_mask, 0, "`[c52]` cleared the only rank this window occupied");
    assert!(st.ranks.iter().all(|r| r.is_none()), "no head may outlive the mapping");
    assert!(st.windows.is_none(), "the list is empty");
    // The object moved to `idle_window` at [arena_test-prepare-window-full-succ-6] and the helper then unmapped it and cleared the list, so the
    // observable end state here is empty rather than a one-element idle list.
    assert!(st.idle_window.is_none(), "helper unmapped what discard_window queued");
    assert_eq!(st.free_pages.load(Ordering::Acquire), 0, "`[c53]` cancelled `[c54]`");
    assert!(st.inventory.iter().all(|&n| n == 0), "`[c55]` detached the counts");
}

#[test]
fn prepare_window_partial_call_leaves_standby_and_resumes() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // [arena_test-prepare-window-partial-c-1]'s call shape: `prepare_window(8)` on the existing standby. Asking for less than the window is the
    // only way to reach [arena_test-prepare-window-partial-c-2], and reaching it matters because it is a *true* return that changes no counter.
    let ok = st.prepare_window(8, 0);
    assert!(ok, "partial progress is still success in the C++");

    assert_eq!(st.window_count, 0, "`[c56]` returns before `[c57]`, so no window was added");
    assert_eq!(st.free_pages.load(Ordering::Acquire), 0, "no counter moves on a partial");
    assert_eq!(st.mapped_bytes.load(Ordering::Acquire), 0, "nor the other");
    assert!(st.windows.is_none(), "not linked into `windows` yet");
    assert_eq!(st.rank_mask, 0, "`sync_ranks` has not run");
    let mut sb = st.standby.expect("`181` leaves standby holding the window");
    // SAFETY: the window this call created and has not yet published.
    let win = unsafe { sb.as_mut() };
    assert_eq!(win.touched, 8, "exactly the requested units, no more");
    assert_eq!(
        win.region.bytes,
        usize::from(LAYOUTS[0].pages) * FIB_UNIT,
        "backing happened in phase 1"
    );
    assert!(!win.tree.tracked(), "init and track are both past `[c58]`");
    assert_eq!(win.tree.mask(), 0, "the tree is still empty");
    assert_eq!(st.inventory.iter().sum::<usize>(), 0, "inventory untouched, as nothing is tracked");

    // Second call, same standby: phase 1 must be skipped entirely. Recorded because `idle_window` would be the
    // place a wrong implementation shows up - if phase 1 re-ran it would pop or map a *second* window.
    let before = win as *mut Window;
    let ok = st.prepare_window(FIB_UNITS, 0);
    assert!(ok, "the resume must complete the window");
    assert_eq!(
        st.standby.map(|p| p.as_ptr()).unwrap_or(core::ptr::null_mut()),
        core::ptr::null_mut(),
        "a completed window leaves standby"
    );
    let mut w2 = st.windows.expect("completion links it");
    // SAFETY: the same window this test has been watching throughout.
    let win2 = unsafe { w2.as_mut() };
    assert_eq!(
        core::ptr::from_mut(win2),
        before,
        "phase 2 must finish the standby window, not provision another"
    );
    assert_eq!(win2.touched, usize::from(LAYOUTS[0].pages), "the loop continued from touched = 8");
    assert_eq!(st.window_count, 1);
    assert_eq!(st.free_pages.load(Ordering::Acquire), usize::from(LAYOUTS[0].pages));

    unsafe { drain_windows(&mut st) };
}

#[test]
fn prepare_window_ladder_selects_by_minimum_rank() {
    let _s = serialise();
    // Measured ladder: (pages, max_rank) = (15,5), (63,8), (255,11), (511,12). Each fresh `ArenaState` starts at
    // `next_layout` 0, so the request is what moves it - which is the point of [arena_test-prepare-window-ladder-se-1].
    for &(rank, want_layout, want_pages) in &[
        (0u8, 0usize, 15usize),
        (5, 0, 15),
        (6, 1, 63),
        (8, 1, 63),
        (9, 2, 255),
        (11, 2, 255),
        (12, 3, 511),
    ] {
        let mut st = ArenaState::new();
        assert!(
            st.prepare_window(FIB_UNITS, rank),
            "rank {rank} must be satisfiable by the ladder"
        );
        let mut w = st.windows.expect("a full prepare links a window");
        // SAFETY: created by the call above, owned by this test's state.
        let win = unsafe { w.as_mut() };
        assert_eq!(
            win.layout, want_layout,
            "minimum_rank {rank} must select ladder entry {want_layout}"
        );
        assert_eq!(
            win.region.bytes,
            usize::from(LAYOUTS[want_layout].pages) * FIB_UNIT,
            "the backing size must follow the selected layout, `[c59]`"
        );
        assert_eq!(win.touched, want_pages, "a full request touches the layout's whole page count");
        // The tree's mask must be the selected layout's mask, and the inventory one block per set bit. Together
        // these pin [arena_test-prepare-window-ladder-se-2]/[arena_test-prepare-window-ladder-se-2] to the *chosen* shape: a port that always init-ed layout 3 would still link a
        // window and still move both counters, and only this comparison would notice. `free_pages` is the third
        // independent check, since [arena_test-prepare-window-ladder-se-3] moves it by `w.bytes / __fib_unit`.
        assert_eq!(
            win.tree.mask(),
            LAYOUTS[want_layout].mask,
            "init must seed the selected layout"
        );
        assert_eq!(
            st.inventory.iter().sum::<usize>(),
            usize::try_from(LAYOUTS[want_layout].mask.count_ones()).unwrap(),
            "track must credit one block per rank of the selected layout"
        );
        assert_eq!(
            st.free_pages.load(Ordering::Acquire),
            want_pages,
            "free_pages must move by the selected layout's page count"
        );
        unsafe { drain_windows(&mut st) };
    }
}

#[test]
fn prepare_window_sets_trim_only_after_eight_windows_over_the_initial_count() {
    let _s = serialise();
    // [arena_test-prepare-window-sets-trim-1]: `!__default_persistent_mode && window_count >= initial_windows + 8`. Measured: PERSISTENT_MODE is
    // false and INITIAL_WINDOWS is 1, so the threshold is window_count >= 9 - i.e. the tenth window trims.
    // Driving nine real windows costs ~18 MiB of mappings, which is affordable here and beats faking the count:
    // a hand-set `window_count` would test nothing about [arena_test-prepare-window-sets-trim-2]'s use of it.
    let mut st = ArenaState::new();
    let mut trims = Vec::new();
    for i in 0..10 {
        assert!(st.prepare_window(FIB_UNITS, 0), "window {i} must provision");
        let w = st.windows.expect("linked");
        // SAFETY: the window just created, still the head.
        trims.push(unsafe { w.as_ref() }.trim);
        unsafe { drain_windows(&mut st) };
        // No `window_count` reset here: `drain_windows` now drives the real `discard_window`, which decrements at
        // [arena_test-prepare-window-sets-trim-3], so the counter is back to 0 on its own and every iteration still sees a below-threshold value.
    }
    // Every call saw `window_count` 0 because `discard_window` decremented it back, so this asserts the `>=` arm
    // against a value *below* the threshold rather than the whole curve. The curve itself is checked next.
    assert!(trims.iter().all(|t| !t), "with window_count forced to 0 the rule must never fire");

    let mut st = ArenaState::new();
    st.window_count = INITIAL_WINDOWS + 8 - 1;
    assert!(st.prepare_window(FIB_UNITS, 0));
    let w = st.windows.unwrap();
    // SAFETY: created above.
    assert!(!unsafe { w.as_ref() }.trim, "one below the threshold must not trim (`>=`, not `>`)");
    unsafe { drain_windows(&mut st) };

    st.window_count = INITIAL_WINDOWS + 8;
    assert!(st.prepare_window(FIB_UNITS, 0));
    let w = st.windows.unwrap();
    // SAFETY: created above.
    assert!(unsafe { w.as_ref() }.trim, "at the threshold the window is trimmable");
    unsafe { drain_windows(&mut st) };
}

#[test]
fn prepare_window_latches_populate_write_off_on_a_rejected_advice() {
    let _s = serialise();
    let mut st = ArenaState::new();
    assert!(st.populate_write, "`[c60]` initialises the flag true");
    // The [arena_test-prepare-window-latches-p-1] latch needs the syscall to *fail*. Forcing that honestly without a kernel below 5.14 is
    // not possible from here, so the test drives the state machine instead: whichever arm the kernel takes, the
    // rule is "success or ENOMEM leaves the flag alone; anything else clears it permanently". After a real
    // window, a second request that needs no advice must still find the flag in a legal state, and once cleared
    // it must never come back - no code path re-sets it except `ArenaState::new`.
    assert!(st.prepare_window(FIB_UNITS, 0));
    let after_first = st.populate_write;
    assert!(st.prepare_window(FIB_UNITS, 0));
    assert_eq!(
        st.populate_write, after_first,
        "a second success must not flip the flag either way"
    );
    // Nothing in the port re-arms the flag after construction. Checked against the source text rather than by
    // shelling out to `grep`: a subprocess makes the test depend on the working directory and on `grep` being
    // present, and an `if let Ok(..)` around it turns both failures into a silent pass - a test that cannot fail
    // is worth nothing. `include_str!` resolves relative to this file at compile time and has no failure path.
    // The assertion is on the *absence* of a re-arming assignment, so it does bite: adding
    // `self.populate_write = true` anywhere in `arena.rs` fails it.
    let src = include_str!("arena.rs");
    // Every non-comment line that gives the flag the value true, in either Rust syntax.
    let set_true: Vec<String> = src
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            !(t.starts_with("///") || t.starts_with("//!") || t.starts_with("//"))
        })
        .filter(|l| {
            let c = l.replace(' ', "");
            c.contains("populate_write=true") || c.contains("populate_write:true")
        })
        .map(|l| l.trim().to_string()) // trimmed, so reindentation cannot make this test fail
        .collect();
    // Exactly one such line is legal: the struct initialiser in `ArenaState::new`. Comparing the whole vector
    // rather than its length means an added re-arm is named in the failure, and a missing constructor line
    // (which would make the screen pass on an empty set) fails too.
    assert_eq!(
        set_true,
        vec!["populate_write: true,".to_string()],
        "the latch must be one-way; only the constructor may set it true"
    );
    unsafe { drain_windows(&mut st) };
}

#[test]
fn prepare_window_records_the_arena_as_region_owner() {
    let _s = serialise();
    let mut st = ArenaState::new();
    assert!(st.prepare_window(FIB_UNITS, 0));
    let mut w = st.windows.unwrap();
    // SAFETY: the window created above.
    let win = unsafe { w.as_mut() };
    // `arena.hpp` compares this pointer against `this` six times ([arena_test-prepare-window-records-t-1], [arena_test-prepare-window-records-t-1], [arena_test-prepare-window-records-t-1], [arena_test-prepare-window-records-t-1], [arena_test-prepare-window-records-t-1]
    // [arena_test-prepare-window-records-t-2]), so a window whose owner is not its arena is a window no free path will accept. `NonNull::new`
    // returning Some also proves `owner_token` did not hand out null.
    let owner = win.region.owner.expect("`back` must record an owner");
    assert_eq!(
        owner.as_ptr(),
        core::ptr::from_mut(&mut st).cast::<core::ffi::c_void>(),
        "`[c61]` passes `this`"
    );
    unsafe { drain_windows(&mut st) };
}

#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "exceeds MAX_RANK"))]
#[cfg_attr(not(debug_assertions), should_panic(expected = "index out of bounds"))]
fn prepare_window_names_the_caller_when_no_shape_can_serve_the_rank() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // Plan §6 hazard [arena_test-prepare-window-names-the-1], second half: `MAX_RANK + 1` cannot be served by any ladder entry. Both profiles
    // are asserted, with different expected messages, so neither can pass vacuously and the divergence between
    // them is stated rather than papered over by a clamp:
    //   - debug: the `debug_assert` names the caller
    //   - release: the walk reaches `LAYOUTS[4]` and Rust's bounds check fires (upstream reads past the
    //     4-entry table silently, which is the thing the assert exists to prevent here)
    // A `should_panic` with no `expected` would pass on either message and prove nothing, which is the same
    // mistake an earlier test in this file made about `sync_ranks`' bounds guard.
    let _ = st.prepare_window(FIB_UNITS, MAX_RANK + 1);
    // Unreachable in both profiles; `drain_windows` is here so that if the panic ever stops happening the
    // window this call maps is still returned to the reservation for the tests that follow.
    unsafe { drain_windows(&mut st) };
}

// The [arena_test-prepare-window-names-the-2] publish-failure exit is **not** tested, and the reason is a property of the code, not a gap in
// effort: [`crate::region::publish`] returns false from four places - three in the in-reservation branch
// ([arena_test-prepare-window-names-the-3], [arena_test-prepare-window-names-the-3], [arena_test-prepare-window-names-the-3]) and one in the out-of-reservation branch ([arena_test-prepare-window-names-the-3]) - and a window
// that `back` just carved from the reservation takes the first branch with all three checks passing. Forcing it
// would mean corrupting the global table from a test, which would then make every later test in the process see
// a broken directory. The rollback lines themselves (`publish(_, false)`, `unback`, push to `idle_window`, clear
// `standby`) are the same operations `drain_windows` above already exercises in the same order, so the code is
// run under test even though the branch is not taken.

/// Plan §9.1a (U2 half): `mapped_bytes` is a balance that must return to its start.
///
/// The counter has one credit site (`prepare_window`, [arena_test-prepare-window-names-the-4]) and one debit site (`discard_window`, [arena_test-prepare-window-names-the-4])
/// both read the same `w.region.bytes`, so a cycle that provisions then discards is exact by construction *unless*
/// a site is dropped or doubled - the mechanical error this test exists to catch. `tracked` and `rank_mask` go back
/// with it because `untrack_window` is what clears them, so the same assertion also proves the teardown leaves no
/// dangling rank head, which is the bug that showed up as an intermittent SIGSEGV.
#[test]
fn mapped_bytes_returns_to_start_over_a_provision_discard_cycle() {
    let _s = serialise();
    let mut st = ArenaState::new();
    let start = st.mapped_bytes.load(Ordering::Acquire);
    assert_eq!(start, 0, "a fresh arena maps nothing");

    // Two windows, not one, so the balance is a sum and a single dropped or doubled site cannot hide inside a
    // self-consistent zero. Layout 3 (minimum_rank = MAX_RANK = 12) is the full window, which is also the only
    // shape `discard_window`'s `spare` arm ([arena_test-mapped-bytes-returns-to-1]) could ever accept, so the same shape is what the recycle test [arena_test-mapped-bytes-returns-to--1]
    // below needs.
    let mut per_window = 0usize;
    for i in 0..2 {
        assert!(st.prepare_window(FIB_UNITS, MAX_RANK), "cycle {i} must provision");
        let w = st.windows.expect("linked");
        // SAFETY: the window this call just created.
        let bytes = unsafe { w.as_ref() }.region.bytes;
        assert_ne!(bytes, 0, "a provisioned window must have backed something");
        per_window = bytes;
        assert_eq!(
            st.mapped_bytes.load(Ordering::Acquire),
            start + bytes * (i + 1),
            "cycle {i}: `[c62]` credits exactly one window's `bytes`, and nothing else moves the counter"
        );
    }
    let peak = st.mapped_bytes.load(Ordering::Acquire);
    assert_eq!(peak, start + per_window * 2, "both credits landed");

    // Discard in list order, which is head-first, i.e. the same order the destructor's `while (windows)`
    // drain ([arena_test-mapped-bytes-returns-to-2]) uses. [arena_test-mapped-bytes-returns-to--2]
    //
    // First, put the head window in the one state that distinguishes [arena_test-mapped-bytes-returns-to-3]'s two terms. Upstream reaches it via [arena_test-mapped-bytes-returns-to--3]
    // reserve_run, which does *both* w.pages_in_use += units ([arena_test-mapped-bytes-returns-to-4]) and account(free_pages, free_pages [arena_test-mapped-bytes-returns-to--4]
    // units) ([arena_test-mapped-bytes-returns-to-5]); U3 owns that function, so the pair is applied by hand here rather than just the field. [arena_test-mapped-bytes-returns-to--5]
    // Without the matching debit the state is one upstream could never hold, and without the field the test cannot
    // tell `units - pages_in_use` from a bare `units` - an injection that dropped the second term survived an
    // earlier draft of this test for exactly that reason.
    const HELD: usize = 4;
    {
        let mut head = match st.windows {
            Some(h) => h,
            None => panic!("expected two windows on the list"),
        };
        // SAFETY: live window on this arena's list, owner thread.
        let win = unsafe { head.as_mut() };
        assert!(
            usize::from(win.pages_in_use) + HELD <= win.region.bytes / FIB_UNIT,
            "cannot hand out more pages than the window has"
        );
        win.pages_in_use += u16::try_from(HELD).unwrap();
        let free = st.free_pages.load(Ordering::Relaxed);
        ArenaState::account(&st.free_pages, free - HELD);
    }
    while st.windows.is_some() {
        let before = st.mapped_bytes.load(Ordering::Acquire);
        let mut head = st.windows.expect("checked above");
        // SAFETY: live window at the head of this arena's list, on the owner thread.
        let bytes = unsafe { head.as_ref() }.region.bytes;
        // SAFETY: as above; `recycle: false` so the mapping is released rather than aliased into `spare`.
        unsafe { st.discard_window(head.as_mut(), false) };
        let after = st.mapped_bytes.load(Ordering::Acquire);
        assert!(after < before, "the debit must strictly lower the balance");
        assert_eq!(after, before - bytes, "`[c63]` subtracts exactly `w.bytes`");
    }
    assert_eq!(
        st.mapped_bytes.load(Ordering::Acquire),
        start,
        "a full provision/discard cycle must return mapped_bytes to its start"
    );
    assert_eq!(st.window_count, 0, "`[c64]` decremented it back too");
    assert_eq!(st.rank_mask, 0, "no rank may outlive its window");
    assert!(
        st.ranks.iter().all(|r| r.is_none()),
        "and no head may point at released address space"
    );
    assert!(
        st.inventory.iter().all(|&n| n == 0),
        "`track(None, None)`-direction detach must zero the inventory this window contributed"
    );
    // [arena_test-mapped-bytes-returns-to-6] credited both windows in full, [arena_test-mapped-bytes-returns-to-6]-equivalent debited HELD, and [arena_test-mapped-bytes-returns-to-6] owes units [arena_test-mapped-bytes-returns-to--6]
    // pages_in_use` per window, so the balance lands back on zero only if the subtraction used the field.
    assert_eq!(
        st.free_pages.load(Ordering::Acquire),
        0,
        "`[c65]` must cancel `[c66]` *and* the `[c67]`-style debit: the term is `units - pages_in_use`"
    );
    // Unmapping the objects themselves is the helper's job and is not part of the counter's contract.
    unsafe { drain_windows(&mut st) };
}

// ---------------------------------------------------------------------------
// advance_window ([arena_test-mapped-bytes-returns-to-7]). [arena_test-mapped-bytes-returns-to--7]
//
// Every expected number below comes from a measurement on this board, not from reading the tables by eye:
//   LAYOUTS pages = [15, 63, 255, 511], max_rank = [5, 8, 11, 12], mask = [0b100010, 0b100010000,
//   0b100001000001, 0b1001010010100]
//   YIELDS column 0 = [1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233, 377] (Fibonacci; 0 below the diagonal, 1 on it)
//   RANK_COUNT = 13, FIB_UNIT = 4096, FIB_UNITS = 511, SHEET_ALIGN = 2097152
//
// The function has three exits and each one is a *decision not to provision*. Tests 1 and 2 are therefore written
// as pairs: the state is chosen so that only one early-out can fire, and the other is deliberately made false. If
// either condition were deleted the remaining path would fall through to `prepare_window`, which is observable as
// a new window plus a `mapped_bytes` credit - so neither assertion is vacuous. Test 3 covers the standby case,
// where both early-outs are skipped by construction, and test 4 pins the batch arithmetic.
//
// # Negative injections actually run against these tests
//
// Ten, each reverted and the file's hash checked against the pre-injection blob
// (`b477a82aa39966fb5508666bf05e6e2bf4c58f18`) so no loop ran on a half-restored file. Nine were caught:
//   1 [arena_test-mapped-bytes-returns-to-8] early return removed -> `advance_window_stops_once_supply_covers_the_demand` failed [arena_test-mapped-bytes-returns-to--8]
//   2 [arena_test-mapped-bytes-returns-to-9] early return removed -> `advance_window_stops_when_the_window_is_already_committed` failed [arena_test-mapped-bytes-returns-to--9]
//   3 `min(64, ...)` removed -> `advance_window_caps_the_batch_at_sixty_four` failed
//   4 the [arena_test-mapped-bytes-returns-to-10] ternary made to read `next_layout` always -> `..._uses_the_standbys_own_layout_not_the_cursor` [arena_test-mapped-bytes-returns-to--10]
//      failed (only after the test was reversed; see the note in that test, and note that the claim drawn from it
//      at first - that over-provisioning is unobservable - was itself wrong and is corrected there)
//   5 [arena_test-mapped-bytes-returns-to-11]'s `!standby` conjunct removed -> `..._standby_suppresses_both_early_outs` failed [arena_test-mapped-bytes-returns-to--11]
//   6 [arena_test-mapped-bytes-returns-to-12]'s `!standby` conjunct removed -> same test failed [arena_test-mapped-bytes-returns-to--12]
//   7 the `YIELDS` lookup dropped from the supply term -> three tests failed
//   8 `max(2, ...)` removed -> `advance_window_floors_the_batch_at_two` failed
//   9 the `standby->touched` read at [arena_test-mapped-bytes-returns-to-13] made to return 0 -> same test failed [arena_test-mapped-bytes-returns-to--13]
//
//   10 `& (u32::MAX << rank)` removed from the walk -> **survived, and provably could not have been caught**: with
//      `rank` = 0 the mask is the identity, and for `rank` > 0 every skipped source `s < rank` contributes
//      `YIELDS[s][rank]`, which the measured table gives as 0 (the triangle above the diagonal is all zeroes).
//      So the unmasked walk accumulates the same 0 over more iterations, and because the in-loop test depends only
//      on `supply`, which those iterations do not change, no observable differs. The mask is an optimisation, not
//      semantics. Recorded rather than papered over, because "injection survived" otherwise reads as a weak test.
// ---------------------------------------------------------------------------

/// [arena_test-mapped-bytes-returns-to-14]: the walk must stop as soon as projected supply covers demand, *inside* the loop. [arena_test-mapped-bytes-returns-to--14]
#[test]
fn advance_window_stops_once_supply_covers_the_demand() {
    let _s = serialise();
    let mut st = ArenaState::new();
    assert!(st.prepare_window(FIB_UNITS, 0), "need one tracked window to have any supply");
    // Measured: layout 0 has mask 0b100010, so rank bits 1 and 5, and `track` put exactly one block on each.
    assert_eq!(st.rank_mask, 0b100010, "the arena mask is the window's own tree mask");
    assert_eq!([st.inventory[1], st.inventory[5]], [1, 1]);

    let mut head = st.windows.expect("prepare_window linked it");
    // SAFETY: the window this test just caused to be created, and it is reachable only here.
    let w = unsafe { head.as_mut() };
    // [arena_test-advance-window-stops-onc-1] must be provably false here so only [arena_test-advance-window-stops-onc-1] can fire: this window is on layout 0, so
    // `w.region.bytes / FIB_UNIT` = 15, and pages_in_use 15 gives 15 * 4 = 60, which is not < 15. Upstream's
    // `reserve_run` owns this field ([arena_test-advance-window-stops-onc-2]), so writing it here stands in for that caller.
    w.pages_in_use = 15;

    let mapped_before = st.mapped_bytes.load(Ordering::Acquire);
    let windows_before = st.window_count;

    // `next` is read from `next_layout`, which a *completed* `prepare_window` already stepped to 1 ([arena_test-advance-window-stops-onc-3]), so
    // next = LAYOUTS[1].pages = 63 - not the 15 a reader would get from the window in hand. units = 16 gives
    // 63 / 16 = 3. The walk covers rank_mask 0b100010, i.e. sources 1 and 5:
    //   source 1: supply = 1 * YIELDS[1][0] = 2, and 2 > 3 is false, so the loop continues
    //   source 5: supply = 2 + 1 * YIELDS[5][0] = 2 + 13 = 15, and 15 > 3 -> return
    // The first iteration being short of the threshold is what makes this a walk rather than a single term. Worth
    // recording that the *placement* of the test inside the loop ([arena_test-advance-window-stops-onc-4]) is not observable from here: `supply`
    // only ever grows, since `inventory` and `YIELDS` are both non-negative, so "some prefix exceeds the threshold"
    // and "the total exceeds it" are the same proposition. Moving the check after the loop would change no
    // assertion in this suite. What is testable, and what this test does test, is that the threshold is `next /
    // units` and that exceeding it returns *before* provisioning.
    st.advance_window(w, 0, 16);

    assert_eq!(
        st.window_count, windows_before,
        "`[c68]` returns before `[c69]`, so nothing is provisioned"
    );
    assert_eq!(st.mapped_bytes.load(Ordering::Acquire), mapped_before, "and no credit is taken");
    assert!(st.standby.is_none(), "the early return must not leave a seam open");

    unsafe { drain_windows(&mut st) };
}

/// [arena_test-advance-window-stops-onc-5]: with supply already past 2, a window that is still mostly untouched must *not* be abandoned - the
/// guard's job is the opposite, to stop once the window is well committed. Reached here because [arena_test-advance-window-stops-onc-6] cannot fire.
#[test]
fn advance_window_stops_when_the_window_is_already_committed() {
    let _s = serialise();
    let mut st = ArenaState::new();
    assert!(st.prepare_window(FIB_UNITS, 0));

    let mut head = st.windows.expect("linked");
    // SAFETY: as above.
    let w = unsafe { head.as_mut() };
    w.pages_in_use = 0;

    let mapped_before = st.mapped_bytes.load(Ordering::Acquire);
    // next = LAYOUTS[next_layout = 1].pages = 63, so units = 1 puts the [arena_test-advance-window-stops-whe-1] threshold at 63. The whole walk
    // only reaches supply = 2 + 13 = 15, so `15 > 63` is false on every iteration and [arena_test-advance-window-stops-whe-2] cannot fire - control
    // reaches [arena_test-advance-window-stops-whe-3] alone: supply 15 > 2, and this window is on layout 0 with region.bytes / FIB_UNIT = 15, so
    // pages_in_use 0 * 4 = 0 < 15 is true and the guard returns.
    st.advance_window(w, 0, 1);

    // The window has not been touched at all (`pages_in_use` 0), and upstream's rule returns in exactly that
    // case: pre-touching is for windows that are already being consumed, not for an empty one.
    assert_eq!(st.window_count, 1, "`[c70]` returns before `[c71]`");
    assert_eq!(st.mapped_bytes.load(Ordering::Acquire), mapped_before);
    assert!(
        st.standby.is_none(),
        "advance_window must not create a window of its own on this path"
    );

    unsafe { drain_windows(&mut st) };
}

/// [arena_test-advance-window-stops-whe-4]/[arena_test-advance-window-stops-whe-4]: a standby suppresses *both* early-outs, and `next` comes from the standby's own layout rather
/// than the arena's cursor.
///
/// The `w` argument is a standalone boxed window, not the standby. That is deliberate and load-bearing for
/// soundness rather than tidiness: `advance_window` reaches the standby through `self.standby` and `prepare_window`
/// then writes to it, so passing the standby itself as `w` would hold a `&Window` across a mutation of the same
/// object - undefined behaviour that the borrow checker cannot see because `standby` is a `NonNull`. Upstream's
/// real caller cannot hit this: `reserve_run` passes a window from `windows`, and a standby is by construction not
/// linked there until [arena_test-advance-window-stops-whe-5].
#[test]
fn advance_window_standby_suppresses_both_early_outs() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // One tracked window, so the arena has real supply: mask 0b100010, inventory[1] = inventory[5] = 1, which
    // measures out to supply = 1 * 2 + 1 * 13 = 15 across the rank-0 walk.
    assert!(st.prepare_window(FIB_UNITS, 0));
    assert_eq!(st.inventory[1], 1);
    assert_eq!(st.inventory[5], 1);
    // Cursor is now 1, and the standby that follows lands on layout 1 = 63 pages. So `next` is 63 whether read
    // from the cursor or from the standby, and the *suppression* is what this test proves, not the layout choice.
    assert_eq!(st.next_layout, 1);
    assert!(st.prepare_window(3, 0), "a partial leaves a standby");
    assert_eq!(st.window_count, 1, "the partial added no window");
    let sb_ptr = st.standby.expect("partial leaves standby").as_ptr();

    // A `w` chosen so that BOTH early-outs would fire if their `!standby` conjunct were dropped:
    //   [arena_test-advance-window-standby-s-1] with units 8: next / units = 63 / 8 = 7, and supply reaches 15 > 7 on the second iteration.
    //   [arena_test-advance-window-standby-s-2]: supply 15 > 2, and pages_in_use 0 * 4 = 0 < 63 = bytes / FIB_UNIT.
    // Suppressing them is the only reason this call reaches `prepare_window` at all.
    let arg = Box::new(Window::new());
    // SAFETY: a window this test owns outright via `Box::new`, live for the rest of the test, and only its two
    // read fields are set. `base` stays null, which is fine because `advance_window` never dereferences it.
    let arg = unsafe { &mut *Box::into_raw(arg) };
    arg.region.bytes = usize::from(LAYOUTS[1].pages) * FIB_UNIT;
    arg.pages_in_use = 0;

    st.advance_window(arg, 0, 8);

    // Reclaim the argument before anything else, so a later assertion failure cannot strand the mapping: a
    // `Window` is dominated by its `runs` array, so leaking one per test is not a rounding error.
    // SAFETY: `arg` came from `Box::into_raw` above and nothing else owns it.
    unsafe { drop(Box::from_raw(arg as *mut Window)) };

    // next = 63, touched = 3, so remaining = 60 and supply = 15 gives
    // batch = min(64, max(2, (60 + 15) / (15 + 1))) = min(64, 4) = 4.
    // SAFETY: the standby `prepare_window` created and did not free; nothing else writes it while this borrow
    // lives, because `advance_window` already returned.
    let sb = unsafe { &*sb_ptr };
    assert_eq!(
        sb.touched,
        3 + 4,
        "both early-outs must be suppressed by the standby, then batch by 4"
    );
    assert_eq!(
        st.window_count, 1,
        "and the standby must not have been abandoned for a second window"
    );
    assert!(st.standby.is_some(), "still incomplete");

    // Complete it so `drain_windows` owns the teardown, matching upstream's destructor which handles a leftover
    // standby separately ([arena_test-advance-window-standby-s-3]).
    assert!(st.prepare_window(FIB_UNITS, 0));
    unsafe { drain_windows(&mut st) };
    assert_eq!(st.mapped_bytes.load(Ordering::Acquire), 0, "both windows debited");
}

/// [arena_test-advance-window-standby-s-4] alone: `standby ? standby->layout : next_layout`. In every other test here the standby was created at
/// the current cursor, so both operands of that ternary agree and either one passes. This one forces them apart.
///
/// The direction matters, and an earlier version of this test got it wrong. Putting the standby on the *smaller*
/// layout and reading `next` from the larger cursor makes the batch far too big - big enough to cross the window's
/// own ceiling, where `prepare_window` clamps `end = units.min(touched + pages)` ([arena_test-advance-window-standby-s-5]) - so both readings drive
/// `touched` to `units` and finish the window identically. That injection survived.
///
/// Do not read that as "over-provisioning is invisible", which is what I wrote in the lane doc and later measured
/// to be false. The clamp only hides an oversized batch when the batch *overshoots* `units`. A window still early
/// in its life has room, and then any change to `batch` shows in `touched` directly: adding a bare `+ 1` to the
/// batch expression breaks four tests here, because they assert exact `touched` values (67 becomes 68, 247 becomes
/// 248, and so on). The honest rule is that a test must keep the injected value on the same side of `units` as the
/// correct value, or the clamp swallows the difference.
///
/// That experiment also settled what the clamp is *for*, since nothing here asserted it. Deleting it entirely
/// (`end = win.touched + pages`) makes each of the five provisioning tests I probed - the two `prepare_window`
/// success/partial pair and the three `advance_window` batch tests - die with SIGSEGV instead of failing an
/// assertion. The clamp is a bounds guard for writes past `region.bytes`, not a rounding convenience. Crashing is
/// coverage of a kind, but the weakest: it says something broke without saying which invariant did, and the whole
/// binary aborts, so later tests in the same run report nothing at all.
#[test]
fn advance_window_uses_the_standbys_own_layout_not_the_cursor() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // Standby on layout 2 = 255 pages, touched 3.
    st.next_layout = 2;
    assert!(st.prepare_window(3, 0), "partial on layout 2");
    let sb_ptr = st.standby.expect("partial leaves standby").as_ptr();
    // SAFETY: the standby this call just created and did not free.
    assert_eq!(
        unsafe { &*sb_ptr }.layout,
        2,
        "the standby must be on the large shape for this to discriminate"
    );
    assert_eq!(unsafe { &*sb_ptr }.touched, 3);

    // Pull the cursor *back*. Upstream never does this: [arena_test-advance-window-uses-the-1] only advances, and only on a completed provisioning [arena_test-advance-window-uses-the--1]
    // which also clears the standby at [arena_test-advance-window-uses-the-2]. But [arena_test-advance-window-uses-the-2] is written as though the two could disagree, and making [arena_test-advance-window-uses-the--2]
    // them disagree is the only way to observe which one the expression reads.
    st.next_layout = 0;

    // standby present, so both early-outs are skipped and supply is irrelevant (rank_mask is 0 anyway: nothing is
    // tracked yet, no window completed).
    //   correct, from the standby's layout 2: next = 255, remaining = 252,
    //     batch = min(64, max(2, 252 / 1)) = 64 -> touched 3 + 64 = 67, still open.
    //   injected, from the cursor 0:            next = 15,  remaining = 12,
    //     batch = min(64, max(2, 12 / 1)) = 12   -> touched 15, still open.
    // Both leave the seam open, which is why the assertion is on the count, not on completion.
    let arg = unsafe { &mut *Box::into_raw(Box::new(Window::new())) };
    st.advance_window(arg, 0, 1);
    // SAFETY: created by `Box::into_raw` immediately above, and nothing else owns it.
    unsafe { drop(Box::from_raw(arg as *mut Window)) };

    // SAFETY: the live standby; `advance_window` has returned so nothing else writes it.
    let sb = unsafe { &*sb_ptr };
    assert_eq!(sb.touched, 67, "next must come from the standby's 255 pages, not the cursor's 15");
    assert_eq!(sb.layout, 2, "and the standby must not have been re-shaped");
    assert!(st.standby.is_some(), "67 of 255, so the seam stays open");
    assert_eq!(st.window_count, 0, "nothing completed");
    assert_eq!(st.mapped_bytes.load(Ordering::Acquire), 0, "and a partial takes no credit");

    // Finish it so `drain_windows` owns the teardown; upstream's destructor handles a leftover standby at its own
    // [arena_test-advance-window-uses-the-3], which no test helper here reproduces. [arena_test-advance-window-uses-the--3]
    assert!(st.prepare_window(FIB_UNITS, 0), "and it must still be resumable afterwards");
    unsafe { drain_windows(&mut st) };
    assert_eq!(
        st.mapped_bytes.load(Ordering::Acquire),
        0,
        "the 255-page window must debit exactly what it credited"
    );
}

/// [arena_test-advance-window-uses-the-4]: the `max(2, ...)` floor on `batch`. It only bites when `(remaining + supply) / (supply + 1)` is 0 or 1 [arena_test-advance-window-uses-the--4]
/// which needs a nearly-finished standby sitting on top of a large supply - the ordinary cases are all clamped
/// away by `prepare_window` and cannot see the difference.
#[test]
fn advance_window_floors_the_batch_at_two() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // One completed window, for real supply: rank_mask 0b100010, inventory[1] = inventory[5] = 1, so the rank-0
    // walk measures supply = 1 * YIELDS[1][0] + 1 * YIELDS[5][0] = 2 + 13 = 15.
    assert!(st.prepare_window(FIB_UNITS, 0));
    assert_eq!(st.inventory[1], 1);
    assert_eq!(st.inventory[5], 1);

    // Standby on layout 2 (255 pages). `touched` is then pushed to 245 so remaining = 10; upstream's `reserve_run`
    // owns that field ([arena_test-advance-window-floors-th-1]), and no cheap call sequence reaches it, so it is written directly. Only the
    // arithmetic is being steered: pages past 245 are not faulted, and `prepare_window` will write them in bounds
    // because `back` mapped all 255 for this layout (`region.bytes` is asserted below to keep that honest).
    st.next_layout = 2;
    assert!(st.prepare_window(3, 0));
    let sb_ptr = st.standby.expect("partial leaves standby").as_ptr();
    // SAFETY: the standby this call created; `advance_window` has not run yet so nothing else writes it.
    assert_eq!(unsafe { &*sb_ptr }.region.bytes, 255 * FIB_UNIT);
    // SAFETY: as above.
    unsafe { &mut *sb_ptr }.touched = 245;

    // next = 255, remaining = 10, supply = 15: (10 + 15) / (15 + 1) = 25 / 16 = 1, so the floor lifts batch to 2.
    // Without `max(2, ...)` batch would be 1 and touched would stop at 246.
    let arg = unsafe { &mut *Box::into_raw(Box::new(Window::new())) };
    st.advance_window(arg, 0, 1);
    // SAFETY: as above, reclaimed at once.
    unsafe { drop(Box::from_raw(arg as *mut Window)) };

    // SAFETY: the live standby, and `advance_window` has returned.
    let sb = unsafe { &*sb_ptr };
    assert_eq!(sb.touched, 245 + 2, "batch must be floored at 2, not the quotient 1");
    assert!(st.standby.is_some(), "247 of 255, still open");
    assert_eq!(st.window_count, 1, "only the first window");

    assert!(st.prepare_window(FIB_UNITS, 0));
    unsafe { drain_windows(&mut st) };
    assert_eq!(st.mapped_bytes.load(Ordering::Acquire), 0, "both windows debited");
}

/// [arena_test-advance-window-floors-th-2]: the `min(64, ...)` cap on `batch`. Upstream's own bound, and it is the only thing keeping one call from
/// faulting in a whole window's worth of pages at once: without it `batch` would be 508 and the window would
/// complete in a single step.
#[test]
fn advance_window_caps_the_batch_at_sixty_four() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // Force the widest shape so `remaining` is large enough for the cap to bite: layout 3 is 511 pages.
    st.next_layout = 3;
    assert!(st.prepare_window(3, 0));
    let sb_ptr = st.standby.expect("partial leaves standby").as_ptr();
    assert_eq!(
        unsafe { &*sb_ptr }.layout,
        3,
        "the cursor must have been honoured, or the cap is not being tested"
    );

    // Standby present, so supply and both guards are irrelevant to the outcome; with supply = 0 (nothing tracked
    // yet) batch = min(64, max(2, 508 / 1)) = 64.
    let arg = unsafe { &mut *Box::into_raw(Box::new(Window::new())) };
    st.advance_window(arg, 0, 1);
    // SAFETY: as above, reclaimed immediately for the same reason.
    unsafe { drop(Box::from_raw(arg as *mut Window)) };

    // SAFETY: the live standby, and `advance_window` has returned.
    let sb = unsafe { &*sb_ptr };
    assert_eq!(sb.touched, 3 + 64, "the cap is 64, so touched must stop at 67");
    assert_eq!(st.window_count, 0, "a capped batch cannot have completed the window");
    assert!(st.standby.is_some());
    // Without the `min`, batch would be 508 and the window would finish in one call - which is the failure this
    // test exists to catch, and it is detectable precisely because the completion would have taken the counters.
    assert_eq!(
        st.mapped_bytes.load(Ordering::Acquire),
        0,
        "no credit while the standby is incomplete"
    );

    assert!(st.prepare_window(FIB_UNITS, 0), "and it must still be resumable afterwards");
    unsafe { drain_windows(&mut st) };
}

// ---------------------------------------------------------------------------------------
// U3a: the four list operations - `unlink_run` ([arena_test-advance-window-caps-the-1]), `list_run` [arena_test-advance-window-caps-the--1]
// ([arena_test-advance-window-caps-the-2]), `can_reclaim` ([arena_test-advance-window-caps-the-2]), `park` ([arena_test-advance-window-caps-the-2]). [arena_test-advance-window-caps-the--2]
//
// Nothing here publishes to `region` or carves the process-wide reservation, so unlike the
// provisioning tests above these need no `serialise()` guard: they are pure pointer surgery on
// heap objects this file owns and releases.
// ---------------------------------------------------------------------------------------

/// Read a run's links and membership bits while the arena still holds a `NonNull` into it. A
/// long-lived `&mut Run` cannot coexist with that, so the assertions go through the raw pointer.
///
/// Returns `(next, prev, listed, parked)`.
///
/// # Safety
///
/// `p` must be live and not concurrently borrowed.
unsafe fn run_state(p: *mut Run) -> (Option<NonNull<Run>>, Option<NonNull<Run>>, bool, bool) {
    // SAFETY: caller's precondition; this is a read-only snapshot with no reference kept alive.
    let r = unsafe { &*p };
    (r.next, r.prev, r.listed, r.parked)
}

/// Reclaim a run this test created with `Box::into_raw`.
///
/// # Safety
///
/// Each pointer must come from `Box::into_raw` and be unreachable from any arena list.
unsafe fn free_runs(runs: &[*mut Run]) {
    for &p in runs {
        // SAFETY: caller's precondition; each is reclaimed exactly once and no list still names it.
        unsafe { drop(Box::from_raw(p)) };
    }
}

/// `Box::into_raw` a count of fresh runs, so their addresses stay stable while `active[]` holds them.
fn boxed_runs(n: usize) -> Vec<*mut Run> {
    (0..n).map(|_| Box::into_raw(Box::new(Run::new()))).collect()
}

#[test]
fn unlink_run_is_idempotent_and_reports_whether_it_detached() {
    let mut st = ArenaState::new();
    let runs = boxed_runs(1);
    let p = runs[0];
    // SAFETY: `p` is live for the whole test and each call borrows it exclusively.
    unsafe {
        // [arena_test-unlink-run-is-idempotent-1]: an unlisted run is a no-op. Upstream returns `void`; the Rust `bool`
        // makes the branch observable, which is what lets release_run[arena_test-unlink-run-is-idempotent-2] keep its own
        // `if ( r.listed )` guard without double-unlinking silently.
        assert!(!(*p).listed, "a fresh run is not listed");
        assert!(!st.unlink_run(&mut *p), "unlinking an unlisted run must report no work");
        assert_eq!(run_state(p), (None, None, false, false), "and change nothing");

        st.list_run(&mut *p);
        assert!(st.active[usize::from((*p).cls)].is_some(), "the class anchor names it");
        assert!(st.unlink_run(&mut *p), "a listed run must report the detach");

        // [arena_test-unlink-run-is-idempotent-3]: both links clear *with* the bit. A stale `next` left behind would be
        // followed as a live list edge by the next walk of this class.
        assert_eq!(run_state(p), (None, None, false, false), "links and `listed` clear together");
        assert_eq!(st.active[usize::from((*p).cls)], None, "the sole element empties the anchor");

        // Idempotent again, which is the property U3b's `evict` loop leans on.
        assert!(!st.unlink_run(&mut *p), "a second unlink must be a no-op");
    }
    unsafe { free_runs(&runs) };
}

#[test]
fn list_run_pushes_at_the_head_and_unlink_splices_the_middle() {
    let mut st = ArenaState::new();
    let runs = boxed_runs(3);
    let (a, b, c) = (runs[0], runs[1], runs[2]);
    // SAFETY: three live runs, each call borrowing exactly one exclusively.
    unsafe {
        for p in runs.iter() {
            (**p).cls = 7;
        }
        // Listed a, b, c: each push takes the head ([arena_test-list-run-pushes-at-the-h-1] then [arena_test-list-run-pushes-at-the-h-1]), so the list reads c -> b -> a.
        st.list_run(&mut *a);
        st.list_run(&mut *b);
        st.list_run(&mut *c);
        assert_eq!(st.active[7], NonNull::new(c), "the last listed run is the head");
        assert_eq!(run_state(c).0, NonNull::new(b), "c reaches b");
        assert_eq!(run_state(b).0, NonNull::new(a), "b reaches a");
        assert_eq!(run_state(a).0, None, "a is the tail");
        assert_eq!(run_state(a).1, NonNull::new(b), "a points back at b (`[c72]`)");
        assert_eq!(run_state(b).1, NonNull::new(c), "b points back at c");
        assert_eq!(run_state(c).1, None, "the head has no predecessor");

        // Middle removal: [arena_test-list-run-pushes-at-the-h-2] gives the predecessor our successor, [arena_test-list-run-pushes-at-the-h-2] gives the successor
        // our predecessor, so c and a become adjacent and b leaves fully detached.
        assert!(st.unlink_run(&mut *b));
        assert_eq!(st.active[7], NonNull::new(c), "a middle removal must not move the head");
        assert_eq!(run_state(c).0, NonNull::new(a), "c reaches a directly now");
        assert_eq!(run_state(a).1, NonNull::new(c), "a points back at c directly");
        assert_eq!(run_state(b), (None, None, false, false), "b comes out clean");

        // Head removal writes the anchor instead of a neighbour ([arena_test-list-run-pushes-at-the-h-3]).
        assert!(st.unlink_run(&mut *c));
        assert_eq!(st.active[7], NonNull::new(a), "a becomes the head");
        assert_eq!(run_state(a).1, None, "a has no predecessor now");
        assert!(st.unlink_run(&mut *a));
        assert_eq!(st.active[7], None, "the last removal empties the anchor");
    }
    unsafe { free_runs(&runs) };
}

#[test]
fn active_lists_are_per_class_so_one_unlink_cannot_reach_another() {
    let mut st = ArenaState::new();
    let runs = boxed_runs(2);
    let (a, b) = (runs[0], runs[1]);
    // SAFETY: two live runs, borrowed exclusively one at a time.
    unsafe {
        (*a).cls = 3;
        (*b).cls = 4;
        st.list_run(&mut *a);
        st.list_run(&mut *b);
        // Two classes are two anchors. A shared `next` field makes a cross-class splice the
        // obvious failure mode here, so both successors must be null, not each other.
        assert_eq!(st.active[3], NonNull::new(a));
        assert_eq!(st.active[4], NonNull::new(b));
        assert_eq!(run_state(a).0, None, "class 3 holds only a");
        assert_eq!(run_state(b).0, None, "class 4 holds only b");

        assert!(st.unlink_run(&mut *a));
        assert_eq!(st.active[4], NonNull::new(b), "class 4 survives a class-3 unlink");
        assert_eq!(st.active[3], None);
        assert!(st.unlink_run(&mut *b), "b is still listed and removable");
    }
    unsafe { free_runs(&runs) };
}

#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "is outside the 129-entry active list"))]
fn list_run_names_a_corrupt_class_instead_of_writing_out_of_bounds() {
    let mut st = ArenaState::new();
    let runs = boxed_runs(1);
    let p = runs[0];
    // `cls` is a raw `u8`; its valid 0..=128 range is emergent (`classes_by_size` over a 4096-byte
    // table) against a 129-entry array ([arena_test-list-run-names-a-corrupt-1]), so the guard is real and not redundant.
    // The release profile must NOT panic: it takes the early return, and that half is asserted
    // below, which the `cfg_attr` pair makes explicit rather than hiding.
    unsafe {
        (*p).cls = FIB_CLASSES as u8;
        st.list_run(&mut *p);
        // Release profile reaches here.
        assert!(!(*p).listed, "a rejected run must not be marked listed");
        assert_eq!(run_state(p), (None, None, false, false), "and nothing else may change");
    }
    unsafe { free_runs(&runs) };
}

#[test]
fn park_pushes_on_the_rank_list_and_bumps_the_count() {
    let mut st = ArenaState::new();
    let runs = boxed_runs(2);
    let (a, b) = (runs[0], runs[1]);
    // SAFETY: two live runs, borrowed exclusively one at a time.
    unsafe {
        for p in runs.iter() {
            (**p).rank = 6;
            (**p).cls = 0;
        }
        assert!(st.park(&mut *a));
        assert_eq!(st.parked[6], NonNull::new(a), "a lone parked run is the head (`[c73]`)");
        assert_eq!(st.parked_count[6], 1, "the count U3b compares against PARKED_LIMIT (`[c74]`)");
        assert!((*a).parked, "`parked` is set after the list is consistent (`[c75]`)");
        assert_eq!(run_state(a).0, None, "nothing was on the list, so no successor");

        assert!(st.park(&mut *b));
        assert_eq!(st.parked[6], NonNull::new(b), "singly-linked push: last in is head");
        assert_eq!(st.parked_count[6], 2);
        assert_eq!(run_state(b).0, NonNull::new(a), "the old head becomes b's successor (`[c76]`)");
        assert_eq!(run_state(a).0, None, "a is the tail");
        // `park` never writes `prev`: the parked list is singly linked, unlike the class list.
        assert_eq!(run_state(b).1, None, "park must not leave a prev pointer set");
        assert_eq!(run_state(a).1, None);
        // Note what the two lists share: both thread through `next`, so `listed` and `parked`
        // cannot both be true for one run. Upstream keeps them apart at the *call sites*
        // (`cache_whole` only for `!cls`, `list_run` only inside `if ( r->cls )`), never inside
        // `park` itself - recorded here so a later reader does not "fix" it by adding a test.
    }
    unsafe { free_runs(&runs) };
}

#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "outside the 13-entry parked arrays"))]
fn park_refuses_an_out_of_range_rank_without_touching_state() {
    let mut st = ArenaState::new();
    let runs = boxed_runs(1);
    let p = runs[0];
    // Upstream indexes off the end of both `parked` and `parked_count` ([arena_test-park-refuses-an-out-of-r-1]); this port
    // refuses. Release must not panic, and must leave the state bit-for-bit alone.
    unsafe {
        (*p).rank = RANK_COUNT as u8;
        assert!(!st.park(&mut *p), "release profile: refused, not written");
        assert_eq!(st.parked_count[RANK_COUNT - 1], 0, "no counter was incremented");
        assert!(!(*p).parked, "and the flag was not set");
        assert_eq!(run_state(p), (None, None, false, false), "no link was written either");
    }
    unsafe { free_runs(&runs) };
}

#[test]
fn can_reclaim_passes_an_empty_window_and_skips_unpublished_slots() {
    // Not `mut`: `can_reclaim` takes `&self`, matching upstream's `const`.
    let st = ArenaState::new();
    let w = Box::into_raw(Box::new(Window::new()));
    // SAFETY: `w` is live for the rest of the test and nobody else holds it.
    unsafe {
        // [arena_test-can-reclaim-passes-an-em-1] with an empty range is the vacuous C++ loop, so "reclaimable", not a failure.
        assert!(st.can_reclaim(&*w, 0, 0), "an empty page range is reclaimable");
        assert!(st.can_reclaim(&*w, 4, 4), "including away from the start");
        // A fresh window has no runs at all: every slot reads `node == 0`, which [arena_test-can-reclaim-passes-an-em-2] skips.
        assert!(st.can_reclaim(&*w, 0, FIB_UNITS), "an all-empty window is reclaimable");

        // A slot that carries blockers but was never published to the tree must still be skipped,
        // because [arena_test-can-reclaim-passes-an-em-3]'s `continue` precedes every other test. This is the ordering the C++
        // depends on: an unpublished slot's other fields are uninitialised garbage.
        (*w).runs[9].node = 0;
        (*w).runs[9].temporal = true;
        (*w).runs[9].retired = 3;
        assert!(st.can_reclaim(&*w, 9, 10), "node == 0 short-circuits before any other blocker");
    }
    unsafe { drop(Box::from_raw(w)) };
}

#[test]
fn can_reclaim_blocks_on_each_of_the_four_predicates() {
    let mut st = ArenaState::new();
    let w = Box::into_raw(Box::new(Window::new()));
    // SAFETY: `w` is live throughout; each mutation below is a plain field write on an owned box.
    unsafe {
        let r = &mut (*w).runs[4];
        r.node = 1; // published, so every later predicate is now in play
        r.cls = 0;
        r.rank = 2;
        r.slots = 4;
        r.used = 0;
        assert!(st.can_reclaim(&*w, 4, 5), "a published, idle, unblocked run is reclaimable");

        // [arena_test-can-reclaim-blocks-on-ea-1] blocker 1 of 3.
        r.temporal = true;
        assert!(!st.can_reclaim(&*w, 4, 5), "a temporal run is still reachable by time key");
        r.temporal = false;

        // blocker 2: `retired` slots are draining and must not be handed back.
        (*w).runs[4].retired = 1;
        assert!(!st.can_reclaim(&*w, 4, 5), "a retiring run blocks reclaim");
        (*w).runs[4].retired = 0;

        // blocker 3: quarantine, which is an *identity* test on this exact run, not a rank-level
        // flag - a different run of the same rank must not block it.
        (*w).runs[7].node = 1;
        (*w).runs[7].cls = 0;
        (*w).runs[7].rank = 2;
        (*w).runs[7].slots = 4;
        (*w).runs[7].used = 0;
        st.quarantined[2] = NonNull::new(&mut (*w).runs[7]);
        assert!(
            st.can_reclaim(&*w, 4, 5),
            "quarantine is pointer identity: run 4 is not the quarantined run of rank 2"
        );
        st.quarantined[2] = NonNull::new(&mut (*w).runs[4]);
        assert!(!st.can_reclaim(&*w, 4, 5), "but the quarantined run itself blocks");
        st.quarantined[2] = None;

        // [arena_test-can-reclaim-blocks-on-ea-2]: `used` is only the cheap gate in front of the per-slot scan. A run that
        // claims used slots but has none live passes - which is why the scan cannot be replaced by
        // `used == 0`, and why a stale `used` stalls reclaim instead of corrupting it.
        (*w).runs[4].used = 2;
        assert!(st.can_reclaim(&*w, 4, 5), "used with no live slot is still reclaimable");
        // Both ends of the range are marked, separately, because chicken's U3a mutation battery
        // (`probes-sam/mutate-u3a-sam.py`, M20 = `for slot in 1..slots`) survived an earlier
        // version of this test that only marked slot 1: skipping the first slot is invisible unless
        // the first slot is the live one. Slot 0 catches `1..slots`, slot `slots - 1` catches
        // `0..slots - 1`. Re-run it with `python3 probes-sam/mutate-u3a-sam.py release`.
        (*w).runs[4].live[0].store(1, Ordering::Release);
        assert!(
            !st.can_reclaim(&*w, 4, 5),
            "live slot 0 must block: a scan starting at 1 would silently release a run in use"
        );
        (*w).runs[4].live[0].store(0, Ordering::Release);
        (*w).runs[4].live[3].store(1, Ordering::Release);
        assert!(
            !st.can_reclaim(&*w, 4, 5),
            "live slot slots-1 must block: a short scan of the tail would do the same damage"
        );
        (*w).runs[4].live[3].store(0, Ordering::Release);
        assert!(st.can_reclaim(&*w, 4, 5), "clearing both unblocks");
        // NOTE [arena_test-can-reclaim-blocks-on-ea-3] is the reason the scan must be exhaustive at all: "used includes cached slots"
        // and a remote free stays live until the owner drains it, so any slot the scan skips can be a
        // block still handed out to another thread after the page is reclaimed.
        (*w).runs[4].live[2].store(1, Ordering::Release);
        assert!(!st.can_reclaim(&*w, 4, 5), "a middle slot blocks too");
        (*w).runs[4].live[2].store(0, Ordering::Release);

        // Out-of-range `end` is clamped rather than fatal, and the demand arm cannot fire on this
        // profile (`PROVISIONED` is const-asserted false at [arena_test-can-reclaim-blocks-on-ea-4]).
        assert!(st.can_reclaim(&*w, 0, FIB_UNITS + 50), "end is clamped to the run array");
        assert!(st.can_reclaim(&*w, FIB_UNITS + 50, FIB_UNITS + 60), "first past the end is empty");
    }
    unsafe { drop(Box::from_raw(w)) };
}

// ---------------------------------------------------------------------- release_run (U3b)
//
// These use a hand-built window rather than `prepare_window`, because what is under test is the bookkeeping of
// one release, not a real mapping. With `region.base` null the hint index of unit `u` collapses to `u & 255`
// ([arena_test-can-reclaim-blocks-on-ea-5] mixes in `page / (sheet_align / unit)`, which is 0 for the first window), so the slots the
// function must clear are computable here instead of being recovered from a mapped address.
//
// `tracked` and `frozen` are driven independently below even though production keeps them exact inverses
// ([arena_test-can-reclaim-blocks-on-ea-6] and [arena_test-can-reclaim-blocks-on-ea-6]; deviation 4 on `release_run` gives the proof). Deliberate: that pair is
// what the new `debug_assert` watches. A test that only ever set one of the two would pass whether the
// inventory argument was keyed on `tracked` or on `!frozen`, which is the distinction the assert protects.

/// One window holding a single rank-`rank` grant, marked live in `runs[page]`, with the accounting a real
/// `reserve_run` would leave behind (`pages_in_use += units`, a matching `free_pages` debit, the tier charge).
/// Returns the window, the node id, the page and the unit count.
unsafe fn release_setup(
    st: &mut ArenaState,
    rank: u8,
    cls: u8,
    tier: u8,
    tracked: bool,
) -> (*mut Window, u16, usize, usize) {
    // SAFETY: the caller takes ownership of `w` and releases it via `release_teardown`.
    unsafe {
        let w = Box::into_raw(Box::new(Window::new()));
        // Upstream order ([arena_test-release-setup-1], [arena_test-release-setup-1]): init untracked, then attach the inventory.
        (*w).tree.init(None, 3);
        if tracked {
            (*w).tree.track(None, Some(&mut st.inventory));
        }
        let id = (*w).tree.take(if tracked { Some(&mut st.inventory) } else { None }, rank);
        assert_ne!(id, crate::config::FIB_NIL, "a fresh window must have a rank-{rank} root");
        let node = crate::topology::TOPOLOGY.nodes[usize::from(id)];
        let units = usize::from(crate::topology::TOPOLOGY.sizes[usize::from(node.rank)]);
        let page = usize::from(node.start);

        let r = &mut (*w).runs[page];
        r.node = id;
        r.cls = cls;
        r.rank = rank;
        r.tier = tier;
        r.used = 1;
        r.slots = 4;
        (*w).pages_in_use = units as u16;
        (*w).runs_in_use = 1;
        st.tier_bytes[usize::from(tier)].store(units * FIB_UNIT, Ordering::Relaxed);
        // No `free_pages` debit here. `prepare_window` credits that counter at [arena_test-release-setup-2], and a hand-built window
        // never ran it, so debiting would underflow. The tests assert the release's credit as a *delta* from
        // whatever the counter held, which pins [arena_test-release-setup-3] exactly without inventing a baseline.
        for p in page..page + units {
            (*w).start[p].store(id + 1, Ordering::Release);
        }
        (w, id, page, units)
    }
}

/// Free a window built by [`release_setup`]. Only the `Box` is reclaimed; nothing here unmaps, because these
/// windows never had a mapping (`Window::new()` leaves `region` zeroed).
unsafe fn release_teardown(w: *mut Window) {
    // SAFETY: `w` came from `Box::into_raw` in `release_setup` and no other owner can reach it.
    unsafe { drop(Box::from_raw(w)) };
}

#[test]
fn release_run_hands_the_span_back_and_voids_the_run() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: `w` is live and unshared for the whole block, and `st` outlives it.
    unsafe {
        let (w, id, page, units) = release_setup(&mut st, 4, 7, 2, true);
        assert_eq!(units, 8, "rank 4 is eight units at this profile (fib 1,2,3,5,8)");
        // The page just past the span, so an off-by-one in the retract loop cannot pass.
        let outside = page + units;
        (*w).start[outside].store(99, Ordering::Release);
        let free_before = st.free_pages.load(Ordering::Acquire);
        let free_units_before = (*w).tree.free_units();

        st.release_run(&mut *w, page, false);

        let r = &(*w).runs[page];
        assert_eq!(r.node, 0, "`[c77]`: the run is void; this is what makes `evict` skip the page");
        assert_eq!(r.cls, 7, "release clears the node, not the classification");
        assert_eq!(
            r.rank, 4,
            "nor the rank: `take_parked` still indexes `parked[]` by it (`[c78]`)"
        );
        assert_eq!(r.used, 1, "`used` belongs to the slot path (U4), not to releasing the grant");
        for p in page..page + units {
            assert_eq!(
                (*w).start[p].load(Ordering::Acquire),
                0,
                "page {p} of the span must retract (`[c79]`)"
            );
        }
        assert_eq!((*w).start[outside].load(Ordering::Acquire), 99, "and no page outside it");
        assert_eq!((*w).pages_in_use, 0, "`[c80]`");
        assert_eq!((*w).runs_in_use, 0, "`[c81]`");
        assert_eq!(
            st.free_pages.load(Ordering::Acquire),
            free_before + units,
            "`[c82]` credits exactly the span, no more"
        );
        assert_eq!(st.tier_bytes[2].load(Ordering::Acquire), 0, "`[c83]` debits the tier charge");
        assert_eq!(st.tier_bytes[0].load(Ordering::Acquire), 0, "and touches no other tier");
        // The block is back in the forest. `mask` bit r only says "free list r is non-empty" ([arena_test-release-run-hands-the-sp-1])
        // and a coalesced buddy could satisfy that without this node being free, so the load-bearing claim is
        // about **this node id**: `release` ends by inserting `id` at its own rank, hence `AVAILABLE`
        // ([arena_test-release-run-hands-the-sp-2]). `free_units` is kept alongside it as the span check - a release that handed back the
        // wrong size would leave the state right and the total wrong.
        assert_eq!(
            (*w).tree.state(id),
            crate::tree::state::AVAILABLE,
            "the released node itself must be free again"
        );
        assert_eq!(
            (*w).tree.free_units(),
            free_units_before + units,
            "and it contributes exactly its own span"
        );
        assert!((*w).tree.tracked(), "releasing one block does not untrack the window");
        release_teardown(w);
    }
}

#[test]
fn release_run_clears_every_hint_that_names_this_run_and_no_other() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window; the runs boxed by `boxed_runs` outlive the assertions below.
    unsafe {
        let (w, id, page, units) = release_setup(&mut st, 4, 7, 2, true);
        let me = NonNull::new(&mut (*w).runs[page]).unwrap();
        // A classified run covers `units` hint slots, one per page of the span ([arena_test-release-run-clears-every-1]).
        for i in 0..units {
            st.hints.slot(hint_index(page + i) as usize).run = Some(me);
        }
        // A decoy the same run does not own: same table, different slot, different run.
        let decoy = boxed_runs(1);
        let other = NonNull::new(decoy[0]).unwrap();
        st.hints.slot(hint_index(page + units) as usize).run = Some(other);
        // `window` is constant across one sheet ([arena_test-release-run-clears-every-2]), so within a window the map is just `page ^ k`
        // masked: adjacent pages can never share a slot, which is what makes the loop below `units`
        // distinct clears rather than `units` writes to one slot.
        for i in 1..units {
            assert_ne!(
                hint_index(page + i),
                hint_index(page),
                "page {i} of the span has its own slot"
            );
        }

        st.release_run(&mut *w, page, false);

        for i in 0..units {
            assert_eq!(
                st.hints.peek(hint_index(page + i) as usize).run,
                None,
                "slot for page {i} of the span"
            );
        }
        assert_eq!(
            st.hints.peek(hint_index(page + units) as usize).run,
            Some(other),
            "a hint naming a different run must not be cleared by releasing this one"
        );
        assert!(id != 0);
        free_runs(&decoy);
        release_teardown(w);
    }
}

#[test]
fn release_run_of_an_unclassified_run_clears_only_the_first_hint() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window, unshared.
    unsafe {
        let (w, _id, page, units) = release_setup(&mut st, 4, 0, 1, true);
        let me = NonNull::new(&mut (*w).runs[page]).unwrap();
        // `cls == 0` is upstream's falsy unclassified, and [arena_test-release-run-of-an-unclas-1] then scans one page, not the span.
        st.hints.slot(hint_index(page) as usize).run = Some(me);
        st.hints.slot(hint_index(page + 1) as usize).run = Some(me);
        // `vacant[0]` is a real slot, not a discard bucket, so an unclassified release must leave it alone.
        st.vacant[0] = Some(me);

        st.release_run(&mut *w, page, false);

        assert_eq!(
            st.hints.peek(hint_index(page) as usize).run,
            None,
            "the first page is in scope"
        );
        assert_eq!(
            st.hints.peek(hint_index(page + 1) as usize).run,
            Some(me),
            "`[c84]` scans `r.cls ? units : 1`, so the rest of the span is not touched"
        );
        assert_eq!(
            st.vacant[0],
            Some(me),
            "`[c85]` is guarded by `r.cls &&`: index 0 of `vacant` survives an unclassified release"
        );
        assert_eq!(units, 8, "the span was 8 pages and only one hint was cleared");
        release_teardown(w);
    }
}

#[test]
fn release_run_drops_hot_and_vacant_only_when_they_name_this_run() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window; `decoy` outlives the block.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 9, 3, true);
        let decoy = boxed_runs(1);
        let other = NonNull::new(decoy[0]).unwrap();

        // Both slots name a different run first: neither may be disturbed.
        st.hot = HotSlot { run: Some(other), available: true, ptr: core::ptr::null_mut(), slot: 0 };
        st.vacant[9] = Some(other);
        st.release_run(&mut *w, page, false);
        assert_eq!(st.hot.run, Some(other), "hot holds another run: identity, not class, decides");
        assert!(st.hot.available, "and the whole HotSlot is untouched, not just its pointer");
        assert_eq!(st.vacant[9], Some(other), "same for the class's vacant pointer");
        assert_eq!((*w).runs[page].node, 0, "the release itself still happened");

        // Now point both at us and release a second run, so the clearing arms are the ones exercised.
        let (w2, _id2, page2, _u2) = release_setup(&mut st, 4, 9, 3, true);
        let me2 = NonNull::new(&mut (*w2).runs[page2]).unwrap();
        st.hot = HotSlot { run: Some(me2), available: true, ptr: core::ptr::null_mut(), slot: 0 };
        st.vacant[9] = Some(me2);
        st.release_run(&mut *w2, page2, false);
        assert_eq!(st.hot.run, None, "`[c86]`: `hot = {{}}` is a whole-slot reset");
        assert!(!st.hot.available, "including the availability flag, not just the pointer");
        assert_eq!(st.vacant[9], None, "`[c87]`: the class's vacant pointer is dropped");
        release_teardown(w);
        release_teardown(w2);
        free_runs(&decoy);
    }
}

#[test]
fn release_run_unlinks_a_listed_run_and_leaves_an_unlisted_one_alone() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: both windows and their runs stay live to the end of the block.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 11, 2, true);
        // An unlisted run: [arena_test-release-run-unlinks-a-li-1] skips `unlink_run`, so the class anchor must not move.
        st.release_run(&mut *w, page, false);
        assert_eq!(st.active[11], None, "nothing was listed, so nothing was unlinked");

        // A listed run: it must leave the class list.
        let (w2, _id2, page2, _u2) = release_setup(&mut st, 4, 11, 2, true);
        let head = NonNull::new(&mut (*w2).runs[page2]);
        st.list_run(&mut (*w2).runs[page2]);
        assert_eq!(st.active[11], head, "list_run pushes at the head (`[c88]`)");
        assert!((*w2).runs[page2].listed, "and marks it");
        st.release_run(&mut *w2, page2, false);
        assert_eq!(st.active[11], None, "`[c89]` detached it");
        assert!(!(*w2).runs[page2].listed, "and cleared the flag");
        assert_eq!((*w2).runs[page2].next, None, "the link itself is broken by `unlink_run`");
        release_teardown(w);
        release_teardown(w2);
    }
}

#[test]
fn release_run_on_an_untracked_frozen_window_skips_the_sync_and_the_credit() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window, unshared.
    unsafe {
        // Untracked from the start, which is the state a real `freeze` reaches via `untrack_window`
        // ([arena_test-release-run-on-an-untrac-1]) before it sets `frozen` ([arena_test-release-run-on-an-untrac-1]).
        let (w, _id, page, units) = release_setup(&mut st, 4, 7, 2, false);
        (*w).region.frozen.store(true, Ordering::Relaxed);
        // Put rank 4 on the arena's rank list as though this window were tracked, so the skipped
        // `sync_ranks` has something observable to *not* remove.
        st.ranks[4] = NonNull::new(w);
        st.rank_mask |= 1 << 4;
        let free_before = st.free_pages.load(Ordering::Relaxed);

        // No panic: `release(None, ..)` is the argument `check_inv` ([arena_test-release-run-on-an-untrac-2]) demands here.
        st.release_run(&mut *w, page, false);

        assert_eq!((*w).runs[page].node, 0, "the run is still voided");
        assert_eq!(
            (*w).start[page].load(Ordering::Acquire),
            0,
            "the publish array still retracts - that step is not gated on `frozen`"
        );
        assert_eq!(st.free_pages.load(Ordering::Acquire), free_before, "`[c90]` skips the credit");
        assert_eq!(st.ranks[4], NonNull::new(w), "and `[c91]` skips the rank sync");
        assert_ne!(st.rank_mask & (1 << 4), 0, "so the rank bit survives, deliberately");
        assert_eq!((*w).pages_in_use, 0, "`[c92]` is NOT gated upstream, so it still runs");
        assert_eq!(st.tier_bytes[2].load(Ordering::Acquire), 0, "`[c93]` is not gated either");
        let _ = units;
        release_teardown(w);
    }
}

#[test]
fn release_run_sizes_the_span_from_the_topology_node_and_not_from_the_run() {
    let _s = serialise();
    // [arena_test-release-run-sizes-the-sp-1] is `nodes[r.node]` then `__fib_topology.sizes[node.rank]`, so the span comes from the
    // *tree* node's rank. `Run` also carries a `rank` field (`runs.rs`) and `reserve_run` fills it in, which
    // makes `w.runs[page].rank` a plausible-looking but wrong source: the two agree only while the run's
    // cached rank has not drifted from the grant. A test that builds them equal cannot tell them apart, and
    // every other test in this file does exactly that via `release_setup`, so this one breaks the equality
    // deliberately. Mutant `units-from-r.rank` survived until it existed.
    let mut st = ArenaState::new();
    // SAFETY: one live window, unshared, torn down at the end.
    unsafe {
        let (w, id, page, units) = release_setup(&mut st, 4, 0, 2, true);
        let node_rank = usize::from(crate::topology::TOPOLOGY.nodes[usize::from(id)].rank);
        let lie_rank = 2usize;
        let units_true = units;
        let units_lie = usize::from(crate::topology::TOPOLOGY.sizes[lie_rank]);
        // The setup has to be capable of distinguishing the two sources at all, and the lie has to be
        // shorter, or the tail assertions below would pass for the wrong reason.
        assert_eq!(node_rank, 4, "a rank-4 grant is a rank-4 node");
        assert!(units_lie < units_true && units_true > 1, "the two sources must disagree");
        (*w).runs[page].rank = lie_rank as u8;

        let free_before = st.free_pages.load(Ordering::Relaxed);
        st.release_run(&mut *w, page, false);

        // [arena_test-release-run-sizes-the-sp-2] spans the whole grant, not the run's cached rank. The tail past `units_lie` is the part a
        // wrong source leaves published, and a stale entry there is a page that reads as handed back while
        // the tree already owns it.
        for p in page..page + units_true {
            assert_eq!(
                (*w).start[p].load(Ordering::Acquire),
                0,
                "publish entry {p} of the {units_true}-unit span survives a rank-{lie_rank} lie"
            );
        }
        assert_eq!((*w).pages_in_use, 0, "`[c94]` debits the true span");
        assert_eq!(
            st.free_pages.load(Ordering::Acquire),
            free_before + units_true,
            "`[c95]` credits the true span"
        );
        assert_eq!(st.tier_bytes[2].load(Ordering::Acquire), 0, "`[c96]` charges the true span");
        release_teardown(w);
    }
}

#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "has no run (node 0)"))]
fn release_run_refuses_a_page_that_holds_no_run() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window, unshared for the block.
    unsafe {
        let w = Box::into_raw(Box::new(Window::new()));
        (*w).tree.init(None, 3);
        (*w).tree.track(None, Some(&mut st.inventory));
        (*w).pages_in_use = 4;
        (*w).runs_in_use = 1;
        let free_before = st.free_pages.load(Ordering::Relaxed);
        let mask = (*w).tree.mask();

        // `node == 0` is the "no run here" marker ([arena_test-release-run-refuses-a-pa-1]) and every upstream caller filters on it
        // before calling ([arena_test-release-run-refuses-a-pa-2], [arena_test-release-run-refuses-a-pa-2]). Releasing node 0 would hand back the forest root's block, so the
        // debug build names the caller and the release build must change nothing.
        (*w).runs[3].node = 0;
        st.release_run(&mut *w, 3, false);
        // Release profile only: in a debug build the line above has already panicked.
        assert_eq!((*w).pages_in_use, 4, "a refused release moves no accounting");
        assert_eq!((*w).runs_in_use, 1);
        assert_eq!(st.free_pages.load(Ordering::Acquire), free_before, "and credits nothing");
        assert_eq!((*w).tree.mask(), mask, "the tree is untouched");
        release_teardown(w);
    }
}

#[test]
fn release_run_refuses_an_unknown_node_id_without_folding_it_into_range() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window, unshared.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        let free_before = st.free_pages.load(Ordering::Relaxed);
        let mask = (*w).tree.mask();
        let pages = (*w).pages_in_use;
        // An id past the table. Upstream indexes `nodes[]` unconditionally ([arena_test-release-run-refuses-an-u-1]) and reads whatever is
        // beyond it; this port returns. The load-bearing part of the test is *which* wrong behaviour is
        // prevented: a `% nodes.len()` style fold would land on a plausible node and release a span that
        // belongs to somebody else, so state must be bit-for-bit unchanged rather than merely unchanged
        // in aggregate.
        (*w).runs[page].node = crate::topology::TOPOLOGY.nodes.len() as u16 + 5;
        st.release_run(&mut *w, page, false);
        assert_eq!((*w).pages_in_use, pages, "no accounting moved");
        assert_eq!((*w).runs_in_use, 1);
        assert_eq!(st.free_pages.load(Ordering::Acquire), free_before, "nothing was credited");
        assert_eq!((*w).tree.mask(), mask, "the tree was not touched");
        assert_eq!(st.tier_bytes[2].load(Ordering::Acquire), FIB_UNIT * 8, "nor the tier debit");
        assert_ne!((*w).runs[page].node, 0, "and the bogus node survives for the caller to notice");
        release_teardown(w);
    }
}

#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "outside the 511-page window"))]
fn release_run_refuses_a_page_outside_the_window() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window, unshared.
    unsafe {
        let (w, _id, _page, _units) = release_setup(&mut st, 4, 7, 2, true);
        let pages = (*w).pages_in_use;
        // Out of range, not clamped: clamping onto page 510 would release a run that may be live there.
        st.release_run(&mut *w, FIB_UNITS, false);
        assert_eq!((*w).pages_in_use, pages, "release profile: refused, state untouched");
        assert_eq!((*w).runs_in_use, 1);
        release_teardown(w);
    }
}

#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "one of them has moved without the other"))]
fn release_run_keys_the_inventory_argument_on_tracked_not_on_frozen() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window, unshared.
    unsafe {
        // The state production cannot reach: tracked **and** frozen. Deviation 4 proves the two are exact
        // inverses upstream, so the `debug_assert` at [arena_test-release-run-keys-the-inv-1] rejects the pair - that is half of this test.
        // The other half only runs in a release build, where the assert is compiled out: it is the only place
        // the two candidate keys actually diverge, and therefore the only place a `!frozen`-driven
        // implementation can be caught. Keyed on `tracked`, the inventory is still credited and the tree stays
        // internally consistent. Keyed on `!frozen`, `release` would get `None` for a tracked tree and
        // `check_inv` ([arena_test-release-run-keys-the-inv-2]) would be silent in release, so the arena's counts would stop tracking the
        // forest with no observable failure anywhere else in this file.
        let (w, id, page, units) = release_setup(&mut st, 4, 7, 2, true);
        (*w).region.frozen.store(true, Ordering::Relaxed);
        assert!((*w).tree.tracked(), "tracked while frozen: the contradictory pair");
        assert!(units > 0 && units < FIB_UNITS, "a rank-4 grant is a real, partial span");
        st.ranks[4] = NonNull::new(w);
        st.rank_mask |= 1 << 4;
        let free_before = st.free_pages.load(Ordering::Relaxed);
        let inv_before = st.inventory;

        st.release_run(&mut *w, page, false);

        // Debug build: the line above panicked. Everything below is the release profile's behaviour.
        assert!(
            st.inventory != inv_before,
            "a tracked window must still credit the inventory, whatever `frozen` says"
        );
        assert_eq!((*w).tree.state(id), crate::tree::state::AVAILABLE, "the node is free again");
        // `frozen` still governs the accounting, per [arena_test-release-run-keys-the-inv-3] and [arena_test-release-run-keys-the-inv-3].
        assert_eq!(
            st.free_pages.load(Ordering::Acquire),
            free_before,
            "`[c97]` is gated on `frozen`"
        );
        assert_eq!(st.ranks[4], NonNull::new(w), "`[c98]` skipped `sync_ranks`");
        assert_ne!(st.rank_mask & (1 << 4), 0, "so the rank bit survives");
        assert_eq!(
            (*w).pages_in_use,
            0,
            "`[c99]` is not gated upstream - it still debits the {units}-unit span"
        );
        assert_eq!(st.tier_bytes[2].load(Ordering::Acquire), 0, "nor is `[c100]`");
        release_teardown(w);
    }
}

#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "one of them has moved without the other"))]
fn release_run_keeps_an_unfrozen_untracked_window_on_the_untracked_path() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window, unshared.
    unsafe {
        // The mirror image: untracked and *not* frozen, i.e. the transient a window passes through between
        // `init` ([arena_test-release-run-keeps-an-unf-1]) and `track` ([arena_test-release-run-keeps-an-unf-1]). No `release_run` caller can see it - the window is not on
        // `windows` or `ranks` yet - so the assert rejects it, and `prepare_window`'s own rollback path is what
        // creates and destroys it. In a release build the behaviour must still be safe: `release(None)` is the
        // only argument `check_inv` accepts for an untracked tree, so the inventory must not move.
        let (w, id, page, units) = release_setup(&mut st, 4, 7, 2, false);
        assert!(!(*w).tree.tracked(), "untracked while unfrozen");
        let inv_before = st.inventory;
        let free_before = st.free_pages.load(Ordering::Relaxed);

        st.release_run(&mut *w, page, false);

        assert_eq!(st.inventory, inv_before, "an untracked tree must not touch the arena's counts");
        assert_eq!(
            (*w).tree.state(id),
            crate::tree::state::AVAILABLE,
            "the block is back in the tree"
        );
        assert!(
            (*w).tree.free_units() > 0,
            "and it is reachable as free even with no inventory attached"
        );
        // `frozen` is false, so the accounting does run - the two keys are genuinely independent here.
        assert_eq!(st.free_pages.load(Ordering::Acquire), free_before + units);
        release_teardown(w);
    }
}

#[test]
fn release_run_discards_the_window_only_past_a_strict_count_limit() {
    let _s = serialise();
    // [arena_test-release-run-discards-the-1]: `discard_idle && !w.runs_in_use && (w.frozen || window_count > window_limit)`. This needs a
    // real window, because the discard is the whole of `discard_window` - publish, untrack, unlink, unback,
    // debit. `window_count` is arena state rather than window state, so driving it directly tests the
    // comparison; the same approach `prepare_window_sets_trim_only_after_eight_windows_over_the_initial_count`
    // uses for [arena_test-release-run-discards-the-2].
    //
    // Nothing below reads through the window after a release that *can* discard it: `discard_window` unbacks
    // the mapping ([arena_test-release-run-discards-the-3]) and leaves the object on `idle_window`, so a post-discard field read would be a
    // use-after-free the compiler cannot see. Post-discard assertions go through `st` only.
    let mut st = ArenaState::new();
    assert!(st.prepare_window(FIB_UNITS, MAX_RANK), "need a real provisioned window");
    assert_eq!(st.window_count, 1);
    let mut head = st.windows.expect("linked");
    // SAFETY: the window `prepare_window` created and linked; `st` outlives every use here.
    unsafe {
        let w = head.as_mut();
        // Model `reserve_run`, not just `take`: it does `sync_ranks` for the mask bits its `take` cleared
        // along with the `pages_in_use` and `free_pages` updates. Skipping the sync is not a harmless
        // simplification - an earlier draft of this test did exactly that and left `ranks[MAX_RANK]` naming a
        // window whose rank list it had already joined, so the window self-looped on the list and the unlink
        // in `sync_ranks` could not remove it. The bookkeeping being tested here is the coupling between the
        // tree, the rank lists and the window counters, so it has to be set up the way the allocator sets it up.
        let grant = |w: &mut Window, st: &mut ArenaState| {
            let before = u32::from(w.tree.mask());
            let id = w.tree.take(Some(&mut st.inventory), MAX_RANK);
            let after = u32::from(w.tree.mask());
            st.sync_ranks(w, before, after);
            let node = crate::topology::TOPOLOGY.nodes[usize::from(id)];
            let units = usize::from(crate::topology::TOPOLOGY.sizes[usize::from(node.rank)]);
            let page = usize::from(node.start);
            w.runs[page].node = id;
            w.runs[page].cls = 0;
            w.runs[page].rank = MAX_RANK;
            w.runs[page].tier = 4;
            w.pages_in_use += units as u16;
            w.runs_in_use += 1;
            let free = st.free_pages.load(Ordering::Relaxed);
            ArenaState::account(&st.free_pages, free - units);
            st.tier_bytes[4].store(
                st.tier_bytes[4].load(Ordering::Relaxed) + units * FIB_UNIT,
                Ordering::Relaxed,
            );
            (id, page, units)
        };
        let (id, page, units) = grant(w, &mut st);
        assert!(units > 0, "MAX_RANK covers the whole sheet");
        let mapped = st.mapped_bytes.load(Ordering::Acquire);
        assert!(mapped > 0, "a provisioned window has backed something");

        // Exactly at the limit: `>` is false, so the window survives. A `>=` mutation discards here, and every
        // assertion in this block moves. The boundary is load-bearing: discarding early throws away a backing
        // the allocator expected to keep.
        st.window_count = WINDOW_LIMIT;
        st.release_run(w, page, true);
        assert_eq!(w.runs[page].node, 0, "the run went");
        assert_eq!(w.runs_in_use, 0, "and this was the last run on it");
        assert_eq!(st.window_count, WINDOW_LIMIT, "but the window stayed: `>`, not `>=`");
        assert!(st.windows.is_some(), "still linked");
        assert_eq!(st.mapped_bytes.load(Ordering::Acquire), mapped, "nothing was unbacked");
        assert!(st.idle_window.is_none(), "and nothing was queued for reuse");

        // Over the limit but with `discard_idle` clear: must survive. This is the arm `reclaim_for` relies on
        // when it calls `release_run(r, false)` ([arena_test-release-run-discards-the-4], [arena_test-release-run-discards-the-4]) while still walking the sheet.
        let w = st.windows.expect("still linked").as_mut();
        grant(w, &mut st);
        st.window_count = WINDOW_LIMIT + 1;
        st.release_run(w, page, false);
        assert_eq!(st.window_count, WINDOW_LIMIT + 1, "`discard_idle` is honoured");
        assert!(st.windows.is_some(), "and the window is still there");
        assert_eq!(w.runs[page].node, 0, "the run still went");

        // Over the limit with the flag set: the full discard runs.
        let w = st.windows.expect("still linked").as_mut();
        assert_eq!(grant(w, &mut st).0, id, "the same block, re-armed a third time");
        let id_after = id;
        st.release_run(w, page, true);
        assert_eq!(st.window_count, WINDOW_LIMIT, "`[c101]` ran through `discard_window`");
        assert!(st.windows.is_none(), "and the window left the list");
        assert_eq!(st.mapped_bytes.load(Ordering::Acquire), 0, "`[c102]` debited the mapping");
        assert!(st.idle_window.is_some(), "`[c103]` queued the object");
        assert_eq!(st.ranks[usize::from(MAX_RANK)], None, "`untrack_window` cleared the rank head");
        assert_eq!(st.rank_mask & (1 << MAX_RANK), 0, "and the mask bit with it");
        assert_eq!(st.tier_bytes[4].load(Ordering::Acquire), 0, "and the tier debit ran");
        assert!(id_after != 0, "sanity: the grant id was never the void marker");
    }
    unsafe { drain_windows(&mut st) };
    assert_eq!(st.window_count, WINDOW_LIMIT, "the drain must not go negative");
}

// =============================================================================================
// evict ([arena_test-release-run-discards-the-5])
//
// Two facts about this battery, both measured rather than assumed:
//
// * Upstream's predicate is `r->window == &w`, but `Run::window` is never assigned in this port - its
//   only writer is `reserve_run` ([arena_test-release-run-discards-the-6]), which has not landed. The port therefore tests slot
//   containment over `Window::runs`. An `r.window` predicate would silently match nothing, so the
//   inside-the-window tests below are what would fail if someone switched the predicate back early:
//   they assert a *change*, and a vacuous predicate produces no change.
// * `Window::new()` leaves `layout` 0 ([arena_test-release-run-discards-the-7]) and `LAYOUTS[0].pages` is 15, while a rank-4
//   grant from `release_setup` sits at page 500. So a whole-form evict on a hand-built window walks
//   pages `0..15` and touches nothing. Every whole-form test here raises the layout first; without
//   that the whole suite would pass by exercising an empty range.
// =============================================================================================

/// Raise `w`'s layout to the widest one, so `evict`'s whole-form extent ([arena_test-release-run-discards-the-8] reads
/// `__fib_layouts[w.layout].pages`) actually covers the page under test. Returns the extent it produced.
unsafe fn widen_layout(w: *mut Window, need: usize) -> usize {
    // SAFETY: `w` is live. Indexing the static `LAYOUTS` table by its last entry is in range by
    // construction of that table.
    unsafe { (*w).layout = LAYOUTS.len() - 1 };
    let ext = usize::from(LAYOUTS[LAYOUTS.len() - 1].pages);
    assert!(ext > need, "layout {ext} must reach page {need}");
    ext
}

/// A heap-backed stand-in for a mapped sheet, so a temporal memo can name an address inside the
/// window's `region` honestly. `Window::new()` zeroes `region` and `evict`'s temporal pass skips a
/// zero `bytes`, so without this the memo tests could not tell "cleared" from "never eligible".
struct FakeSheet {
    backing: Vec<u8>,
}

impl FakeSheet {
    fn new() -> Self {
        Self { backing: vec![0u8; FIB_UNITS * FIB_UNIT] }
    }
    fn base(&mut self) -> *mut u8 {
        self.backing.as_mut_ptr()
    }
    fn attach(&mut self, w: *mut Window) {
        // SAFETY: `w` is live and exclusively borrowed here; the Vec outlives the window because every
        // caller drops `sheet` after `release_teardown(w)`.
        unsafe {
            (*w).region.base = self.base();
            (*w).region.bytes = self.backing.len();
        }
    }
    /// Clear `region` before the window is freed, so nothing reachable from the shared state can later
    /// read a `base` pointing at reclaimed heap.
    fn detach(&mut self, w: *mut Window) {
        // SAFETY: as above.
        unsafe {
            (*w).region.base = core::ptr::null_mut();
            (*w).region.bytes = 0;
        }
    }
}

#[test]
fn evict_whole_forgets_a_hot_run_inside_the_window() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window, unshared for the block, and `st` outlives it.
    unsafe {
        let (w, id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        widen_layout(w, page);
        let hot_run = NonNull::new(&mut (*w).runs[page]).unwrap();
        (*w).runs[page].used = 3;
        (*w).runs[page].vacant_bits[0] = 0;
        st.hot =
            HotSlot { ptr: core::ptr::null_mut(), run: Some(hot_run), slot: 5, available: true };

        st.evict(&mut *w, true, 0, 0);

        assert!(st.hot.run.is_none(), "`[c104]` resets `hot` wholesale, not merely `available`");
        assert_eq!(
            st.hot.slot, 0,
            "every member goes: `hot = {{}}` is an aggregate assignment (`[c105]`)"
        );
        assert!(!st.hot.available);
        assert_eq!((*w).runs[page].used, 2, "`[c106]` decrements `used` on the hot run");
        assert_eq!(
            (*w).runs[page].vacant_bits[0],
            1u64 << 5,
            "`[c107]` re-marks the checked-out slot vacant, since nothing can now return it: the run is
             no longer reachable as a supplier, so a slot left clear would be handed out a second time"
        );
        assert_eq!(
            (*w).runs[page].node,
            id,
            "evict does not void the run - that is `release_run`'s job"
        );
        release_teardown(w);
    }
}

#[test]
fn evict_whole_leaves_a_hot_run_from_another_window_alone() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: the boxed run stays live for the whole block; `w` is live and unshared.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        widen_layout(w, page);
        let foreign = boxed_runs(1);
        let fr = NonNull::new(foreign[0]).unwrap();
        (*fr.as_ptr()).used = 9;
        (*fr.as_ptr()).vacant_bits[0] = 0;
        st.hot = HotSlot { ptr: core::ptr::null_mut(), run: Some(fr), slot: 1, available: true };
        // The magazines are shared across windows too, so the same predicate has to protect their entries
        // for the same reason. Seeded before the call so one eviction exercises both structures.
        st.recent[0].put(core::ptr::null_mut(), &*fr.as_ptr(), 1);

        st.evict(&mut *w, true, 0, 0);

        // [arena_test-evict-whole-leaves-a-hot-1] guards on membership, and it has to: `discard_window` ([arena_test-evict-whole-leaves-a-hot-1]) and `purge` ([arena_test-evict-whole-leaves-a-hot-1])
        // evict one sheet at a time while the hot slot belongs to whichever window last supplied a slot.
        // A blanket reset would discard a perfectly good hot run on every unrelated teardown.
        assert_eq!(st.hot.run, Some(fr), "the hot slot still names the other window's run");
        assert!(st.hot.available, "and was not reset at all");
        assert_eq!((*fr.as_ptr()).used, 9, "nothing was decremented on it");
        assert_eq!((*fr.as_ptr()).vacant_bits[0], 0, "and no slot was marked vacant");
        assert_eq!(
            st.recent[0].take().run,
            fr,
            "and the magazine kept its entry for the same reason"
        );
        free_runs(&foreign);
        release_teardown(w);
    }
}

#[test]
fn evict_whole_clears_hot_even_with_nothing_checked_out() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window, unshared for the block.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        widen_layout(w, page);
        let me = NonNull::new(&mut (*w).runs[page]).unwrap();
        (*w).runs[page].used = 4;
        (*w).runs[page].vacant_bits[0] = 0b1010;
        // `available` is false. Upstream's guard is on `hot.run`, not on `hot.available` ([arena_test-evict-whole-clears-hot-e-1]);
        // `available` only selects the bookkeeping update ([arena_test-evict-whole-clears-hot-e-2]). A run can be hot with no slot
        // handed out, and it still has to be forgotten when its window goes.
        st.hot = HotSlot { ptr: core::ptr::null_mut(), run: Some(me), slot: 3, available: false };

        st.evict(&mut *w, true, 0, 0);

        assert!(st.hot.run.is_none(), "the reset is not conditioned on `available`");
        assert_eq!(
            (*w).runs[page].used,
            4,
            "but the decrement is (`[c108]`), so no credit was taken"
        );
        assert_eq!((*w).runs[page].vacant_bits[0], 0b1010, "and no bit was set");
        release_teardown(w);
    }
}

#[test]
fn evict_whole_purges_the_entire_hint_table() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: both runs stay live for the block; no hint written here is ever followed.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        widen_layout(w, page);
        let here = NonNull::new(&mut (*w).runs[page]).unwrap();
        let elsewhere = boxed_runs(1);
        let far = NonNull::new(elsewhere[0]).unwrap();
        // A const block, not a runtime assert: `HOT_ENABLED` is a const ([arena_test-evict-whole-purges-the-e-1]) and [arena_test-evict-whole-purges-the-e-1]
        // already refuses to build with it off, so the same reasoning as [arena_test-evict-whole-purges-the-e-2] applies - a
        // runtime test on a constant can only ever be dead code, whereas this makes the dependency explicit
        // at the site that needs it (with the hint table compiled out the purge is unreachable and the test
        // below would prove nothing).
        const { assert!(HOT_ENABLED, "the hint purge at `[c109]` needs the hot arena path") };
        st.hints.slot(0).run = Some(here);
        st.hints.slot(1).run = Some(far);

        st.evict(&mut *w, true, 0, 0);

        // Whole-table on purpose. [arena_test-evict-whole-purges-the-e-3] writes `for ( auto & hint : hints ) hint = {}`, not a scan for
        // hints naming `w`. A `RunHint` holds a page tag and a run pointer and nothing that identifies a
        // sheet, so the code cannot tell which entries went stale; a stale hint that is later followed is
        // a pointer into possibly unmapped memory, while a lost hint only costs a re-lookup.
        assert_eq!(st.hints.peek(0).run, None, "the hint naming a run of this window is gone");
        assert_eq!(st.hints.peek(1).run, None, "and so is one naming a run in a different window");
        free_runs(&elsewhere);
        release_teardown(w);
    }
}

#[test]
fn evict_partial_leaves_the_hint_table_alone() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window; the run is a member of its inline array.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        let me = NonNull::new(&mut (*w).runs[page]).unwrap();
        st.hints.slot(0).run = Some(me);

        st.evict(&mut *w, false, page, page + 1);

        // [arena_test-evict-partial-leaves-the-1] is `if constexpr ( hot_enabled && Whole )`, so the partial form never reaches the
        // purge. That is sound rather than an oversight: `reclaim_subtree` ([arena_test-evict-partial-leaves-the-2]) frees runs inside a
        // window that stays mapped, so a hint naming that sheet still points at readable memory.
        assert_eq!(st.hints.peek(0).run, Some(me), "the partial form does not touch hints at all");
        release_teardown(w);
    }
}

#[test]
fn evict_whole_evicts_only_this_window_from_the_magazines() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: both runs stay live for the block; `mine` addresses an element of the window's array.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        widen_layout(w, page);
        let mine = NonNull::new(&mut (*w).runs[page]).unwrap();
        (*mine.as_ptr()).used = 6;
        (*mine.as_ptr()).vacant_bits[0] = 0;
        let foreign = boxed_runs(1);
        let theirs = NonNull::new(foreign[0]).unwrap();
        (*theirs.as_ptr()).used = 6;
        (*theirs.as_ptr()).vacant_bits[0] = 0;
        // Seeded this way because `recent` is `[Magazine; CLASS_MAGAZINES]` and `Magazine` resolves to
        // either `StackMagazine` or `BatchMagazine` depending on the `run-batch` cargo feature, so both
        // spellings are exercised (default and `--features run-batch`, each green). An earlier version of this test put *two different runs*
        // in magazine 0 and expected two decrements, which is only true for the stack: `BatchMagazine::put`
        // refuses a second run ([arena_test-evict-whole-evicts-only-1]) rather than adopting it, so the foreign entry was silently [arena_test-evict-whole-evicts-only--1]
        // dropped and `mine` was visited once (5, not 4). Asserting every `put` is what turns that class of
        // mismatch into a failure instead of a wrong count.
        //
        // The shape both types agree on is one run occupying two magazines: the stack holds two entries and
        // decrements twice ([arena_test-evict-whole-evicts-only-2]), the batch accumulates two bits in one magazine [arena_test-evict-whole-evicts-only--2]
        // decrements `popcount(bits)` once ([arena_test-evict-whole-evicts-only-3], ported at [arena_test-evict-whole-evicts-only-3]). Either way [arena_test-evict-whole-evicts-only--3]
        // three slots leave three decrements, which is the point - the count is the same under both profiles.
        //
        // Three magazine positions, not two, because the two slots carry different burdens and putting them
        // in the same place loses one. `mine` has to appear at the *tail* as well as the head, or a sweep
        // that broke out early would leave that entry untouched and nothing would notice: an unvisited
        // magazine "survives" just as a correctly-skipped one does, so a survivor check alone cannot prove
        // coverage. The foreign run goes in the middle so a blanket clear instead of a filtered one is
        // caught too - `recent` is shared across every window, so wiping it on a single eviction discards
        // slots that are still servable.
        let last = st.recent.len() - 1;
        let mid = last / 2;
        assert!(mid > 0, "need three distinct positions 0/{mid}/{last}");
        assert!(st.recent[0].put(core::ptr::null_mut(), &*mine.as_ptr(), 2), "first slot accepted");
        assert!(
            st.recent[0].put(core::ptr::null_mut(), &*mine.as_ptr(), 3),
            "second slot accepted"
        );
        assert!(
            st.recent[mid].put(core::ptr::null_mut(), &*theirs.as_ptr(), 1),
            "foreign run accepted"
        );
        assert!(
            st.recent[last].put(core::ptr::null_mut(), &*mine.as_ptr(), 5),
            "tail entry accepted"
        );

        st.evict(&mut *w, true, 0, 0);

        // [arena_test-evict-whole-evicts-only-4] hands one predicate to every `recent[]` magazine. Three of `mine`'s slots go, across two [arena_test-evict-whole-evicts-only--4]
        // magazines, so `used` counting the removals is the cheapest way to show no slot was visited twice
        // and none skipped - and that the tail magazine was reached at all.
        assert_eq!(
            (*mine.as_ptr()).used,
            3,
            "one decrement per evicted slot, whatever the magazine shape"
        );
        assert_eq!(
            (*mine.as_ptr()).vacant_bits[0],
            (1u64 << 2) | (1u64 << 3) | (1u64 << 5),
            "and all three slots went back to the pile (`[c110]`, batch form `[c111]`)"
        );
        assert!(st.recent[0].empty(), "magazine 0 was emptied of this window's run");
        assert!(
            st.recent[last].empty(),
            "so was the tail, which is what proves the sweep reached it"
        );
        assert_eq!(
            st.recent[mid].take().run,
            theirs,
            "and the middle magazine kept the foreign run"
        );
        assert_eq!((*theirs.as_ptr()).used, 6, "the surviving run took no decrement");
        assert_eq!((*theirs.as_ptr()).vacant_bits[0], 0, "and no slot bit");
        free_runs(&foreign);
        release_teardown(w);
    }
}

#[test]
fn evict_rejects_an_unaligned_address_inside_the_run_array() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window. `off_slot` addresses a byte *inside* the array's allocation, so it is a
    // derived pointer to live memory, not a wild one. The test is sound for a correct `classify` because
    // the alignment term rejects it and nothing is ever dereferenced through it. Were that term dropped,
    // `evict` would write through a misaligned pointer: the failure mode is a crash or corruption, which
    // is the intended signal. That asymmetry is why the term exists.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        let ext = widen_layout(w, page);
        assert!(ext > page, "the walk must reach the slot the array pointer is derived from");
        let base = (*w).runs.as_mut_ptr();
        let stride = size_of::<Run>();
        assert_eq!(
            align_of::<Run>() % 2,
            0,
            "Run is at least 2-aligned, so base+1 genuinely breaks alignment"
        );
        assert_ne!(
            (stride + 1) % stride,
            0,
            "and one byte in is not a slot boundary: stride is {stride}"
        );
        let off_slot = NonNull::new_unchecked((base as *mut u8).add(1).cast::<Run>());
        st.hot =
            HotSlot { ptr: core::ptr::null_mut(), run: Some(off_slot), slot: 0, available: false };

        st.evict(&mut *w, true, 0, 0);

        // Byte containment alone would accept this: offset 1 is well under `stride * FIB_UNITS`. The
        // divisibility term is what makes a shifted pointer read as "not one of mine".
        assert_eq!(
            st.hot.run,
            Some(off_slot),
            "an address between slots is not a slot of this window"
        );
        release_teardown(w);
    }
}

#[test]
fn evict_unlinks_a_listed_run_and_clears_the_class_slot_by_identity() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window; the decoy boxed run stays live for the block.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        widen_layout(w, page);
        let me = NonNull::new(&mut (*w).runs[page]).unwrap();
        // `list_run` is the honest way to reach the listed state: it writes `active[cls]`, the back link
        // and the flag together. Setting `listed` by hand would leave the list inconsistent and then the
        // test would be asserting against a state `evict` never sees in production.
        (*me.as_ptr()).cls = 7;
        st.list_run(&mut *me.as_ptr());
        assert!((*me.as_ptr()).listed, "and the push did mark it");
        st.vacant[7] = Some(me);
        let decoy = boxed_runs(1);
        let other = NonNull::new(decoy[0]).unwrap();
        st.vacant[6] = Some(other);
        // `quarantined` is per *rank*, so the bucket under the node's rank 4 is the one that must clear.
        st.quarantined[4] = Some(me);
        st.quarantined[3] = Some(other);

        st.evict(&mut *w, true, 0, 0);

        assert!(!(*me.as_ptr()).listed, "`[c112]` unlinks the run");
        assert_eq!(st.active[7], None, "and the class head no longer names it");
        assert_eq!(
            st.vacant[7], None,
            "`[c113]` clears the class entry, because it named exactly this run"
        );
        assert_eq!(
            st.quarantined[4], None,
            "`[c114]` clears the rank bucket on the same identity test"
        );
        // Both decoys sit in a *different* bucket holding a *different* pointer, so neither the index
        // change nor the identity compare should reach them. `release_run` has the same requirement at
        // [arena_test-evict-unlinks-a-listed-r-1] (`vacant[r.cls] == &r`), which is why these are identity tests and not value tests.
        assert_eq!(st.vacant[6], Some(other), "a different class's entry is untouched");
        assert_eq!(st.quarantined[3], Some(other), "and a different rank's");
        free_runs(&decoy);
        release_teardown(w);
    }
}

#[test]
fn evict_splices_a_parked_run_out_of_its_rank_chain() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: both runs are elements of the live window's inline array, so the chain stays addressable
    // for the whole block and neither address can be reallocated out from under the links.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        widen_layout(w, page + 1);
        let head = NonNull::new(&mut (*w).runs[page]).unwrap();
        let tail = NonNull::new(&mut (*w).runs[page + 1]).unwrap();
        // `park` pushes at the head, so park tail first to get head -> tail. Both use `r.rank`, which
        // `release_setup` set to 4 for the first run; the tail needs it set explicitly because
        // `park` reads the run's own rank while `evict` reads the *node's*.
        (*tail.as_ptr()).rank = 4;
        assert!(st.park(&mut *tail.as_ptr()), "tail parked");
        assert!(st.park(&mut *head.as_ptr()), "head parked");
        assert_eq!(st.parked[4], Some(head), "head is the chain head");
        assert_eq!((*head.as_ptr()).next, Some(tail), "and it links to the tail");
        assert_eq!(st.parked_count[4], 2, "both counted");

        st.evict(&mut *w, true, 0, 0);

        // Only `page` holds a published run: the tail still has `node == 0`, so [arena_test-evict-splices-a-parked-r-1] skips it and the
        // splice must leave it as the new head rather than draining the chain.
        assert!(!(*head.as_ptr()).parked, "`[c115]` clears the flag");
        assert_eq!(st.parked[4], Some(tail), "`[c116]` re-points the head at the run it removed");
        assert_eq!((*head.as_ptr()).next, None, "`[c117]` clears the outgoing link");
        assert_eq!(st.parked_count[4], 1, "`[c118]` credits exactly one removal");
        assert!(
            (*tail.as_ptr()).parked,
            "the skipped neighbour keeps its flag: it is still parked"
        );
        release_teardown(w);
    }
}

#[test]
fn evict_clears_a_stale_parked_flag_without_touching_the_count() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window; every run pointer addresses an element of its inline array, and the chain
    // built by `park` stays addressable for the whole block.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        widen_layout(w, page);
        // A *non-empty* bucket holding a different run. This is the part that carries the weight: with an
        // empty bucket, `saturating_sub` on zero and a null head write are both invisible, so the test
        // would pass against a port that spliced anyway. A real head means a wrong splice is observable as
        // either a lost run or a decremented count.
        let decoy = NonNull::new(&mut (*w).runs[page + 2]).unwrap();
        (*decoy.as_ptr()).rank = 4;
        assert!(st.park(&mut *decoy.as_ptr()), "the bucket has a genuine occupant");
        assert_eq!(st.parked_count[4], 1, "seeded");
        let me = NonNull::new(&mut (*w).runs[page]).unwrap();
        (*me.as_ptr()).parked = true;
        (*me.as_ptr()).rank = 4;
        // A *live* neighbour rather than null. The original version of this test seeded `next = None`,
        // which made the "no splice happened" assertion vacuous: clearing an already-null link is
        // indistinguishable from not clearing it, so the mutant that nulls `next` unconditionally survived.
        // Pointing at the real chain occupant is the state upstream's unconditional `r.next = nullptr`
        // ([arena_test-evict-clears-a-stale-par-1]) actually corrupts - a live list link thrown away by a function that never walked it.
        (*me.as_ptr()).next = Some(decoy);
        assert_ne!(st.parked[4], Some(me), "and the run under test is genuinely not on that chain");

        st.evict(&mut *w, true, 0, 0);

        // Upstream's `while ( *link != &r ) link = &(*link)->next;` ([arena_test-evict-clears-a-stale-par-2]) walks straight off the end of
        // this chain and then writes through the last link it read. The port stops at null and treats "not
        // found" as "do not splice": the flag still clears, because `__is_cached` ([arena_test-evict-clears-a-stale-par-3]) reads it and the
        // run is gone either way, but a removal that did not happen is not credited and the real occupant is
        // not silently dropped from the list.
        assert!(!(*me.as_ptr()).parked, "the flag clears regardless of list membership");
        assert_eq!(
            st.parked[4],
            Some(decoy),
            "the real occupant is still the head - no splice happened"
        );
        assert_eq!(
            st.parked_count[4], 1,
            "and the count is unchanged, not decremented for a removal that did not"
        );
        assert!((*decoy.as_ptr()).parked, "the occupant keeps its own flag: it was never evicted");
        assert_eq!(
            (*me.as_ptr()).next,
            Some(decoy),
            "and its link is kept: `[c119]` nulls `next` only on the found path, because for an unfound \
             run that link may belong to a list this function has no claim on"
        );
        release_teardown(w);
    }
}

#[test]
fn evict_whole_clears_temporal_memos_inside_the_mapping_only() {
    let _s = serialise();
    let mut st = ArenaState::new();
    let mut sheet = FakeSheet::new();
    // SAFETY: one live window; `sheet` is dropped after `release_teardown(w)`, so every address stored
    // into a memo outlives every read of it.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        widen_layout(w, page);
        sheet.attach(w);
        let outside = boxed_runs(1);
        let outside_p = NonNull::new(outside[0]).unwrap();
        for c in st.last_temporal.iter_mut() {
            *c = Chunk::EMPTY;
        }
        // Four cases that the half-open test has to separate: strictly inside, the first byte (closed
        // lower bound), one byte past the end (open upper bound), and an address in another object.
        let inside = sheet.base().wrapping_add(FIB_UNIT);
        let past = sheet.base().wrapping_add(FIB_UNITS * FIB_UNIT);
        st.last_temporal[0] = Chunk { ptr: inside, len: 8 };
        st.last_temporal[1] = Chunk { ptr: sheet.base(), len: 1 };
        st.last_temporal[2] = Chunk { ptr: outside_p.as_ptr().cast(), len: 8 };
        st.last_temporal[3] = Chunk { ptr: past, len: 8 };
        let spare = LAST_TEMPORAL_LEN - 1;
        st.last_temporal[spare] = Chunk { ptr: inside, len: 3 };

        st.evict(&mut *w, true, 0, 0);

        assert_eq!(
            st.last_temporal[0].ptr,
            core::ptr::null_mut(),
            "`[c120]` clears a memo naming the sheet"
        );
        assert_eq!(st.last_temporal[0].len, 0, "and the whole entry, not just the pointer");
        assert_eq!(
            st.last_temporal[1].ptr,
            core::ptr::null_mut(),
            "the first byte is inside: lower bound closed"
        );
        assert_eq!(
            st.last_temporal[2].ptr,
            outside_p.as_ptr().cast(),
            "a run of another window survives"
        );
        assert_eq!(st.last_temporal[2].len, 8, "untouched entry keeps its length");
        assert_eq!(st.last_temporal[3].ptr, past, "one byte past is outside: upper bound open");
        // Not a loop-bound check for its own sake: `LAST_TEMPORAL_LEN` is classes + ranks + 1, so the
        // trailing slot is the one a hand-written `..classes+ranks` would silently leave stale.
        assert_eq!(
            st.last_temporal[spare].ptr,
            core::ptr::null_mut(),
            "the pass covers the last entry too"
        );
        free_runs(&outside);
        sheet.detach(w);
        release_teardown(w);
    }
}

#[test]
fn evict_partial_leaves_temporal_memos_pointing_into_the_window() {
    let _s = serialise();
    let mut st = ArenaState::new();
    let mut sheet = FakeSheet::new();
    // SAFETY: one live window; `sheet` outlives it.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        sheet.attach(w);
        for c in st.last_temporal.iter_mut() {
            *c = Chunk::EMPTY;
        }
        st.last_temporal[0] = Chunk { ptr: sheet.base(), len: 8 };

        st.evict(&mut *w, false, page, page + 1);

        // [arena_test-evict-partial-leaves-tem-1] sit past the `Whole` gate. A partial eviction unmaps nothing, so a memo naming
        // an address in the sheet is still a valid address and still a valid shortcut.
        assert_eq!(st.last_temporal[0].ptr, sheet.base(), "the temporal pass is whole-form only");
        assert_eq!(st.last_temporal[0].len, 8);
        sheet.detach(w);
        release_teardown(w);
    }
}

#[test]
fn evict_skips_pages_holding_no_run() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window; every run pointer addresses an element of its inline array.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        widen_layout(w, page + 1);
        let real = NonNull::new(&mut (*w).runs[page]).unwrap();
        // A published run that is flagged into everything the walk touches, so each effect is observable.
        (*real.as_ptr()).cls = 7;
        st.vacant[7] = Some(real);
        st.quarantined[4] = Some(real);
        let ghost = NonNull::new(&mut (*w).runs[page + 1]).unwrap();
        // The empty slot: `node == 0` is the "nothing here" marker ([arena_test-evict-skips-pages-holdin-1], `FIB_NIL == 0`), so the
        // walk has to skip it. It is planted in the same structures to make the skip observable, and in a
        // *different* class and rank bucket so it cannot be confused with the real run's own entries.
        (*ghost.as_ptr()).node = 0;
        (*ghost.as_ptr()).cls = 6;
        (*ghost.as_ptr()).parked = true;
        (*ghost.as_ptr()).rank = 4;
        st.vacant[6] = Some(ghost);
        st.parked[4] = Some(ghost);
        st.parked_count[4] = 1;

        st.evict(&mut *w, true, 0, 0);

        assert_eq!(st.vacant[7], None, "the published run's class entry was cleared");
        assert_eq!(st.quarantined[4], None, "and its rank bucket");
        assert_eq!(
            st.vacant[6],
            Some(ghost),
            "the empty slot's entry was never reached (`[c121]`)"
        );
        assert!((*ghost.as_ptr()).parked, "nor was its parked flag touched");
        assert_eq!(st.parked_count[4], 1, "nor was a removal credited for it");
        release_teardown(w);
    }
}

#[test]
fn evict_partial_bounds_the_walk_and_leaves_pages_outside_the_range() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window; both runs are elements of its inline array.
    unsafe {
        let (w, id_a, page_a, _units) = release_setup(&mut st, 4, 7, 2, true);
        // A second published run one page along, deliberately outside the eviction range. It borrows the
        // same node id, which is the state a partial reclaim reaches: `reclaim_subtree` ([arena_test-evict-partial-bounds-the-1]) evicts
        // `node.start..end` for one subtree while siblings in the same window stay live.
        let page_b = page_a + 1;
        (*w).runs[page_b].node = id_a;
        (*w).runs[page_b].cls = 9;
        let pb = NonNull::new(&mut (*w).runs[page_b]).unwrap();
        st.vacant[9] = Some(pb);
        let pa = NonNull::new(&mut (*w).runs[page_a]).unwrap();
        st.vacant[7] = Some(pa);

        st.evict(&mut *w, false, page_a, page_a + 1);

        assert_eq!(st.vacant[7], None, "the named page's entry cleared");
        assert_eq!(
            st.vacant[9],
            Some(pb),
            "and the next page's did not - `first..end` bounds the walk"
        );
        release_teardown(w);
    }
}

#[test]
fn evict_clears_the_class_and_rank_slots_by_identity_not_by_index() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window; the decoy boxed run stays live for the block.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        widen_layout(w, page);
        let me = NonNull::new(&mut (*w).runs[page]).unwrap();
        // Same class index and same rank index as the evicted run, but a *different* pointer. An
        // index-only clear would drop both of these; upstream's `vacant[r.cls] == &r` ([arena_test-evict-clears-the-class-a-1]) and its
        // quarantine twin ([arena_test-evict-clears-the-class-a-2]) are identity tests precisely because a list head can legitimately
        // name some other run while this one is being evicted.
        let decoy = boxed_runs(1);
        let other = NonNull::new(decoy[0]).unwrap();
        (*me.as_ptr()).cls = 7;
        st.vacant[7] = Some(other);
        st.quarantined[4] = Some(other);

        st.evict(&mut *w, true, 0, 0);

        assert_eq!(
            st.vacant[7],
            Some(other),
            "class 7 is the evicted run's own index, but the entry is not this run"
        );
        assert_eq!(
            st.quarantined[4],
            Some(other),
            "rank 4 is the evicted run's own index, same reason"
        );
        free_runs(&decoy);
        release_teardown(w);
    }
}

#[test]
fn evict_whole_stops_at_the_layout_extent_and_not_the_array_bound() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window; both runs are elements of its inline array.
    unsafe {
        let (w, id_a, page_a, _units) = release_setup(&mut st, 4, 7, 2, true);
        assert_eq!(
            (*w).layout,
            0,
            "a hand-built window keeps the zero layout `Window::new()` gives it"
        );
        let narrow = usize::from(LAYOUTS[0].pages);
        assert!(
            page_a >= narrow,
            "the rank-4 grant at {page_a} must already sit past layout 0's {narrow} pages"
        );
        // A run deliberately planted *inside* the narrow extent, so the pass has something to do and the
        // test is not simply observing an empty range.
        let in_ext = NonNull::new(&mut (*w).runs[1]).unwrap();
        (*in_ext.as_ptr()).node = id_a;
        (*in_ext.as_ptr()).cls = 7;
        st.vacant[7] = Some(in_ext);
        // And one past it, in a class bucket nothing else would clear.
        let beyond = NonNull::new(&mut (*w).runs[narrow + 1]).unwrap();
        (*beyond.as_ptr()).node = id_a;
        (*beyond.as_ptr()).cls = 8;
        st.vacant[8] = Some(beyond);

        st.evict(&mut *w, true, 0, 0);

        assert_eq!(st.vacant[7], None, "the run inside the layout extent was reached");
        assert_eq!(
            st.vacant[8],
            Some(beyond),
            "and the one past it was not. `[c122]` sets `end = __fib_layouts[w.layout].pages`, not the array
             bound: a window has only committed that many pages, so walking to `FIB_UNITS` would read run
             slots that were never initialised for this layout"
        );
        release_teardown(w);
    }
}

#[test]
fn evict_whole_resets_hot_after_updating_the_run() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window, unshared for the block.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        widen_layout(w, page);
        let me = NonNull::new(&mut (*w).runs[page]).unwrap();
        (*w).runs[page].used = 2;
        (*w).runs[page].vacant_bits[0] = 0;
        // A non-default `ptr` as well as `run`, so the reset has four members to clear rather than the two
        // the other hot tests would already notice. [arena_test-evict-whole-resets-hot-a-1] is `hot = {}`, an aggregate assignment. The
        // address points at live memory - the array's own first slot - because `ptr` nominally names a
        // granted address inside the run, and a fabricated value would be a lie the test does not need.
        let live = (&raw mut (*w).runs[0]).cast::<u8>();
        st.hot = HotSlot { ptr: live, run: Some(me), slot: 9, available: true };
        assert!(!st.hot.ptr.is_null(), "the slot starts non-default in every member");

        st.evict(&mut *w, true, 0, 0);

        assert!(st.hot.run.is_none(), "`[c123]`");
        assert_eq!(
            st.hot.ptr,
            core::ptr::null_mut(),
            "including `ptr`, which only a whole-slot reset clears"
        );
        assert_eq!(st.hot.slot, 0, "and `slot`");
        assert!(!st.hot.available, "and `available`");
        assert_eq!(
            (*w).runs[page].used,
            1,
            "the decrement ran before the reset, on the run it named"
        );
        assert_eq!(
            (*w).runs[page].vacant_bits[0],
            1u64 << 9,
            "and the slot bit is the one the slot named"
        );
        release_teardown(w);
    }
}

// --- mutation-driven additions -------------------------------------------------------------
//
// The scoped sweep (`scripts/mutate-evict-sam.py`) found four live-code mutants the first
// fifteen tests let survive. Three are genuine semantic gaps closed below; the fourth
// (`self.recent` -> empty iterator) failed to compile and so proved nothing.

#[test]
fn evict_partial_leaves_a_hot_run_outside_the_range_alone() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // Upstream's inside ([arena_test-evict-partial-leaves-a-h-1]) is r->window == &w && (Whole || node.start - first < end
    // first), and evict applies that whole predicate to hot.run at [arena_test-evict-partial-leaves-a-h-2]. So for the partial form the
    // *range* narrows the hot reset too: a hot run inside the window but outside `first..end` must survive.
    // This is the state `reclaim_subtree` ([arena_test-evict-partial-leaves-a-h-3]) produces - it evicts one subtree while the window's other
    // runs, and possibly the hot one, stay live.
    // SAFETY: one live window; both hot pointers address elements of its inline array.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        // The hot run sits at `page`; the eviction names only the *next* page, so `page` is in the array
        // but out of range. That combination is what the range term exists to separate.
        let hot = NonNull::new(&mut (*w).runs[page]).unwrap();
        (*w).runs[page].used = 4;
        (*w).runs[page].vacant_bits[0] = 0;
        st.hot = HotSlot { ptr: core::ptr::null_mut(), run: Some(hot), slot: 3, available: true };
        // The magazines go through the same predicate, so the same run seeded there must survive as well.
        st.recent[0].put(core::ptr::null_mut(), &*hot.as_ptr(), 3);
        // A live run inside the range, to prove the walk itself did run.
        let inner = page + 1;
        (*w).runs[inner].node = _id;
        (*w).runs[inner].cls = 7;
        let ip = NonNull::new(&mut (*w).runs[inner]).unwrap();
        st.vacant[7] = Some(ip);

        st.evict(&mut *w, false, inner, inner + 1);

        assert_eq!(st.hot.run, Some(hot), "a hot run outside `first..end` is not forgotten");
        assert!(st.hot.available, "and its slot is untouched: the reset is gated on the range too");
        assert_eq!((*w).runs[page].used, 4, "no decrement on an out-of-range hot run");
        assert_eq!((*w).runs[page].vacant_bits[0], 0, "and no slot re-marked");
        assert_eq!(st.recent[0].take().run, hot, "the magazine kept it for the same reason");
        assert_eq!(st.vacant[7], None, "while the in-range run was still cleared, so the walk ran");
        // Control: naming the hot run's own page does reset it, so the assertions above are about the
        // range and not about the hot pass being broken.
        st.evict(&mut *w, false, page, page + 1);
        assert_eq!(st.hot.run, None, "the same call one page over does reset it");
        assert_eq!((*w).runs[page].used, 3, "and the decrement lands there");
        release_teardown(w);
    }
}

#[test]
fn evict_rejects_a_slot_aligned_address_beyond_the_run_array() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // The bounds half of `classify` is what stops a one-past-the-array address from reading as "mine". Note
    // this term has no counterpart in upstream's text: `inside` ([arena_test-evict-rejects-a-slot-ali-1]) tests `r->window == &w`
    // a pointer identity that is trivially false for an address the window never held. Byte containment plus
    // slot alignment is this port's *encoding* of that identity, since `Run::window` is unwritten (see the
    // deviation note on `evict`). The unaligned-address test above exercises only the alignment half; a
    // slot-aligned address past the end passes divisibility and is rejected purely by size, so without this
    // case the bounds half of the encoding is untested.
    // SAFETY: `runs` is an array field, so one-past-its-end is a legal pointer (an array's own one-past-end
    // address), and it stays inside the enclosing `Box<Window>` allocation. `classify` only compares the
    // derived offset; nothing is ever read or written through it, because the bounds term rejects it.
    unsafe {
        let (w, _id, page, _units) = release_setup(&mut st, 4, 7, 2, true);
        widen_layout(w, page);
        let stride = size_of::<Run>();
        let past = NonNull::new_unchecked((*w).runs.as_mut_ptr().add(FIB_UNITS));
        let offset = (past.as_ptr() as usize).wrapping_sub((*w).runs.as_ptr() as usize);
        assert_eq!(offset, stride * FIB_UNITS, "and the address is exactly one array-length out");
        assert_eq!(offset % stride, 0, "so it *is* slot-aligned: only the bounds term rejects it");

        st.hot = HotSlot { ptr: core::ptr::null_mut(), run: Some(past), slot: 0, available: false };
        st.evict(&mut *w, true, 0, 0);
        assert_eq!(
            st.hot.run,
            Some(past),
            "an aligned address past the array is not a slot of this window"
        );
        release_teardown(w);
    }
}

#[test]
fn evict_takes_the_rank_from_the_node_and_not_the_run() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // [arena_test-evict-takes-the-rank-fro-1] is `auto rank = __fib_topology.nodes[r.node].rank;`, and this port follows it at [arena_test-evict-takes-the-rank-fro-1], even
    // though `Run::rank` carries the same value for any run `reserve_run` built ([arena_test-evict-takes-the-rank-fro-2]). The two tests
    // below are what makes that a real choice rather than a comment: a run whose `rank` field disagrees
    // with its node is handled under the *node's* rank. `park` reads `r.rank` ([arena_test-evict-takes-the-rank-fro-3]), so the
    // disagreement is reachable through the public API and is not a hand-fabricated state.
    // SAFETY: one live window; every pointer addresses an element of its inline array.
    unsafe {
        let (w, id, page, _units) = release_setup(&mut st, 4, 0, 2, true);
        widen_layout(w, page);
        let node_rank = usize::from(crate::topology::TOPOLOGY.nodes[usize::from(id)].rank);
        let me = NonNull::new(&mut (*w).runs[page]).unwrap();
        assert_eq!(node_rank, 4, "the grant is a rank-4 node");
        // Deliberately stale field: the run claims a different rank than its node.
        let bogus = node_rank + 2;
        (*me.as_ptr()).rank = bogus as u8;
        assert!(st.park(&mut *me.as_ptr()), "`park` files it under the run's own rank");
        assert_eq!(st.parked[bogus], Some(me), "so it really is in the {bogus} bucket");
        assert_eq!(st.parked_count[bogus], 1, "and counted there");
        st.quarantined[bogus] = Some(me);
        st.quarantined[node_rank] = Some(me);

        st.evict(&mut *w, true, 0, 0);

        // The splice walks the *node's* bucket, which does not contain the run, so the chain the run is
        // actually on is left exactly as `park` built it.
        assert_eq!(
            st.parked[bogus],
            Some(me),
            "the bucket it was parked in is not the one evict splices"
        );
        assert_eq!(
            st.parked_count[bogus], 1,
            "and no count is decremented for a removal that did not happen"
        );
        assert!(
            !(*me.as_ptr()).parked,
            "the flag still clears, so the run is not seen as cached twice"
        );
        // The quarantine clear follows the same rank, so the node's slot is the one emptied.
        assert_eq!(st.quarantined[node_rank], None, "cleared under the node's rank");
        assert_eq!(st.quarantined[bogus], Some(me), "not under the run's stale one");
        release_teardown(w);
    }
}

// =============================================================================================
// reclaim_for ([arena_test-evict-takes-the-rank-fro-4])
//
// This is `evict` and `release_run`'s first production caller, so the shape under test is a real
// window list reached through `ArenaState::windows`, which the two callees' own batteries never
// build (they pass a single `&mut Window` directly). Three facts the battery is built around, all
// measured against this profile rather than assumed:
//
// * Geometry: `FIB_UNITS` = 511, `LAYOUTS` = [(15,5),(63,8),(255,11),(511,12)] as (pages, max_rank).
//   A `release_setup` window keeps `layout` 0, so its reclaim extent is 15 pages - a rank-4 grant
//   sitting at page ~487 is outside it. Tests set `layout` explicitly to choose the extent.
// * Grant placement on a fresh depth-3 tree: rank 10 lands at page 0 (144 units), rank 11 at page 0
//   (233 units), rank 4 at page ~487-500 (8 units). The two-run extent test uses the page-0 grant
//   because it is the only large block that fits inside a narrow layout.
// * `reclaim_subtree` ([arena_test-evict-takes-the-rank-fro-5]) is not ported (`SUBTREE_RECLAIM` false, [arena_test-evict-takes-the-rank-fro-5]), so
//   the `can_reclaim`-false arm always continues; there is no partial reclaim to reach.
//
// Teardown discipline: windows come from `release_setup` (a `Box<Window>`) and are linked into
// `st.windows` by [`reclaim_link`], which sets only `.next` - `reclaim_for` reads `.next` and never
// `.prev`. `reclaim_for` calls `release_run(r, false)`, so it never runs `discard_window`, so the
// list links survive the call and each window is unlinked and dropped by [`reclaim_unlink`] /
// [`release_teardown`]. A successfully reclaimed window leaves its `NonNull` in `st.ranks` via
// `sync_ranks`; that is the same tolerated hand-built-window state the `release_run` battery already
// produces (no `Drop` scans it, and `serialise()` keeps the tests sequential).
// =============================================================================================

/// Link `w` at the head of `st.windows`, keeping `head` as the tail of the built list.
///
/// `reclaim_for` walks the list through `.next` only ([arena_test-evict-takes-the-rank-fro-6]), so this deliberately touches nothing
/// else: no `.prev`, no `window_count`, no rank lists. Those belong to `prepare_window`, and hand-
/// built windows never ran it.
unsafe fn reclaim_link(st: &mut ArenaState, w: *mut Window) {
    // SAFETY: `w` is a live `Box` window owned by the caller, which drops it via [`release_teardown`]
    // after [`reclaim_unlink`] takes it back out of the list.
    unsafe {
        (*w).next = st.windows;
        st.windows = NonNull::new(w);
    }
}

/// Take every window back out of `st.windows` so each can be dropped independently.
unsafe fn reclaim_unlink(st: &mut ArenaState) -> Vec<*mut Window> {
    let mut out = Vec::new();
    let mut cur = st.windows;
    while let Some(p) = cur {
        out.push(p.as_ptr());
        // SAFETY: the list is the `.next` chain `reclaim_link` built from live windows.
        cur = unsafe { p.as_ref() }.next;
    }
    st.windows = None;
    out
}

/// One reclaimable run on a hand-built tracked window, with `layout` forced to `layout`.
///
/// Returns the window and the page the grant landed on. The run is clean (`cls` 0, nothing live) so
/// `can_reclaim` passes it, which is what makes "skipped" and "reclaimed" differ only by whatever
/// condition the test is targeting.
unsafe fn reclaim_grant(st: &mut ArenaState, rank: u8, layout: usize) -> (*mut Window, usize) {
    // SAFETY: `release_setup` owns the contract - a `Box` window the caller frees with
    // [`release_teardown`].
    let (w, _id, page, _units) = unsafe { release_setup(st, rank, 0, 4, true) };
    // SAFETY: `w` is live.
    unsafe { (*w).layout = layout };
    (w, page)
}

/// Make a window's single run un-reclaimable without touching the eligibility filter at [arena_test-reclaim-grant-1].
///
/// `retired` is read by `can_reclaim` ([arena_test-reclaim-grant-2]) but by nothing in that filter, so the window stays
/// eligible and only fails the `can_reclaim` gate - which is the arm that distinguishes a real
/// reclaim from a skipped candidate.
unsafe fn reclaim_poison(w: *mut Window, page: usize) {
    // SAFETY: `w` is live and `page` is the run's own slot.
    unsafe { (*w).runs[page].retired = 1 };
}

#[test]
fn reclaim_for_empty_window_list_is_false() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // No windows at all: the walk terminates immediately and reports nothing reclaimed.
    assert!(!st.reclaim_for(4), "nothing to reclaim when the list is empty");
}

#[test]
fn reclaim_for_releases_the_whole_of_an_eligible_window() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window, linked for the block, `st` outlives it.
    unsafe {
        let (w, page) = reclaim_grant(&mut st, 4, 3);
        reclaim_link(&mut st, w);
        let units = usize::from(crate::topology::TOPOLOGY.sizes[4]);
        assert_eq!(units, 8, "rank 4 is eight units here, the value the release must credit");
        let free_before = st.free_pages.load(Ordering::Relaxed);
        assert_ne!((*w).runs[page].node, 0, "setup: the run is live");

        assert!(st.reclaim_for(4), "a clean eligible window must be reclaimed");

        // [arena_test-reclaim-for-releases-the-1]: the run's node is voided, which is `release_run`'s [arena_test-reclaim-for-releases-the-1], not `evict`'s work. It is
        // the single observable that separates "evict ran" from "release ran".
        assert_eq!((*w).runs[page].node, 0, "the reclaim released the run");
        assert_eq!((*w).runs_in_use, 0, "and the last-run counter dropped with it");
        assert_eq!(
            usize::from((*w).pages_in_use),
            0,
            "pages_in_use went by the run's units, not a hardcoded width"
        );
        let free_after = st.free_pages.load(Ordering::Relaxed);
        assert_eq!(
            free_after - free_before,
            units,
            "`release_run` credited the run's units back to `free_pages` (`[c124]`)"
        );
        // The window stays linked: `reclaim_for` passes `discard_idle` false, so an emptied sheet is
        // not discarded mid-reclaim (that is `release_run`'s own discard test, not this path).
        assert_eq!(st.windows.map(|p| p.as_ptr()), Some(w), "the window itself is retained");
        for p in reclaim_unlink(&mut st) {
            release_teardown(p);
        }
    }
}

#[test]
fn reclaim_for_skips_a_frozen_window() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window, linked for the block.
    unsafe {
        let (w, page) = reclaim_grant(&mut st, 4, 3);
        (*w).region.frozen.store(true, Ordering::Relaxed);
        reclaim_link(&mut st, w);

        assert!(!st.reclaim_for(4), "`w->frozen` is skipped at `[c125]`");
        assert_ne!((*w).runs[page].node, 0, "and its run is untouched, so the skip is real");
        assert_eq!(
            st.free_pages.load(Ordering::Relaxed),
            0,
            "no credit was given to a frozen sheet"
        );
        for p in reclaim_unlink(&mut st) {
            release_teardown(p);
        }
    }
}

#[test]
fn reclaim_for_skips_a_trim_eligible_window() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window, linked for the block.
    unsafe {
        let (w, page) = reclaim_grant(&mut st, 4, 3);
        (*w).trim = true;
        reclaim_link(&mut st, w);

        assert!(!st.reclaim_for(4), "`w->trim` is skipped at `[c126]`");
        assert_ne!((*w).runs[page].node, 0, "the trim-eligible run survives");
        for p in reclaim_unlink(&mut st) {
            release_teardown(p);
        }
    }
}

#[test]
fn reclaim_for_skips_a_window_with_no_runs_in_use() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window, linked for the block.
    unsafe {
        let (w, page) = reclaim_grant(&mut st, 4, 3);
        // `runs_in_use` 0 but a node still recorded: exactly the inconsistency `!w->runs_in_use` ([arena_test-reclaim-for-skips-a-wind-1])
        // is there to exclude, and the reason reclaim must not be reached on it.
        (*w).runs_in_use = 0;
        reclaim_link(&mut st, w);

        assert!(!st.reclaim_for(4), "an empty sheet is skipped at `[c127]`");
        assert_ne!((*w).runs[page].node, 0, "the recorded run is left alone");
        for p in reclaim_unlink(&mut st) {
            release_teardown(p);
        }
    }
}

#[test]
fn reclaim_for_skips_a_window_whose_layout_is_too_narrow() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // SAFETY: one live window, linked for the block.
    unsafe {
        // Rank 11 is the page-0 grant (measured: 233 units at page 0), so the single run is inside
        // every layout's extent and the *shape* alone is what this test varies. Layout 0 has
        // `max_rank` 5.
        let (w, page) = reclaim_grant(&mut st, 11, 0);
        reclaim_link(&mut st, w);
        assert_eq!(page, 0, "setup: the grant must sit inside the 15-page extent we are testing");

        // `max_rank` 5 < 6: a sheet that cannot hold rank 6 is not worth evicting for it.
        assert!(!st.reclaim_for(6), "`LAYOUTS[w.layout].max_rank < rank` is skipped at `[c128]`");
        assert_ne!((*w).runs[page].node, 0, "the too-narrow sheet keeps its run");
        // Same window, same rank available in its layout: reclaimed. The contrast pins the skip to the
        // `max_rank` term and not to some other reason.
        assert!(st.reclaim_for(5), "the same window is eligible at a rank its layout can hold");
        assert_eq!((*w).runs[page].node, 0, "and the run went this time");
        for p in reclaim_unlink(&mut st) {
            release_teardown(p);
        }
    }
}

/// Link the windows head-first in the given order: `ws[0]` becomes `st.windows`, `ws[1]` its
/// successor, and so on to the tail. `reclaim_link` pushes onto the head, so the chain is built by
/// walking the slice in reverse.
unsafe fn reclaim_chain(st: &mut ArenaState, ws: &[*mut Window]) {
    // SAFETY: every element is a live `Box` window owned by the caller; [`reclaim_teardown_all`] drops
    // them after this leaves `st.windows` empty.
    for &w in ws.iter().rev() {
        unsafe { reclaim_link(st, w) };
    }
}

/// Clear the list and drop every window, in any order. Used where a test built several windows and
/// may have reclaimed one of them mid-block: stale `.next` links between now-detached `Box`es are
/// irrelevant to dropping each box on its own.
unsafe fn reclaim_teardown_all(st: &mut ArenaState, ws: &mut [*mut Window]) {
    st.windows = None;
    // SAFETY: each pointer came from `Box::into_raw` in `release_setup` and is in no list now.
    for w in ws.iter_mut() {
        unsafe { release_teardown(*w) };
    }
}

#[test]
fn reclaim_for_walks_the_whole_list_when_every_window_is_rejected() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // The plain list-exhaustion path: two eligible windows that both fail `can_reclaim`, then a null
    // `next`. The loop must walk both (consuming candidates), then stop because the list ended, not
    // because a budget ran out, and report nothing reclaimed.
    // SAFETY: live windows, chained for the block, torn down after.
    unsafe {
        let mut ws = Vec::new();
        for _ in 0..2 {
            let (w, page) = reclaim_grant(&mut st, 11, 3);
            reclaim_poison(w, page);
            ws.push(w);
        }
        reclaim_chain(&mut st, &ws);

        assert!(!st.reclaim_for(11), "two rejections leave the list with nothing reclaimable");
        for w in &ws {
            assert_ne!((**w).runs[0].node, 0, "both rejected runs keep their node");
        }
        assert_eq!(st.free_pages.load(Ordering::Relaxed), 0, "a rejected window is never credited");
        reclaim_teardown_all(&mut st, &mut ws);
    }
}

#[test]
fn reclaim_for_charges_the_candidate_budget_only_to_eligible_windows() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // `candidates = 2` ([arena_test-reclaim-for-charges-the-1]) counts eligible windows, and the loop guard `w && links && candidates` [arena_test-reclaim-for-charges-the--1]
    // ([arena_test-reclaim-for-charges-the-2]) is tested at the TOP of each iteration. Two eligible-but-unreclaimable windows exhaust [arena_test-reclaim-for-charges-the--2]
    // the budget, so a third *reclaimable* window further down the list is never reached.
    //
    // Batch-1's success test is the positive control that the same third window is reclaimed when it
    // is reachable; here only the budget, not the window, explains the `false`.
    // SAFETY: live windows, chained head A -> B -> C, torn down after.
    unsafe {
        let mut ws = Vec::new();
        let (a, pa) = reclaim_grant(&mut st, 11, 3);
        let (b, pb) = reclaim_grant(&mut st, 11, 3);
        let (c, _pc) = reclaim_grant(&mut st, 11, 3); // clean: would be reclaimed if reached
        reclaim_poison(a, pa);
        reclaim_poison(b, pb);
        ws.extend_from_slice(&[a, b, c]);
        reclaim_chain(&mut st, &ws);
        assert_ne!((*c).runs[0].node, 0, "setup: the third window has a reclaimable run");

        assert!(
            !st.reclaim_for(11),
            "two eligible rejections spend the budget before the third (reclaimable) window"
        );
        assert_ne!((*c).runs[0].node, 0, "and the starved window is left entirely untouched");
        reclaim_teardown_all(&mut st, &mut ws);
    }
}

#[test]
fn reclaim_for_skips_ineligible_windows_without_spending_candidates() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // The mirror of the candidate test: frozen windows are skipped by the filter at [arena_test-reclaim-for-skips-inelig-1] *before*
    // `--candidates`, so they draw down `links` but not the work budget. Eight ineligible windows burn
    // the whole link budget (`links = 8`, decremented on every `continue`), so a ninth *reclaimable*
    // window past them is never reached even though both candidates remain unspent.
    // SAFETY: nine live windows chained head f1..f8 -> clean9, torn down after.
    unsafe {
        let mut ws = Vec::new();
        for _ in 0..8 {
            let (w, _page) = reclaim_grant(&mut st, 11, 3);
            (*w).region.frozen.store(true, Ordering::Relaxed);
            ws.push(w);
        }
        let (clean9, _p) = reclaim_grant(&mut st, 11, 3);
        ws.push(clean9);
        reclaim_chain(&mut st, &ws);
        assert_ne!((*clean9).runs[0].node, 0, "setup: the tail window is reclaimable");

        assert!(
            !st.reclaim_for(11),
            "eight ineligible windows exhaust `links = 8` before the reclaimable ninth"
        );
        assert_ne!(
            (*clean9).runs[0].node,
            0,
            "the link budget, not the candidate budget, ended the walk"
        );
        reclaim_teardown_all(&mut st, &mut ws);
    }
}

#[test]
fn reclaim_for_skips_a_window_with_an_out_of_range_layout() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // `LAYOUTS.get(w.layout)` is the port's guard for upstream's otherwise-undefined
    // `__fib_layouts[w->layout]`. A hand-built window with a layout past `LAYOUTS` (which is length 4,
    // [arena_test-reclaim-for-skips-a-wind-2]) is treated as skipped. The same window with a valid layout proves the skip is
    // the guard and not some other disqualifier.
    // SAFETY: one live window, chained, torn down after.
    unsafe {
        let (w, _page) = reclaim_grant(&mut st, 11, 3);
        // Corrupt the layout index only; the run is otherwise fully reclaimable at page 0.
        (*w).layout = LAYOUTS.len() + 5;
        let mut ws = vec![w];
        reclaim_chain(&mut st, &ws);

        assert!(
            !st.reclaim_for(11),
            "an out-of-range layout is skipped, not indexed past `LAYOUTS`"
        );
        assert_ne!((*w).runs[0].node, 0, "the corrupt window is left untouched");

        // Positive control: repairing only the layout makes the same window eligible and reclaimable,
        // so the earlier `false` traced to the guard.
        (*w).layout = 3;
        assert!(st.reclaim_for(11), "the same window is reclaimed once its layout is in range");
        assert_eq!((*w).runs[0].node, 0, "confirming the run was genuinely reclaimable all along");
        reclaim_teardown_all(&mut st, &mut ws);
    }
}

#[test]
fn reclaim_for_extent_is_the_layout_page_count_not_the_run_array() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // The release loop at [arena_test-reclaim-for-extent-is-th-1] is bounded by `__fib_layouts[w->layout].pages`, the same extent as the
    // `can_reclaim` scan, and `return true` at [arena_test-reclaim-for-extent-is-th-2] is unconditional. So a run sitting *past* that
    // extent is neither checked nor released, yet the call still reports success. A window whose layout
    // is narrower than the run's actual position pins the bound to `pages`, not to `runs.len()`.
    // SAFETY: two live windows chained, torn down after.
    unsafe {
        // Inside the extent: rank 11 grants at page 0; layout 0 is 15 pages, so page 0 is in range and
        // the run is released. (`max_rank` 5 < 11 would normally disqualify it, so ask for rank 5, a
        // rank layout 0 can hold and that the page-0 run's presence does not depend on.)
        let (inner, _ip) = reclaim_grant(&mut st, 11, 0);
        // Outside the extent: rank 4 grants at page 500 (measured), but layout 0 only claims 15 pages,
        // so reclaim_for(4) sees a clean, in-`max_rank` window with an empty 0..15 scan range.
        let (outer, op) = reclaim_grant(&mut st, 4, 0);
        assert_eq!(op, 500, "setup: the rank-4 run is far past the 15-page extent");
        let mut ws = vec![inner];
        reclaim_chain(&mut st, &ws);

        assert!(st.reclaim_for(5), "a page-0 run inside the extent is reclaimed");
        assert_eq!((*inner).runs[0].node, 0, "and the in-extent run is released");

        // Now the out-of-extent one, alone on the list.
        st.windows = None;
        let mut ws2 = vec![outer];
        reclaim_chain(&mut st, &ws2);
        assert!(st.reclaim_for(4), "reclaim_for returns true even though it released nothing");
        assert_ne!((*outer).runs[op].node, 0, "the run past the extent survives the reclaim");
        assert_eq!((*outer).runs_in_use, 1, "and the sheet's counters are untouched");

        reclaim_teardown_all(&mut st, &mut ws);
        reclaim_teardown_all(&mut st, &mut ws2);
    }
}

#[test]
fn reclaim_for_evicts_before_it_releases() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // [arena_test-reclaim-for-evicts-befor-1] runs `evict(*w)` and only then [arena_test-reclaim-for-evicts-befor-1] releases the runs. The order is load-bearing:
    // `evict`'s page walk skips a slot whose `node` is already 0 (`arena.rs` evict body), so if release
    // zeroed the node first, evict would never see the run and would leave it stranded on the parked
    // list. A run that is parked before the reclaim is therefore a direct witness of which order ran:
    // only evict-before-release removes it, because `release_run` touches `parked`/`parked_count` never
    // (it only reaches the parked list through `unlink_run`, which acts on `listed`).
    // SAFETY: one live window; the parked run lives inside it for the whole block.
    unsafe {
        let rank = 11u8;
        let (w, _id, page, _units) = release_setup(&mut st, rank, 0, 4, true);
        (*w).layout = 3;
        let mut ws = vec![w];
        reclaim_chain(&mut st, &ws);
        // Park the run through the real `park` API so the list is internally consistent. `park` files it
        // under `r.rank`, which equals the node's rank, the bucket `evict` walks.
        assert!(st.park(&mut (*w).runs[page]), "a rank-{rank} run parks");
        assert_eq!(
            st.parked[usize::from(rank)].map(|p| p.as_ptr()),
            Some(core::ptr::from_ref(&(*w).runs[page]).cast_mut()),
            "setup: the run is the parked-list head"
        );
        assert!(st.parked[usize::from(rank)].is_some(), "setup: the window has a parked run");

        assert!(st.reclaim_for(rank), "the reclaimable window is reclaimed");
        assert_eq!((*w).runs[page].node, 0, "release ran");
        assert!(
            st.parked[usize::from(rank)].is_none(),
            "evict ran first, so the parked run was pulled out"
        );
        assert!(
            !(*w).runs[page].parked,
            "and its parked flag was cleared by evict, not by release"
        );
        reclaim_teardown_all(&mut st, &mut ws);
    }
}

#[test]
fn reclaim_for_does_not_discard_the_window_it_releases() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // [arena_test-reclaim-for-does-not-dis-1] is `release_run(r, false)`. Upstream reclaims a whole sheet and *keeps* it: the next
    // `prepare_window` can grant from it again, and discarding mid-reclaim would also unlink the very
    // window whose `runs[]` the loop is still indexing. The flag is only observable past
    // `WINDOW_LIMIT` ([arena_test-reclaim-for-does-not-dis-2]), because `discard_idle` ANDs the count test - which is why the
    // release test above can leave `window_count` at 0 without hiding a flipped flag. Force the count
    // over the limit (same technique `release_run_discards_the_window_only_past_a_strict_count_limit`
    // uses for the [arena_test-reclaim-for-does-not-dis-3] comparison, and for the same reason: a hand-set count tests the comparison
    // directly, which is what is under test here).
    // SAFETY: one live window, chained, torn down after; `st.windows` is read before any teardown.
    unsafe {
        let (w, _page) = reclaim_grant(&mut st, 11, 3);
        let mut ws = vec![w];
        reclaim_chain(&mut st, &ws);
        st.window_count = WINDOW_LIMIT + 3;
        let free_before = st.free_pages.load(Ordering::Relaxed);

        assert!(st.reclaim_for(11), "the window is reclaimed");
        assert_eq!(st.windows.map(|p| p.as_ptr()), Some(w), "and the sheet stays on the list");
        assert_eq!(
            st.window_count,
            WINDOW_LIMIT + 3,
            "no discard ran: the count was not decremented"
        );
        assert!(st.idle_window.is_none(), "nothing was queued for reuse");
        // A discard would unback and debit `mapped_bytes`; a hand-built window never mapped anything, so
        // the positive assertion here is the *count* and the *list*. The free credit still lands, which
        // separates "release ran" from "discard ran".
        assert!(st.free_pages.load(Ordering::Relaxed) > free_before, "the run was still released");
        reclaim_teardown_all(&mut st, &mut ws);
    }
}

// ====================================================================== reserve_run (U1a)
//
// Upstream [arena_test-reclaim-for-does-not-dis-4] is the grant path. It has four arms, in this order:
//
//   1. `possible != 0` -> take from `ranks[countr_zero(possible)]` directly.
//   2. `possible == 0`, some parked rank >= this one has >= 2 runs -> release ONE victim
//      (the *second* element) and then unconditionally break to arm 1 again.
//   3. `possible == 0` and HOT_ENABLED and sizes[rank] > 8 -> try reclaim_for(rank).
//   4. Still `possible == 0` -> prepare_window(FIB_UNITS, rank), repeat.
//
// The tests below cover each arm and the field writes and counter effects on every exit.
// The state is built two ways depending on the arm:
//
// - The direct path and the field writes use real `prepare_window` state, because what is
//   under test is that the grant lands in a live, mapped, tracked window whose tree and
//   rank-list membership actually update.
// - The parked arm and the reclaim arm need `possible == 0` for a specific rank with a
//   specific set of higher resources in a very particular shape (parked heads, a full
//   window that `can_reclaim` passes, an idle list that has nowhere to go). That state is
//   not reachable through the normal public path without also landing on other arms
//   first, so those tests hand-build windows the way `release_setup` does.
//
// `TOPOLOGY.sizes = [1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233, 377]` is measured at the
// top of this file. Two rank facts drive every number below:
//
// - LAYOUTS = [pages=15/max=5, pages=63/max=8, pages=255/max=11, pages=511/max=12]
//   with the mask bits recorded in `measured_layout`. So a `reserve_run(rank)` on a fresh
//   arena maps layout 0 for ranks 0..5, layout 1 for ranks 6..8, layout 2 for ranks 9..11,
//   and layout 3 for rank 12.
// - `sizes[rank] > 8` holds exactly for ranks 4 and up (sizes[4] = 8 is not >8; sizes[5]=13
//   is the first strict greater). The reclaim arm is therefore reachable at rank 5 and
//   above, and *not* at rank 4 or lower. That is the discriminator the two reclaim tests
//   pin.
//
// The `free` counter for a first grant from a real mapped window equals
// `LAYOUTS[i].pages - sizes[rank]` (from probe A): 15-1=14 (rank 0, layout 0);
// 15-8=7 (rank 4); 15-13=2 (rank 5); 63-55=8 (rank 8).

/// The window a `reserve_run` grant lives on, plus the page it landed on and the units the
/// granted extent covers. Every field the tests below read hangs off this triple.
unsafe fn grant_of(r: NonNull<Run>) -> (*mut Window, usize, usize) {
    // SAFETY: the caller passes a run returned by `reserve_run`, whose window pointer it
    // just set. `node` is a valid id in `TOPOLOGY.nodes`.
    unsafe {
        let w = r.as_ref().window.expect("reserve_run fills .window").as_ptr();
        let node = crate::topology::TOPOLOGY.nodes[usize::from(r.as_ref().node)];
        (
            w,
            usize::from(node.start),
            usize::from(crate::topology::TOPOLOGY.sizes[usize::from(node.rank)]),
        )
    }
}

#[test]
fn reserve_run_from_scratch_maps_a_window_and_grants_the_rank() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // Fresh arena: no windows, `possible == 0`, so the walk must fall through arms 1-3 and
    // map a window at arm 4. rank 0 forces LAYOUTS[0] because its max_rank is 5.
    let r = st.reserve_run(0).expect("a rank-0 grant on a fresh arena");
    unsafe {
        let (w, at, units) = grant_of(r);
        assert_eq!(st.window_count, 1, "arm 4 mapped exactly one window");
        assert_eq!(at, 14, "layout-0 rank-0 grant lands on unit 14 (probe A)");
        assert_eq!(r.as_ref().rank, 0, "[c129] stores the *requested* rank, not `chosen`=1");
        assert_eq!(units, 1, "sizes[0]");
        assert_eq!((*w).layout, 0);
        assert_eq!((*w).runs_in_use, 1, "[c130]");
        assert_eq!((*w).pages_in_use, 1, "[c131] moves by units, not by 1");
        assert_eq!(
            st.free_pages.load(Ordering::Relaxed),
            14,
            "[c132] credits 15 pages, -[c133] debits 1"
        );
        assert_eq!(
            core::ptr::addr_of!((*w).runs[at]),
            r.as_ptr(),
            "[c134] returns the slot it filled"
        );
    }
    // SAFETY: `r` points at a run on a real mapped window; drain_windows owns the unmap.
    unsafe { drain_windows(&mut st) };
}

#[test]
fn reserve_run_grant_fills_every_field_the_cxx_sets_and_no_others() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // Layout 1 for rank 6 (max_rank=8), so the window carries trim=false (window_count<8)
    // and the address is region.base + at*FIB_UNIT (non-null).
    let r = st.reserve_run(6).expect("rank-6 grant");
    unsafe {
        let (w, at, units) = grant_of(r);
        let run = r.as_ref();
        // [arena_test-reserve-run-grant-fills-1] in upstream order: [arena_test-reserve-run-grant-fills--1]
        assert_eq!(run.window, NonNull::new(w), "[c135] stores the window");
        assert_eq!(run.trim, (*w).trim, "[c136] copies w.trim");
        assert_ne!(run.node, crate::config::FIB_NIL, "[c137] records the taken node");
        assert_eq!(run.rank, 6, "[c138] records the *requested* rank, not node.rank");
        assert_eq!(run.address, (*w).region.base.wrapping_add(at * FIB_UNIT), "[c139]");
        // The reset at [arena_test-reserve-run-grant-fills-2] is `Run::new()`, so every other field is at its default. [arena_test-reserve-run-grant-fills--2]
        assert!(run.next.is_none() && run.prev.is_none(), "[c140] clears the links");
        assert!(!run.listed && !run.parked && !run.temporal, "[c141] clears every cached flag");
        assert_eq!(run.used, 0);
        assert_eq!(run.retired, 0);
        assert_eq!(run.cls, 0);
        assert_eq!(run.tier, 0);
        // sizes[6]=21.
        assert_eq!(units, 21);
        assert_eq!((*w).pages_in_use, 21);
    }
    unsafe { drain_windows(&mut st) };
}

#[test]
fn reserve_run_picks_the_lowest_adequate_rank_not_the_requested_one() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // Real grant at rank 5. That consumes bit 5 (L0 mask 100010), but the sync also
    // leaves other bits set.
    let r5 = st.reserve_run(5).expect("rank-5");
    // Measured (`--nocapture` probe): a rank-5 take on L0 removes bit 5 and leaves exactly
    // bit 1. The descent from the rank-5 root to a rank-5 node is empty (`source == want`),
    // so the only mask change is losing bit 5; bit 1 was already advertised by the shape.
    // The point below is that the *grant* is taken from the lowest adequate bit, which after
    // this is bit 1 - so requesting rank 1 must succeed and must produce a sizes[1] extent.
    assert_eq!(st.rank_mask, 0b10, "only bit 1 survives the rank-5 take");
    let _ = r5;
    // Request rank 1: `possible = mask & (~0u << 1)`, so bit 1 or bit 3 must be set. If
    // `ranks[trailing_zeros]` returns a valid grant then chosen was bit 1 (lowest). A
    // different choice would land on bit 3. `countr_zero` selects the lowest, so the tree
    // must be the one whose bit is the trailing one.
    let r1 = st.reserve_run(1).expect("rank-1 from lower bit");
    unsafe {
        // Only bit 1 is set, so chosen = trailing_zeros = 1, and the grant has sizes[1]=2.
        // A port that ignored `chosen` and used `ranks[rank]` for a rank the list lacked would
        // mis-grant; a port that clamped the choice upward would still land on bit 1 here but
        // `reserve_run_uses_reclaim_when_no_capacity_and_the_rank_is_big_enough` pins upward.
        let (_w, _at, units) = grant_of(r1);
        assert_eq!(units, 2, "sizes[1]: the lowest set bit was taken");
        assert_eq!(r1.as_ref().rank, 1, "the field is the *requested* rank either way");
    }
    unsafe { drain_windows(&mut st) };
}

#[test]
fn reserve_run_maps_a_second_window_when_the_first_rank_list_cannot_be_reused() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // Two rank-4 grants on a fresh arena. The first maps layout 0 (max_rank=5, 15 pages),
    // takes a rank-4 node (sizes[4]=8) by descending from the rank-5 root, and leaves bits
    // {1,3} advertised. The second has `possible == 0` at rank 4 (bits 1 and 3 are both
    // below 4), no parked runs, and reclaim is skipped because sizes[4] = 8 is not `> 8`, so
    // arm 4 maps again. Rank 4 is chosen deliberately over a rank-8 test: rank 8 has sizes 55
    // which *does* trigger reclaim, so an equivalent test there reuses the same window and
    // would not prove what its name claims.
    let r1 = st.reserve_run(4).expect("first rank-4");
    // The ladder cursor advances to layout 1 after the first window ([arena_test-reserve-run-maps-a-secon-1] `++next_layout`)
    // so the second window is 63 pages, not 15 - this is the number a stale comment here got
    // wrong, which is why it is measured, not reasoned.
    let r2 = st.reserve_run(4).expect("second rank-4");
    unsafe {
        let (w1, _a1, _u1) = grant_of(r1);
        let (w2, _a2, _u2) = grant_of(r2);
        assert_ne!(w1, w2, "two windows are linked; the second grant is not on the first");
        assert_eq!(st.window_count, 2, "arm 4 ran twice");
        assert_eq!((*w2).layout, 1, "the ladder walked up; the second window is layout 1");
        // free = (15 - 8) from window 0 + (63 - 8) from window 1 = 7 + 55 = 62.
        assert_eq!(st.free_pages.load(Ordering::Relaxed), 62);
    }
    unsafe { drain_windows(&mut st) };
}

#[test]
fn reserve_run_uses_reclaim_when_no_capacity_and_the_rank_is_big_enough() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // Hand-built window with a single rank-11 grant (sizes[11]=233 > 8), so reclaim_for
    // is the arm that can lift `possible`. Force the mask to zero so no direct take is
    // possible; the reclaim_for walks this window and, because it is the *only* one, the
    // release returns the whole tree to bits {2,4,7,9,11}. Then `possible` regrows, so
    // `prepare_window` is never reached and `window_count` stays 0.
    unsafe {
        let (w, _id, _page, units) = release_setup(&mut st, 11, 0, 0, true);
        (*w).layout = 3;
        (*w).region.bytes = units * FIB_UNIT;
        reclaim_chain(&mut st, &[w]);
        st.rank_mask = 0;
        let r = st.reserve_run(11).expect("reclaim arm grants");
        let (gw, _at, _u) = grant_of(r);
        assert_eq!(gw, w, "the grant came from the reclaimed hand-built window, not a new one");
        assert_eq!(st.window_count, 0, "no new window was mapped on this path");
        reclaim_teardown_all(&mut st, &mut [w]);
    }
}

#[test]
fn reserve_run_skips_reclaim_when_the_size_is_exactly_eight() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // sizes[4]=8. Upstream's condition is `> 8`, so this rank must *not* trigger reclaim.
    // With one hand-built window on layout 3, a single rank-4 grant parked in a way the
    // reclaim arm would have found, and mask 0, the reclaim arm must be skipped, so
    // `prepare_window` runs, `window_count` grows, and the grant lands on a *new* window.
    unsafe {
        let (w, _id, _page, units) = release_setup(&mut st, 4, 0, 0, true);
        (*w).layout = 3;
        (*w).region.bytes = units * FIB_UNIT;
        reclaim_chain(&mut st, &[w]);
        st.rank_mask = 0;
        let r = st.reserve_run(4).expect("arm 4 grant, not arm 3");
        let (gw, _at, _u) = grant_of(r);
        assert_ne!(gw, w, "reclaim was skipped, so a fresh window provided the grant");
        assert_eq!(st.window_count, 1, "prepare_window mapped one window");
        // The hand-built window has no mapping (`Window::new` leaves `region` zeroed), so it
        // must not go through `drain_windows`, whose `discard_window` calls `unmap`. Detach
        // and drop it first, then drain the one real window the grant path mapped.
        reclaim_teardown_all(&mut st, &mut [w]);
        drain_windows(&mut st);
    }
}

#[test]
fn reserve_run_parked_releases_the_second_element_not_the_head() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // Park three rank-5 grants in three separate hand-built windows. `park` is a push at
    // the head, so the list is [ws2, ws1, ws0]. Upstream [arena_test-reserve-run-parked-relea-1] reads `parked[i]->next`
    // which is the SECOND element, and splices it out, keeping the head parked.
    unsafe {
        let mut ws = Vec::new();
        let mut pages = Vec::new();
        for _ in 0..3 {
            let (w, _id, page, units) = release_setup(&mut st, 5, 0, 0, true);
            (*w).layout = 3;
            (*w).region.bytes = units * FIB_UNIT;
            st.park(&mut (*w).runs[page]);
            ws.push(w);
            pages.push(page);
        }
        // Head of parked[5] is the last-pushed ws[2].
        let head_run = NonNull::new(&mut (*ws[2]).runs[pages[2]]).unwrap();
        reclaim_chain(&mut st, &ws);
        st.rank_mask = 0;
        assert_eq!(st.parked_count[5], 3);
        let r = st.reserve_run(5).expect("parked arm granted");
        let (gw, _at, _u) = grant_of(r);
        // The released victim is ws[1] (the second parked element); head ws[2] is unchanged.
        assert_eq!(gw, ws[1], "the *second* parked run is the victim, not the head");
        assert_eq!(st.parked_count[5], 2, "[c142] debits by 1");
        assert_eq!(st.parked[5], Some(head_run), "[c143] splices the victim out, head stays put");
        assert!(!(*gw).runs[_at].parked, "[c144] clears the victim's parked flag");
        reclaim_teardown_all(&mut st, &mut ws);
    }
}

#[test]
fn reserve_run_parked_releases_at_most_one_victim_per_call() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // Three parked rank-5 windows, mask forced to 0. One call to `reserve_run` must still
    // release exactly ONE victim: upstream [arena_test-reserve-run-parked-relea-2] breaks out of the parked walk right after
    // the first `release_run`, whatever the mask now says. The observable proof is
    // `parked_count[5]` going 3 -> 2, not 3 -> 0 or 3 -> 1-then-continue. `window_count`
    // stays 0 because the one release regrows the mask enough to grant.
    unsafe {
        let mut ws = Vec::new();
        for _ in 0..3 {
            let (w, _id, page, units) = release_setup(&mut st, 5, 0, 0, true);
            (*w).layout = 3;
            (*w).region.bytes = units * FIB_UNIT;
            st.park(&mut (*w).runs[page]);
            ws.push(w);
        }
        reclaim_chain(&mut st, &ws);
        st.rank_mask = 0;
        let _r = st.reserve_run(5).expect("first parked release grants");
        assert_eq!(st.parked_count[5], 2, "[c145] breaks after exactly one release");
        assert_eq!(st.window_count, 0);
        reclaim_teardown_all(&mut st, &mut ws);
    }
}

#[test]
fn reserve_run_parked_walk_starts_at_the_requested_rank_not_at_zero() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // Park two runs on rank 3, park two runs on rank 7. Request rank 5: the walk starts at
    // i=5, so it must skip rank 3 entirely, find rank 7, release a rank-7 victim, which
    // puts bit 7 in the mask, so chosen=7 and the grant comes from the rank-7 window.
    unsafe {
        let (w3, _id3, page3, units3) = release_setup(&mut st, 3, 0, 0, true);
        let (w3b, _id3b, page3b, _u3b) = release_setup(&mut st, 3, 0, 0, true);
        (*w3).layout = 3;
        (*w3).region.bytes = units3 * FIB_UNIT;
        (*w3b).layout = 3;
        (*w3b).region.bytes = units3 * FIB_UNIT;
        st.park(&mut (*w3).runs[page3]);
        st.park(&mut (*w3b).runs[page3b]);
        let (w7, _id7, page7, units7) = release_setup(&mut st, 7, 0, 0, true);
        let (w7b, _id7b, page7b, _u7b) = release_setup(&mut st, 7, 0, 0, true);
        (*w7).layout = 3;
        (*w7).region.bytes = units7 * FIB_UNIT;
        (*w7b).layout = 3;
        (*w7b).region.bytes = units7 * FIB_UNIT;
        st.park(&mut (*w7).runs[page7]);
        st.park(&mut (*w7b).runs[page7b]);
        reclaim_chain(&mut st, &[w3, w3b, w7, w7b]);
        st.rank_mask = 0;
        let _ = st.reserve_run(5).expect("rank-5 grant, victim from rank-7 parked list");
        // rank 3 was skipped: parked_count[3] is still 2.
        assert_eq!(st.parked_count[3], 2, "the walk starts at `[c146]` i = rank, not 0");
        assert_eq!(st.parked_count[7], 1, "and stopped after one release at rank 7");
        reclaim_teardown_all(&mut st, &mut [w3, w3b, w7, w7b]);
    }
}

#[test]
fn reserve_run_parked_walk_needs_two_runs_before_it_spends_one() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // [arena_test-reserve-run-parked-walk-1] tests `parked_count[i] < 2`, not `< 1`. The point of parking is to keep one [arena_test-reserve-run-parked-walk--1]
    // grant cached per rank so alternating request sizes can reuse both without re-splitting,
    // so a *lone* parked run must survive the walk untouched. rank 4 is the rank to test this
    // on: it has sizes[4]=8, so it also skips the reclaim arm (which would otherwise release
    // it via a different path) and the only way the run could move is the parked walk itself.
    // Under the `< 1` mutant the lone run is released, `parked_count[4]` goes 1 -> 0, and no
    // new window is needed; this test asserts the opposite of all three.
    // SAFETY: `w` is a live hand-built window, parked and torn down below.
    unsafe {
        let (w, _id, page, units) = release_setup(&mut st, 4, 0, 0, true);
        (*w).layout = 3;
        (*w).region.bytes = units * FIB_UNIT;
        st.park(&mut (*w).runs[page]);
        reclaim_chain(&mut st, &[w]);
        st.rank_mask = 0;
        assert_eq!(st.parked_count[4], 1, "exactly one parked run: the threshold must refuse");
        let r = st.reserve_run(4).expect("grant rank-4");
        let (gw, _at, _u) = grant_of(r);
        assert_eq!(st.parked_count[4], 1, "< 2 refused to spend the last cached grant");
        assert_eq!(st.window_count, 1, "so arm 4 mapped a fresh window instead");
        assert_ne!(gw, w, "the grant is not the parked run, which stayed parked");
        assert!((*w).runs[page].parked, "the lone parked run keeps its flag");
        reclaim_teardown_all(&mut st, &mut [w]);
        drain_windows(&mut st);
    }
}

#[test]
fn reserve_run_takes_the_lowest_adequate_bit_when_two_rank_lists_differ() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // [arena_test-reserve-run-takes-the-lo-1] `ranks[countr_zero(possible)]` picks the SMALLEST adequate rank, which is a
    // fragmentation decision: taking from a just-big-enough window leaves the larger blocks
    // intact for later large requests. The fifteen tests above all reach selection through a
    // real single-window grant, where every advertised bit names the *same* window, so they
    // cannot tell `trailing_zeros` from `leading_zeros`. This test forces two distinct windows
    // onto two distinct rank lists with a mask that has both bits set, then checks the grant
    // came off the lower one. Under the highest-bit mutant the grant comes from `b` instead.
    // SAFETY: two hand-built windows (no mapping, so they bypass `drain_windows`), chained
    // into `st.ranks` directly, dropped after. `free_pages` is credited because [arena_test-reserve-run-takes-the-lo-2] debits
    // it and a hand-built window never ran the `prepare_window` credit at [arena_test-reserve-run-takes-the-lo-3].
    unsafe {
        let a = Box::into_raw(Box::new(Window::new()));
        let b = Box::into_raw(Box::new(Window::new()));
        (*a).tree.init(None, 3);
        (*b).tree.init(None, 3);
        (*a).tree.track(None, Some(&mut st.inventory));
        (*b).tree.track(None, Some(&mut st.inventory));
        (*a).layout = 3;
        (*b).layout = 3;
        (*a).next_rank[1] = None;
        st.ranks[1] = NonNull::new(a);
        (*b).next_rank[3] = None;
        st.ranks[3] = NonNull::new(b);
        st.rank_mask = 0b1010; // bits 1 and 3, neither equal to the requested rank 0
        st.free_pages.store(511, Ordering::Relaxed);
        let r = st.reserve_run(0).expect("rank-0 grant from the lowest bit");
        let (gw, _at, units) = grant_of(r);
        assert_eq!(gw, a, "countr_zero picked bit 1, the lower window");
        assert_eq!(r.as_ref().rank, 0, "the field is still the requested rank 0");
        assert_eq!(units, 1, "a rank-0 node is sizes[0]=1 even when taken from a rank-1 block");
        // These two windows were only ever in `st.ranks`, never `st.windows`, so `drain_windows`
        // cannot reach them and they carry no mapping (`Box::new` leaves `region` zeroed). Freeing
        // the `Box` is the whole teardown; the dangling `st.ranks` entries are harmless because
        // `ArenaState` owns nothing reachable through them on drop.
        drop(Box::from_raw(a));
        drop(Box::from_raw(b));
    }
}

#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "exceeds MAX_RANK"))]
#[cfg_attr(not(debug_assertions), should_panic(expected = "index out of bounds"))]
fn reserve_run_rejects_a_rank_no_window_can_satisfy_in_debug() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // MAX_RANK=12, so rank 13 fails the debug_assert and in release would panic on the
    // layout-ladder walk at `LAYOUTS[4]`. Same shape as the prepare_window version above:
    // both profiles must reject, with different messages, and neither passes vacuously.
    // Without `should_panic` an earlier draft of this test ran the debug assert *and*
    // survived because the caller ignored the panic. Here the panic is the point: it is the
    // proof that `debug_assert` at [arena_test-reserve-run-rejects-a-ra-1] actually fires for the grant entry too.
    let _ = st.reserve_run(MAX_RANK + 1);
    // Unreachable in both profiles; the drain keeps a hypothetical non-panicking profile
    // from leaking the mapped window into the next test's `mapped_bytes` baseline.
    unsafe { drain_windows(&mut st) };
}

#[test]
fn reserve_run_advances_the_window_only_when_provisioned() {
    let _s = serialise();
    // [arena_test-reserve-run-advances-the-1] in the C++ is `if constexpr(!PERSISTENT_MODE) if (provisioned)`. Both
    // the compile-time and the runtime half must agree to run. This profile has
    // PERSISTENT_MODE=false ([arena_test-reserve-run-advances-the-2]), so `provisioned` alone gates the call.
    //
    // Fresh state has `provisioned == false`, so the other fourteen tests never reach
    // `advance_window` and could not tell its presence from its absence. This test is the
    // discriminator, and the observable is the standby: measured (`--nocapture`), a run of
    // six rank-0 grants leaves `standby` null on every grant when `provisioned` is false, but
    // the fourth grant (free_pages 14->11) populates `standby` when `provisioned` is true.
    // That difference is the whole `advance_window -> prepare_window(batch, 0)` pre-touch.
    // So a port that dropped the `provisioned` guard (always advances) fails the control half
    // below, and a port that dropped the call entirely fails the provisioned half.
    //
    // The window `advance_window` reads is `w` with [arena_test-reserve-run-advances-the-3] already applied, which is the
    // order the comment at [arena_test-reserve-run-advances-the-4] says matters; a call hoisted above pages_in_use
    // += units` would project the window as less committed and pre-touch a different amount.

    // Control: four grants with the flag clear, then the standby must still be null.
    let mut st = ArenaState::new();
    for _ in 0..4 {
        // `reserve_run` is a safe method; a fresh rank-0 grant always succeeds because arm 4
        // maps a window whenever the mask is empty.
        let _ = st.reserve_run(0).expect("control grant");
    }
    assert!(st.standby.is_none(), "not provisioned: advance_window never runs, no standby");
    // SAFETY: these are only the windows `prepare_window` mapped; drain owns the unmapping.
    unsafe { drain_windows(&mut st) };

    // Provisioned: the same four grants, but now the standby has to appear by the fourth.
    let mut st = ArenaState::new();
    st.provisioned = true;
    for _ in 0..4 {
        let _ = st.reserve_run(0).expect("provisioned grant");
    }
    assert!(st.standby.is_some(), "provisioned: advance_window pre-touched a standby");
    // A standby the advance left behind is not on any tracked list, so `drain_windows` (which
    // walks `windows` and `idle_window`) would leak the mapping. Fill it first: `prepare_window`
    // moves a full standby onto `windows`.
    while st.standby.is_some() && st.prepare_window(FIB_UNITS, 0) {}
    st.provisioned = false;
    unsafe { drain_windows(&mut st) };
    assert_eq!(
        st.mapped_bytes.load(Ordering::Relaxed),
        0,
        "everything advance_window mapped came back"
    );
}

#[test]
fn reserve_run_debits_free_pages_by_the_granted_extent() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // sizes[5]=13 on a 15-page layout-0 window; free=2 after one grant (15-13=2, probe A).
    let _r = st.reserve_run(5).expect("rank-5 grant");
    assert_eq!(st.free_pages.load(Ordering::Relaxed), 2);
    // Releasing the run restores the whole 13-page extent, and `prepare_window` originally
    // credited 15 pages (region.bytes/FIB_UNIT at [arena_test-reserve-run-debits-free-1]). So a grant+release cycle leaves [arena_test-reserve-run-debits-free--1]
    // free_pages back at 15.
    unsafe {
        let (w, at, units) = grant_of(_r);
        st.release_run(&mut *w, at, false);
        let _ = units;
    }
    assert_eq!(st.free_pages.load(Ordering::Relaxed), 15, "a grant+release pair nets to zero");
    unsafe { drain_windows(&mut st) };
}

#[test]
fn reserve_run_resets_a_recycled_page_so_no_stale_flag_survives() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // A slot that already carries a run must not leak that run's flags into the new grant.
    // Upstream's [arena_test-reserve-run-resets-a-rec-1] is `w.runs[at] = {}`. A Rust `*r = Run::new()` at [arena_test-reserve-run-resets-a-rec-1] does the
    // same. The observable half is: if a previous run on that slot had `parked`, `listed`,
    // `temporal`, `retired`, `cls`, `tier`, or a `next`/`prev` link, the new grant has none
    // of that. The way to force a collision is to release the first grant back into the
    // tree, then take the same rank again so the tree hands the same node back, landing on
    // the same slot.
    let r1 = st.reserve_run(0).expect("first");
    unsafe {
        let (w, at1, _u) = grant_of(r1);
        // Dirty the slot with flags a real release would leave behind.
        (*w).runs[at1].parked = true;
        (*w).runs[at1].listed = true;
        (*w).runs[at1].temporal = true;
        (*w).runs[at1].retired = 7;
        (*w).runs[at1].cls = 9;
        (*w).runs[at1].tier = 3;
        st.release_run(&mut *w, at1, false);
        let r2 = st.reserve_run(0).expect("second on same slot");
        let (_w2, at2, _u2) = grant_of(r2);
        assert_eq!(at1, at2, "same page came back (rank 0 is a single-unit block at [c147])");
        assert!(!r2.as_ref().parked, "[c148] wipes the parked bit");
        assert!(!r2.as_ref().listed, "[c149] wipes the listed bit");
        assert!(!r2.as_ref().temporal, "[c150] wipes the temporal bit");
        assert_eq!(r2.as_ref().retired, 0);
        assert_eq!(r2.as_ref().cls, 0);
        assert_eq!(r2.as_ref().tier, 0);
        assert!(r2.as_ref().next.is_none() && r2.as_ref().prev.is_none());
    }
    unsafe { drain_windows(&mut st) };
}

#[test]
fn reserve_run_sync_ranks_lifts_the_bit_only_if_the_taken_mask_changes() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // The `sync_ranks(before, after)` call at [arena_test-reserve-run-sync-ranks-l-1] is the whole reason rank_mask ever
    // loses or gains a bit. Before the take, the tree's mask has some set; after, it may
    // or may not. The invariant: `rank_mask` at bit `chosen` equals "any window in
    // `ranks[chosen]` still advertises that bit." The simplest way to check: after a rank-5
    // grant on a layout-0 window (mask 100010 = bits 1 and 5), bit 5 must be gone from
    // `rank_mask` because the tree has no rank-5 block left to advertise.
    let _ = st.reserve_run(5).expect("grant");
    assert_eq!(st.rank_mask & (1 << 5), 0, "[c151] sync_ranks must have cleared bit 5");
    // The bits that the split left behind must still be advertised, because the tree has
    // them: rank_mask now has {bit 1, bit 3} from the descent's left siblings (probe A).
    assert_ne!(st.rank_mask, 0, "split siblings are still advertised");
    unsafe { drain_windows(&mut st) };
}

#[test]
fn reserve_run_after_release_and_reserve_returns_the_page_to_the_tree() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // Round-trip: grant, release, grant again. The second grant has to be able to succeed
    // without mapping a new window, because release_run put the extent back. The observable
    // consequence: window_count stays at 1 across the two grants, and `pages_in_use`
    // returns to `units` after the second grant (not to `2 * units`).
    let r1 = st.reserve_run(0).expect("first rank-0 grant");
    unsafe {
        let (w, at, units) = grant_of(r1);
        st.release_run(&mut *w, at, false);
        let r2 = st.reserve_run(0).expect("second rank-0 grant after release");
        let (w2, at2, _u2) = grant_of(r2);
        assert_eq!(w, w2, "same window; no new one was mapped");
        assert_eq!(at, at2, "same page: the tree reused the node it just got back");
        assert_eq!((*w2).pages_in_use, units as u16, "one grant on the window, not two");
    }
    unsafe { drain_windows(&mut st) };
}

// ---------------------------------------------------------------- take_parked battery
//
// The grant path out of the parked list ([arena_test-reserve-run-after-releas-1]) and the three functions it pulls
// into U3b to be self-contained: `spill_hot` ([arena_test-reserve-run-after-releas-2]), `store_slot` ([arena_test-reserve-run-after-releas-2]), `vacate_slot`
// ([arena_test-reserve-run-after-releas-3]). Values were measured with throwaway probes against this profile before any assertion
// was written; where a fact is profile-dependent (magazine shape, debug_assert) the test says so.

/// Park a freshly granted run of `rank`, ready for `take_parked`. Returns the run handle and its
/// window/page. The grant goes through `reserve_run` so `r.window`, `r.node`, `r.rank` are all
/// real, and the window's `trim` is forced on so `r.set(0, true)` is observable via `live_objects`.
/// `capacity` is stamped so the returned chunk length is a recognisable non-default value.
unsafe fn park_a_grant(
    st: &mut ArenaState,
    rank: u8,
    capacity: u32,
) -> (NonNull<Run>, *mut Window, usize) {
    let r = st.reserve_run(rank).expect("a grant to park");
    // SAFETY: `r` came straight from `reserve_run`, so its `window`/`node` are the values grant_of reads.
    unsafe {
        let (w, at, _units) = grant_of(r);
        (*r.as_ptr()).trim = true;
        (*r.as_ptr()).capacity = capacity;
        (*w).trim = true;
        assert!(st.park(&mut (*w).runs[at]), "the granted run parks at rank {rank}");
        (r, w, at)
    }
}

#[test]
fn take_parked_pops_the_head_and_unflags_it() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let cap = 0x1234;
        let (r, w, at) = park_a_grant(&mut st, 4, cap);
        assert_eq!(st.parked[4].map(|p| p.as_ptr()), Some(r.as_ptr()), "setup: r is the head");
        assert_eq!(st.parked_count[4], 1);
        assert!((*r.as_ptr()).parked, "setup: parked flag set");

        let live_before = (*w).live_objects.load(Ordering::Relaxed);
        let chunk = st.take_parked(&mut (*w).runs[at], 4);

        // [arena_test-take-parked-pops-the-hea-1] head re-pointed to r.next (None for a single-run list).
        assert!(st.parked[4].is_none(), "the single-element list is emptied");
        // [arena_test-take-parked-pops-the-hea-2] count debited.
        assert_eq!(st.parked_count[4], 0, "[c152] --parked_count[rank]");
        // [arena_test-take-parked-pops-the-hea-3] detached and unflagged.
        assert!((*r.as_ptr()).next.is_none(), "[c153] r.next = nullptr");
        assert!(!(*r.as_ptr()).parked, "[c154] r.parked = false");
        // [arena_test-take-parked-pops-the-hea-4] r.set(0, true): the liveness byte and the window's live_objects both move.
        assert!((*r.as_ptr()).has(0), "slot 0 marked live by r.set(0, true)");
        assert_eq!(
            (*w).live_objects.load(Ordering::Relaxed),
            live_before + 1,
            "trim is on, so set(0,true) bumps live_objects"
        );
        // [arena_test-take-parked-pops-the-hea-5].
        assert_eq!((*r.as_ptr()).used, 1, "[c155] used = 1 (one whole grant)");
        // [arena_test-take-parked-pops-the-hea-6] the returned chunk names the run's address and its (stamped) capacity.
        assert_eq!(chunk.ptr, (*r.as_ptr()).address, "[c156] chunk.ptr = r.address");
        assert_eq!(chunk.len, cap as usize, "[c157] chunk.len = r.capacity");
        drain_windows(&mut st);
    }
}

#[test]
fn take_parked_adopts_the_run_as_hot_not_available() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let (r, w, at) = park_a_grant(&mut st, 4, 0x99);
        // Nothing hot yet.
        assert!(!st.hot.available && st.hot.run.is_none(), "fresh arena has an empty hot slot");
        let _ = st.take_parked(&mut (*w).runs[at], 4);
        // [arena_test-take-parked-adopts-the-r-1] hot = { r.address, &r, 0, false }: ptr and run point at the taken run, slot 0
        // but `available` stays false - take_parked hands out the whole run without arming the
        // one-slot fast path, matching take_slot's `{ ..., false }` at [arena_test-take-parked-adopts-the-r-2].
        assert_eq!(st.hot.ptr, (*r.as_ptr()).address, "hot.ptr = r.address");
        assert_eq!(st.hot.run, Some(r), "hot.run = &r");
        assert_eq!(st.hot.slot, 0, "hot.slot = 0");
        assert!(!st.hot.available, "hot.available = false (not armed)");
        drain_windows(&mut st);
    }
}

#[test]
fn take_parked_flushes_a_prior_hot_owner_before_adopting() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        // A is the parked run we will grant.
        let (ra, wa, ata) = park_a_grant(&mut st, 4, 0x10);
        // B is a second granted run that owns the hot slot with a real, available hand.
        let rb = st.reserve_run(4).expect("second grant for B");
        let (_wb, _atb, _u) = grant_of(rb);
        (*rb.as_ptr()).magazine = 0;
        (*rb.as_ptr()).cls = 1;
        (*rb.as_ptr()).used = 3;
        (*rb.as_ptr()).listed = true; // keep it on its list, so vacate's list_run is a no-op
        (*rb.as_ptr()).trim = false; // r.set returns false; used stays 2 (not a vacant candidate)
        st.hot = HotSlot { ptr: (*rb.as_ptr()).address, run: Some(rb), slot: 2, available: true };
        assert!(st.recent[0].empty(), "setup: magazine 0 starts empty on both profiles");

        let _ = st.take_parked(&mut (*wa).runs[ata], 4);

        // The prior hot owner B was flushed: `spill_hot` -> `store_slot` cached its slot 2 in
        // magazine 0 (the pile was empty, so `put` succeeded on both profiles) and B was not
        // vacated, so its `used` went 3 -> 2 only if it fell through. It did not: used is unchanged.
        assert!(!st.recent[0].empty(), "B's slot 2 landed in magazine 0");
        assert_eq!((*rb.as_ptr()).used, 3, "B was cached, not vacated: used untouched");
        assert!(!(*rb.as_ptr()).parked, "B was never parked");
        assert_eq!(
            st.parked[4].map(|p| p.as_ptr()),
            None,
            "the parked list is empty (A was granted)"
        );
        // hot now names A (the taken run), not the flushed B, and is not armed.
        assert_eq!(st.hot.run, Some(ra), "hot adopted A");
        assert_ne!(st.hot.run, Some(rb), "hot no longer points at the flushed B");
        assert!(!st.hot.available, "the new hot slot is not armed");
        assert_eq!(st.hot.slot, 0, "hot.slot = 0 (whole grant)");
        drain_windows(&mut st);
    }
}

#[test]
fn take_parked_indexes_by_argument_not_by_run_rank() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        // Park a real run at its own rank (4), then take it naming a *different* bucket.
        let (r, w, at) = park_a_grant(&mut st, 4, 0x7);
        assert_eq!(st.parked_count[4], 1, "park filed it under r.rank = 4");
        // Hand it back while naming rank 6. The bucket 6 count stays 0 and its head is untouched;
        // only the array slot 6 was read/written by the pop (head -> r.next). Bucket 4 is NOT
        // decremented, because upstream uses the argument at [arena_test-take-parked-indexes-by-a-1], not r.rank.
        let _ = st.take_parked(&mut (*w).runs[at], 6);
        assert_eq!(st.parked_count[4], 1, "bucket 4 count untouched: indexing is by argument");
        assert_eq!(
            st.parked[4].map(|p| p.as_ptr()),
            Some(r.as_ptr()),
            "bucket 4 head untouched: the pop wrote bucket 6"
        );
        assert_eq!(st.parked_count[6], 0, "bucket 6 stays 0 (saturating under 0)");
        assert!(st.parked[6].is_none(), "bucket 6 head = r.next = None");
        // The run itself was still unflagged by the take (that part ignores the bucket).
        assert!(!(*r.as_ptr()).parked, "the parked flag is cleared regardless of bucket");
        drain_windows(&mut st);
    }
}

#[test]
fn take_parked_releases_the_successor_chain_on_pop() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        // Two rank-4 grants in the same shape park onto bucket 4; the second park becomes the
        // head with the first as its successor. take_parked on the head must re-point to that
        // successor, not empty the bucket.
        let (r1, _w1, _at1) = park_a_grant(&mut st, 4, 0x1);
        let (r2, w2, at2) = park_a_grant(&mut st, 4, 0x2);
        // `park` pushes at the head, so r2 is now head -> r1.
        assert_eq!(st.parked[4].map(|p| p.as_ptr()), Some(r2.as_ptr()), "r2 is the head");
        assert_eq!(st.parked_count[4], 2);
        // take_parked on r1 would be the non-head case; here take the head r2 and confirm r1
        // survives as the new head.
        let _ = st.take_parked(&mut (*w2).runs[at2], 4);
        assert_eq!(
            st.parked[4].map(|p| p.as_ptr()),
            Some(r1.as_ptr()),
            "the head popped to its successor r1"
        );
        assert_eq!(st.parked_count[4], 1, "one left in the bucket");
        assert!((*r1.as_ptr()).parked, "the survivor r1 is still parked");
        // The popped run is detached, not merely de-listed: [arena_test-take-parked-releases-the-1] clears its own `next`, so it
        // cannot still name the successor it handed to the bucket. Without this the bucket update
        // at [arena_test-take-parked-releases-the-2] and the detach at [arena_test-take-parked-releases-the-2] are the same observable fact for one of the two runs.
        assert!((*r2.as_ptr()).next.is_none(), "the popped head r2 lost its parked link");
        assert!(!(*r2.as_ptr()).parked, "the popped head r2 is unflagged");
        drain_windows(&mut st);
    }
}

#[cfg_attr(debug_assertions, should_panic(expected = "outside the 13-entry parked arrays"))]
#[test]
fn take_parked_rejects_an_out_of_range_rank() {
    // The same double-profile guard `park` uses at the top of this file ([arena_test-take-parked-rejects-an-o-1]).
    // In debug the bound is a `debug_assert!`; upstream indexes a fixed array ([arena_test-take-parked-rejects-an-o-2]) with no
    // check at all, so a real caller cannot reach rank >= RANK_COUNT and the refusal path only
    // ever runs under a hand-built misuse.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let (_r, w, at) = park_a_grant(&mut st, 4, 0x1);
        let _ = st.take_parked(&mut (*w).runs[at], RANK_COUNT);
        // In a release build (no should_panic) this returns and the bucket-4 state is untouched.
        drain_windows(&mut st);
    }
}

#[test]
fn store_slot_caches_in_an_empty_magazine_without_vacating() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(4).expect("grant");
        let (_w, _at, _u) = grant_of(r);
        (*r.as_ptr()).magazine = 0;
        (*r.as_ptr()).cls = 1;
        (*r.as_ptr()).used = 2;
        (*r.as_ptr()).listed = true;
        assert!(st.recent[0].empty(), "setup: empty pile");
        let bits_before = (*r.as_ptr()).vacant_bits;
        st.store_slot((*r.as_ptr()).address, &mut *r.as_ptr(), 3);
        // The slot landed in the magazine, so the run bitmap and used count are untouched (no
        // fall-through to vacate_slot). This holds on both profiles for a first put.
        assert!(!st.recent[0].empty(), "put succeeded, so the magazine is no longer empty");
        assert_eq!((*r.as_ptr()).vacant_bits, bits_before, "no vacate: bitmap unchanged");
        assert_eq!((*r.as_ptr()).used, 2, "no vacate: used unchanged");
        drain_windows(&mut st);
    }
}

#[test]
fn store_slot_vacates_when_the_magazine_refuses() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(4).expect("grant");
        let (_w, _at, _u) = grant_of(r);
        (*r.as_ptr()).magazine = 0;
        (*r.as_ptr()).cls = 0;
        (*r.as_ptr()).used = 1;
        (*r.as_ptr()).retired = 0;
        (*r.as_ptr()).listed = true; // list_run must not run; the vacate branch is the point
        st.vacant[0] = None;
        // Make magazine 0 refuse the *next* put, on either profile: the stack form only refuses
        // when full, the batch form when the cached bits name a different word (refusal is its
        // design, [arena_test-store-slot-vacates-when-1]). Both shapes then take the same fall-through. [arena_test-store-slot-vacates-when--1]
        if RUN_BATCH {
            assert!(
                st.recent[0].put(core::ptr::null_mut(), &*r.as_ptr(), 70),
                "batch: a word-1 bit is cached"
            );
        } else {
            for i in 0..crate::config::MAGAZINE_DEPTH {
                assert!(
                    st.recent[0].put(core::ptr::null_mut(), &*r.as_ptr(), i),
                    "stack: fill {i}"
                );
            }
        }
        // put(slot 3) must now be refused: word 0 differs from the batch seed's word 1, and the
        // stack pile is full. store_slot therefore falls through to vacate_slot.
        st.store_slot((*r.as_ptr()).address, &mut *r.as_ptr(), 3);
        assert_eq!((*r.as_ptr()).used, 0, "vacate ran: used 1 -> 0");
        assert!((*r.as_ptr()).vacant_bits[0] & (1 << 3) != 0, "slot 3 set in the bitmap");
        assert_eq!(st.vacant[0], Some(r), "emptied run became class 0's vacant representative");
        drain_windows(&mut st);
    }
}

#[cfg_attr(debug_assertions, should_panic(expected = "is outside the 25-entry recent array"))]
#[test]
fn store_slot_refuses_an_out_of_range_magazine() {
    // Same double-profile shape as `park_refuses_an_out_of_range_rank` ([arena_test-store-slot-refuses-an-ou-1]).
    // `r.magazine` is a raw u8 against CLASS_MAGAZINES (25) slots, and the array index cannot
    // fold; in release the guard means the slot is vacated instead of cached (a run with no
    // magazine should not be cached), asserted below for that profile.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(4).expect("grant");
        let (_w, _at, _u) = grant_of(r);
        (*r.as_ptr()).magazine = u8::MAX;
        (*r.as_ptr()).cls = 0;
        (*r.as_ptr()).used = 1;
        (*r.as_ptr()).retired = 0;
        (*r.as_ptr()).listed = true;
        st.vacant[0] = None;
        st.store_slot((*r.as_ptr()).address, &mut *r.as_ptr(), 5);
        assert_eq!((*r.as_ptr()).used, 0, "release profile: fell through to vacate");
        assert_eq!(st.vacant[0], Some(r), "release profile: class 0 representative set");
        drain_windows(&mut st);
    }
}

#[test]
fn vacate_slot_makes_a_run_the_vacant_representative_when_it_empties() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(4).expect("grant");
        let (_w, _at, _u) = grant_of(r);
        (*r.as_ptr()).cls = 1;
        (*r.as_ptr()).used = 1;
        (*r.as_ptr()).retired = 0;
        (*r.as_ptr()).listed = true;
        st.vacant[1] = None;
        let bits_before = (*r.as_ptr()).vacant_bits;
        st.vacate_slot(&mut *r.as_ptr(), 2);
        assert_eq!((*r.as_ptr()).used, 0, "used 1 -> 0");
        assert!((*r.as_ptr()).vacant_bits[0] & (1 << 2) != 0, "slot 2 marked vacant");
        assert_eq!((*r.as_ptr()).vacant_bits[0] ^ bits_before[0], 1 << 2, "only bit 2 changed");
        assert_eq!(st.vacant[1], Some(r), "class 1 had no representative, so this run took it");
        drain_windows(&mut st);
    }
}

#[test]
fn vacate_slot_releases_the_run_when_another_already_represents_the_class() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(4).expect("grant");
        let (w, at, units) = grant_of(r);
        (*r.as_ptr()).cls = 1;
        (*r.as_ptr()).used = 1;
        (*r.as_ptr()).retired = 0;
        (*r.as_ptr()).listed = false; // release_run unlinks it; list_run must not be reached after
        // A different run already owns class 1's vacant slot. Hold ONE sentinel (run_sentinel is
        // `NonNull::dangling`, so two calls give different addresses); it only needs to compare
        // non-equal to r, never to be dereferenced, because release_run_for releases `r`, not it.
        let other = run_sentinel();
        st.vacant[1] = Some(other);
        let free_before = st.free_pages.load(Ordering::Relaxed);
        st.vacate_slot(&mut (*w).runs[at], 3);
        // The emptied run was redundant, so it went back to the tree: node zeroed by release_run.
        assert_eq!((*r.as_ptr()).node, 0, "release_run zeroed the node");
        assert_eq!((*r.as_ptr()).used, 0, "used debited before the release");
        assert_eq!(
            st.free_pages.load(Ordering::Relaxed) - free_before,
            units,
            "release_run credited the run's `units` pages back to free_pages"
        );
        assert_eq!(
            st.vacant[1],
            Some(other),
            "the other run keeps the class slot: not overwritten"
        );
        drain_windows(&mut st);
    }
}

#[test]
fn vacate_slot_skips_the_release_for_a_retired_run() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(4).expect("grant");
        let (_w, _at, _u) = grant_of(r);
        (*r.as_ptr()).cls = 1;
        (*r.as_ptr()).used = 1;
        (*r.as_ptr()).retired = 1; // has slots awaiting reclaim -> not a candidate for vacant
        (*r.as_ptr()).listed = true;
        st.vacant[1] = None;
        st.vacate_slot(&mut *r.as_ptr(), 4);
        assert_eq!((*r.as_ptr()).used, 0, "used still debited");
        assert!(st.vacant[1].is_none(), "retired, so it is not filed as the vacant representative");
        drain_windows(&mut st);
    }
}

#[test]
fn vacate_slot_re_lists_an_unlisted_run_when_it_empties() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(4).expect("grant");
        let (_w, _at, _u) = grant_of(r);
        (*r.as_ptr()).cls = 1;
        (*r.as_ptr()).used = 1;
        (*r.as_ptr()).retired = 0;
        // A full run is deliberately off the active list, which is what `unlink_run` leaves behind.
        (*r.as_ptr()).listed = false;
        (*r.as_ptr()).next = None;
        (*r.as_ptr()).prev = None;
        st.vacant[1] = None;
        st.active[1] = None;
        st.vacate_slot(&mut *r.as_ptr(), 5);
        // [arena_test-vacate-slot-re-lists-an-1] filed the representative... [arena_test-vacate-slot-re-lists-an--1]
        assert_eq!(st.vacant[1], Some(r), "emptied run is class 1's vacant representative");
        // ... and [arena_test-vacate-slot-re-lists-an-2] then put it back on the class list, so `take_slot` can find it again. [arena_test-vacate-slot-re-lists-an--2]
        assert!((*r.as_ptr()).listed, "[c158] the unlisted run was re-listed");
        assert_eq!(st.active[1], Some(r), "class 1's list head is the re-listed run");
        assert!((*r.as_ptr()).next.is_none(), "pushed onto an empty list, so no successor");
        assert!((*r.as_ptr()).prev.is_none(), "as the head it has no predecessor");
        drain_windows(&mut st);
    }
}

#[test]
fn vacate_slot_leaves_an_already_listed_run_on_the_list_once() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(4).expect("grant");
        let (_w, _at, _u) = grant_of(r);
        (*r.as_ptr()).cls = 1;
        (*r.as_ptr()).used = 2; // one free leaves it partly used, so the vacant arm is not entered
        (*r.as_ptr()).retired = 0;
        // Already the sole member of class 1's list, correctly linked with null neighbours.
        (*r.as_ptr()).listed = true;
        (*r.as_ptr()).next = None;
        (*r.as_ptr()).prev = None;
        st.vacant[1] = None;
        st.active[1] = Some(r);
        st.vacate_slot(&mut *r.as_ptr(), 9);
        assert_eq!((*r.as_ptr()).used, 1, "used 2 -> 1");
        assert!(st.vacant[1].is_none(), "not emptied, so no representative was filed");
        // [arena_test-vacate-slot-leaves-an-al-1] is gated on `!listed`. Re-listing a run that is already linked would make it its
        // own successor and predecessor (`list_run` is unconditional by design, [arena_test-vacate-slot-leaves-an-al-2])
        // dropping the old head's prefix - so the self-loop is the exact signature of the gate
        // being gone, and the null neighbours here are what prove the gate held.
        assert!((*r.as_ptr()).next.is_none(), "not re-listed: no self-loop");
        assert!((*r.as_ptr()).prev.is_none(), "not re-listed: no self-loop backwards");
        assert_eq!(st.active[1], Some(r), "still the head, by the original link not a new one");
        drain_windows(&mut st);
    }
}

#[cfg_attr(debug_assertions, should_panic(expected = "outside the 129-entry vacant array"))]
#[test]
fn vacate_slot_skips_an_out_of_range_class() {
    // Double-profile shape as above. `cls` is a raw u8 against a 129-entry array and the index
    // cannot fold, so the guard is the only thing between a corrupt run and an out-of-bounds
    // write. Debug names the class; release skips the filing and leaves every class untouched.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(4).expect("grant");
        let (_w, _at, _u) = grant_of(r);
        (*r.as_ptr()).cls = FIB_CLASSES as u8;
        (*r.as_ptr()).used = 1;
        (*r.as_ptr()).retired = 0;
        // Unlisted, so the [arena_test-vacate-slot-skips-an-out-1] branch reaches `list_run`, which has its own bound ([arena_test-vacate-slot-skips-an-out-1])
        // and returns without touching `active[129]`. A listed run would instead make the teardown
        // helper index `active` by the same out-of-range class.
        (*r.as_ptr()).listed = false;
        st.vacate_slot(&mut *r.as_ptr(), 3);
        assert_eq!((*r.as_ptr()).used, 0, "release profile: the debit still happened");
        assert!((*r.as_ptr()).vacant_bits[0] & (1 << 3) != 0, "release profile: bit still set");
        assert!(
            st.vacant.iter().all(|v| v.is_none()),
            "release profile: no class took a representative from an out-of-range run"
        );
        drain_windows(&mut st);
    }
}

#[test]
fn vacate_slot_releases_a_run_that_is_not_on_page_zero() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        // The first grant occupies page 0, which is the one page a hard-coded 0 would get right. The
        // second lands further into the window (measured: page 55 of a fresh second window), so
        // `release_run_for` must resolve the page from `nodes[r.node].start` the way it does here.
        let _g1 = st.reserve_run(4).expect("first grant");
        let r = st.reserve_run(4).expect("second grant");
        let (w, at, units) = grant_of(r);
        assert_ne!(at, 0, "setup: this grant is not on page 0");
        (*r.as_ptr()).cls = 1;
        (*r.as_ptr()).used = 1;
        (*r.as_ptr()).retired = 0;
        (*r.as_ptr()).listed = false;
        // Another run already represents class 1, so emptying this one makes it redundant and it
        // goes back to the tree.
        st.vacant[1] = Some(run_sentinel());
        let free_before = st.free_pages.load(Ordering::Relaxed);
        st.vacate_slot(&mut (*w).runs[at], 11);
        assert_eq!((*r.as_ptr()).used, 0, "used debited before the release");
        assert_eq!((*r.as_ptr()).node, 0, "the run at THIS page was the one released");
        assert_eq!(
            st.free_pages.load(Ordering::Relaxed) - free_before,
            units,
            "the credit came from this run's extent, so the right page was looked up"
        );
        drain_windows(&mut st);
    }
}

#[test]
fn vacate_slot_sets_a_bit_in_the_second_word() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(4).expect("grant");
        let (_w, _at, _u) = grant_of(r);
        (*r.as_ptr()).cls = 1;
        (*r.as_ptr()).used = 2; // stays partly used, so only the bitmap line is exercised
        (*r.as_ptr()).retired = 0;
        (*r.as_ptr()).listed = true;
        st.vacant[1] = None;
        st.vacate_slot(&mut *r.as_ptr(), 70); // word 1, bit 6
        assert_eq!(
            (*r.as_ptr()).vacant_bits[1],
            1u64 << 6,
            "[c159] word index is slot/64, not always 0"
        );
        assert_eq!((*r.as_ptr()).vacant_bits[0], 0, "word 0 untouched");
        drain_windows(&mut st);
    }
}

#[cfg_attr(debug_assertions, should_panic(expected = "exceeds the two-word vacant bitmap"))]
#[test]
fn vacate_slot_ignores_a_slot_beyond_the_bitmap() {
    // Double-profile guard. A run never has 128 slots on this profile, so the caller cannot reach
    // this with a real slot; it is the port's own bounds check on a `usize` argument. Debug names
    // it; release leaves BOTH words untouched. Without the guard a release build would index
    // `vacant_bits[3]` on a two-word array, which is a bounds panic rather than silent corruption -
    // so the release half of this test is what distinguishes the guarded code from the mutant.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(4).expect("grant");
        let (_w, _at, _u) = grant_of(r);
        (*r.as_ptr()).cls = 1;
        (*r.as_ptr()).used = 2;
        (*r.as_ptr()).retired = 0;
        (*r.as_ptr()).listed = true;
        st.vacant[1] = None;
        st.vacate_slot(&mut *r.as_ptr(), 128);
        assert_eq!((*r.as_ptr()).used, 1, "release profile: the debit still happened");
        assert_eq!(
            (*r.as_ptr()).vacant_bits,
            [0, 0],
            "release profile: no word was written for an impossible slot"
        );
        drain_windows(&mut st);
    }
}

#[test]
fn spill_hot_empties_the_slot_and_clears_hot() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(4).expect("grant");
        let (_w, _at, _u) = grant_of(r);
        (*r.as_ptr()).magazine = 0;
        (*r.as_ptr()).cls = 1;
        (*r.as_ptr()).used = 1;
        (*r.as_ptr()).listed = true; // so vacate's list_run branch is a no-op if it falls through
        (*r.as_ptr()).trim = false;
        st.hot = HotSlot { ptr: (*r.as_ptr()).address, run: Some(r), slot: 6, available: true };
        st.spill_hot();
        // The whole hot slot is reset (`hot = {}`), not just the run: ptr, run, slot and available
        // are all back to default. This is what the copy-then-reset order in the body guarantees.
        assert!(st.hot.ptr.is_null(), "hot.ptr cleared");
        assert!(st.hot.run.is_none(), "hot.run cleared");
        assert_eq!(st.hot.slot, 0, "hot.slot cleared");
        assert!(!st.hot.available, "hot.available cleared");
        // The flushed slot was cached (empty pile), so the run was not vacated: used untouched.
        assert!(!st.recent[0].empty(), "the hot slot went into magazine 0");
        assert_eq!((*r.as_ptr()).used, 1, "cached, not vacated: used unchanged");
        // The cached entry names hot.slot (6), not slot 0: `spill_hot` copies the slot out of the
        // old hot value before resetting it, and the store takes the copy. `take()` reads it back
        // on both magazine profiles - the stack pile stores it verbatim, the batch pile recomputes
        // it from the bitmap bit and word, which for slot 6 is bit 6 of word 0.
        let cached = st.recent[0].take();
        assert_eq!(cached.slot, 6, "hot.slot 6 was flushed, not slot 0");
        assert_eq!(cached.run, r, "the cached entry names the run hot held");
        drain_windows(&mut st);
    }
}

#[test]
fn spill_hot_on_an_empty_slot_is_a_no_op() {
    let _s = serialise();
    let mut st = ArenaState::new();
    // Upstream never calls spill_hot with an empty slot (the caller gates on `hot.available`), but
    // the port must not dereference a null run when it happens: this pins the guard.
    st.spill_hot();
    assert!(st.hot.run.is_none() && st.hot.ptr.is_null(), "nothing was held, nothing changed");
}

// -------------------------------------------------------------------------------- U4: publish_run

// The tests below were written against **measured** behaviour, as everywhere else in this file. Before
// writing them a temporary probe swept `new_small` over every class on a fresh arena and printed the
// window index, `at`, the whole `start[]` neighbourhood and the hint population. The numbers quoted in
// these assertions come from that sweep, and the derived ones come from an independent transcription of
// [arena_test-spill-hot-on-an-empty-sl-1] plus [arena_test-spill-hot-on-an-empty-sl-1] written without reference to the Rust port, so a
// mistake in the port cannot be confirmed by a mistake in the test.
//
// Measured anchors used below (fresh arena, this profile: `head = 0`, `rz = 0`, `FIB_UNIT = 4096`,
// `sizes = {1,2,3,5,8,13,21,34,55,89,144,233,377}`, `max_rank = 12`):
//
// ```text
// cls=1    rank 0  pages 1   units 1   stride 32    slots 128  mag 0   tier 0  hint pages 1
// cls=2    rank 0  pages 1   units 1   stride 64    slots 64   mag 1   tier 0  hint pages 1
// cls=17   rank 2  pages 3   units 3   stride 544   slots 22   mag 16  tier 1  hint pages 3
// cls=41   rank 4  pages 6   units 8   stride 1312  slots 24   mag 20  tier 1  hint pages 8
// cls=128  rank 6  pages 16  units 21  stride 4096  slots 21   mag 24  tier 1  hint pages 21
// ```
//
// `at` is not a property of the class, it is where the tree happened to hand out the block: the probe saw
// `at = 14` for `cls = 1` and `at = 0` for `cls = 41` on a fresh arena. Tests below therefore read `at`
// back through `grant_of` rather than hardcoding it.

/// A run carrying a deliberately wrong topology reference, for `publish_run`'s guard arms.
///
/// Built on a real grant so `window` and the surrounding state are genuine; only the fields the test is
/// breaking are wrong. Every arm returns before touching memory, so writing a nonsense `node`/`rank`
/// here is safe - which is exactly the property these tests exist to establish.
///
/// The window and page are read back *here*, before the sabotage, because `grant_of` dereferences
/// `TOPOLOGY.nodes[r.node]` and a clobbered node id would panic in the helper instead of the target.
unsafe fn publish_sabotage(
    st: &mut ArenaState,
    rank: u8,
    node: u16,
) -> (NonNull<Run>, *mut Window, usize) {
    let r = st.reserve_run(4).expect("a rank-4 grant for the guard arms");
    let (w, at, _u) = unsafe { grant_of(r) };
    unsafe {
        (*r.as_ptr()).rank = rank;
        (*r.as_ptr()).node = node;
    }
    (r, w, at)
}

#[test]
fn publish_run_marks_the_span_with_start_plus_one() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        // A rank-0 grant on a fresh arena: one unit wide, so the whole job is a single store.
        let r = st.new_small(1).expect("a class-1 grant");
        let (w, at, units) = grant_of(r);
        assert_eq!(units, 1, "setup: a rank-0 grant is one unit");
        // The marker is `at + 1`, never `at`. That is what keeps zero free as the "no run here" value,
        // and it is why the `at == 0` case needs its own test below: there the marker is 1.
        assert_eq!(
            (*w).start[at].load(Ordering::Relaxed) as usize,
            at + 1,
            "start[at] holds at+1 ({at}+1), the publish marker"
        );
        // Nothing either side of the span was written. A `<=` in the loop bound would set start[at+1];
        // a loop that started one page early would set start[at-1].
        assert_eq!((*w).start[at - 1].load(Ordering::Relaxed), 0, "the page below is untouched");
        assert_eq!((*w).start[at + 1].load(Ordering::Relaxed), 0, "the page above is untouched");
        drain_windows(&mut st);
    }
}

#[test]
fn publish_run_covers_every_page_of_a_wide_extent() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        // cls=128 -> rank 6 -> sizes[6] = 21 units. The probe showed all 21 entries carrying at+1 and
        // both neighbours zero, which is the only measurement in this pair that pins the loop's *end*.
        let r = st.new_small(128).expect("a class-128 grant");
        let (w, at, units) = grant_of(r);
        assert_eq!(units, 21, "setup: rank 6 spans 21 units");
        for i in at..at + units {
            assert_eq!(
                (*w).start[i].load(Ordering::Relaxed) as usize,
                at + 1,
                "every page of the extent carries the same marker, not just the first"
            );
        }
        assert_eq!(
            (*w).start[at - 1].load(Ordering::Relaxed),
            0,
            "one page below the span is clear"
        );
        assert_eq!(
            (*w).start[at + units].load(Ordering::Relaxed),
            0,
            "one page past the span is clear: end is exclusive"
        );
        drain_windows(&mut st);
    }
}

#[test]
fn publish_run_at_page_zero_writes_the_marker_one() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        // cls=41 -> rank 4 -> 8 units, and the probe found it starting at page 0, i.e. the first block
        // of the window. Here `at + 1 == 1`, which a plain `!= 0` test could not tell apart from some
        // other value, and a hypothetical `store(at)` would write the *empty* marker and silently undo
        // the publish. So this test checks the literal value, not merely non-zero-ness.
        let r = st.new_small(41).expect("a class-41 grant");
        let (w, at, units) = grant_of(r);
        assert_eq!(at, 0, "setup: this grant starts at the window's first page");
        assert_eq!(units, 8, "setup: rank 4 spans 8 units");
        for i in 0..units {
            assert_eq!((*w).start[i].load(Ordering::Relaxed), 1, "marker is at+1 = 1 at page {i}");
        }
        assert_eq!((*w).start[units].load(Ordering::Relaxed), 0, "the span still stops at `end`");
        drain_windows(&mut st);
    }
}

#[test]
fn publish_run_two_runs_mark_their_own_spans() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        // Two runs in one window. Each call derives its own `at` from its own node, so a version that
        // cached or reused a single `at` would have both runs publish over the same pages and leave the
        // second run's extent unmarked.
        let r1 = st.new_small(1).expect("first grant");
        let r2 = st.new_small(1).expect("second grant");
        let (w, at1, u1) = grant_of(r1);
        let (_w2, at2, u2) = grant_of(r2);
        assert_ne!(at1, at2, "setup: two distinct one-page grants");
        for i in at1..at1 + u1 {
            assert_eq!((*w).start[i].load(Ordering::Relaxed) as usize, at1 + 1, "run 1 at {i}");
        }
        for i in at2..at2 + u2 {
            assert_eq!((*w).start[i].load(Ordering::Relaxed) as usize, at2 + 1, "run 2 at {i}");
        }
        drain_windows(&mut st);
    }
}

#[cfg_attr(debug_assertions, should_panic(expected = "run node"))]
#[test]
fn publish_run_refuses_a_node_that_is_not_in_the_table() {
    // Deviation 2's first arm. Upstream indexes `__fib_topology.nodes[r.node]` with no check ([arena_test-publish-run-refuses-a-no-1]), so
    // a run whose node id was clobbered would turn the publish into a wild read feeding a wild write.
    // In debug the `debug_assert!` fires; in release the guard returns, which is what the trailing
    // assertions below observe. The table is 1023 entries (`NODE_COUNT`), so 9999 is past it.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let (r, w, at) = publish_sabotage(&mut st, 4, 9999);
        let before = (*w).start[at].load(Ordering::Relaxed);
        ArenaState::publish_run(&mut *r.as_ptr());
        assert_eq!((*w).start[at].load(Ordering::Relaxed), before, "nothing was written");
        drain_windows(&mut st);
    }
}

#[test]
fn publish_run_takes_its_extent_from_the_named_node_not_the_run_address() {
    // The other half of the same lookup: a node id that *is* in the table but names a different page
    // must move the write, because `at` comes from `nodes[r.node].start` ([arena_test-publish-run-takes-its-ex-1]) and not from the
    // run's address. Any node starting at least `sizes[4]` = 8 pages above this grant will do, and the
    // search takes the first one; the publish then lands on *that* page instead of the run's own.
    // Only the head page is asserted, since a node high in the window has its span clamped by
    // deviation 2 and the tail is that test's job.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(4).expect("a rank-4 grant");
        let (w, at, _u) = grant_of(r);
        let (nid, nstart) = crate::topology::TOPOLOGY
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (i, usize::from(n.start)))
            .find(|&(_, s)| s > at + 8 && s < FIB_UNITS)
            .expect("a node starting well above this grant, inside the window");
        // SAFETY: live run; only `node` is rewritten and no publish happens for that run afterwards.
        (*r.as_ptr()).node = nid as u16;
        ArenaState::publish_run(&mut *r.as_ptr());
        assert_eq!(
            (*w).start[nstart].load(Ordering::Relaxed) as usize,
            nstart + 1,
            "the marker landed on the named node's page"
        );
        assert_eq!((*w).start[at].load(Ordering::Relaxed), 0, "the run's own page stayed clear");
        drain_windows(&mut st);
    }
}

#[cfg_attr(debug_assertions, should_panic(expected = "outside the sizes table"))]
#[test]
fn publish_run_refuses_a_rank_that_is_not_in_the_sizes_table() {
    // Deviation 2's second arm, and the one that matters most: an out-of-range rank does *not* panic in
    // this design, because the sizes array is 16 wide while only 13 entries are reachable ranks
    // ([arena_test-publish-run-refuses-a-ra-1]). A 610 or a 987 would be read as a legitimate span length and the loop
    // would then run far past the 511-page window. Refusing is the correct response; borrowing a
    // neighbour's size would not be.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let (r, w, at) = publish_sabotage(&mut st, 200, 1);
        let before = (*w).start[at].load(Ordering::Relaxed);
        ArenaState::publish_run(&mut *r.as_ptr());
        assert_eq!((*w).start[at].load(Ordering::Relaxed), before, "the run is left unpublished");
        drain_windows(&mut st);
    }
}

#[cfg_attr(debug_assertions, should_panic(expected = "no window"))]
#[test]
fn publish_run_refuses_a_run_with_no_window() {
    // The `let Some(wp) = r.window else` arm. Upstream dereferences `r.window->start[i]` unconditionally
    // ([arena_test-publish-run-refuses-a-ru-1]), so the C++ has no equivalent: a default-constructed run published by hand is a null
    // dereference there and a no-op here.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(2).expect("a rank-2 grant");
        let (w, at, units) = grant_of(r);
        // SAFETY: live run; the real window pointer is handed back below before teardown, so the
        // state stays consistent for `drain_windows`.
        (*r.as_ptr()).window = None;
        ArenaState::publish_run(&mut *r.as_ptr());
        (*r.as_ptr()).window = Some(NonNull::new(w).expect("grant_of gave a real window"));
        assert_eq!((*w).start[at].load(Ordering::Relaxed), 0, "no publish happened");
        assert_eq!(units, 3, "setup: rank 2 spans 3 units");
        drain_windows(&mut st);
    }
}

#[test]
fn publish_run_clamps_a_span_that_would_leave_the_window() {
    // Deviation 2's clamp. The topology itself never overruns - measured: no node in the 1023-entry
    // table has `start + sizes[rank] > FIB_UNITS`, and the largest `start` is 510 - so this state only
    // arises from a run whose `rank` was clobbered to one wider than its node. That is precisely the
    // case the guard exists for: `sizes` is 16 wide and holds 610, 987 and 1597 past the last real rank
    // ([arena_test-publish-run-clamps-a-spa-1]), so an unclamped loop would run far past `start[511]` ([arena_test-publish-run-clamps-a-spa-1]).
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(2).expect("a rank-2 grant");
        let (w, at, _units) = grant_of(r);
        assert_eq!(_units, 3, "setup: the real grant is rank 2, three units");
        // A rank whose size cannot fit above this node's start. 1597 is sizes[15].
        assert!(at + 1597 > FIB_UNITS, "setup: page {at} plus 1597 units leaves the window");
        (*r.as_ptr()).rank = 15;
        // Must not panic: both ends are clamped before the slice.
        ArenaState::publish_run(&mut *r.as_ptr());
        for i in at..FIB_UNITS {
            assert_eq!(
                (*w).start[i].load(Ordering::Relaxed) as usize,
                at + 1,
                "written up to the last page of the array and no further"
            );
        }
        drain_windows(&mut st);
    }
}

#[test]
fn publish_run_is_idempotent_and_release_run_retracts_it() {
    // The publish/retract pair. `release_run` stores 0 across the *same* span computed the same way
    // ([arena_test-publish-run-is-idempoten-1]), so the two must agree on which pages they own or a release would leave
    // markers behind. Publishing twice is what the upstream code never does but this pair must survive.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.new_small(17).expect("a class-17 grant");
        let (w, at, units) = grant_of(r);
        assert_eq!(units, 3, "setup: rank 2 spans 3 units");
        ArenaState::publish_run(&mut *r.as_ptr());
        for i in at..at + units {
            assert_eq!((*w).start[i].load(Ordering::Relaxed) as usize, at + 1, "re-publish at {i}");
        }
        // Release through the window the run belongs to, which is how every upstream caller reaches it.
        // It retracts exactly the span publish_run wrote, no wider.
        st.release_run(&mut *w, at, false);
        for i in at..at + units {
            assert_eq!((*w).start[i].load(Ordering::Relaxed), 0, "retracted at {i}");
        }
        drain_windows(&mut st);
    }
}

// -------------------------------------------------------------------------------- U4: new_small

/// Expected `new_small` geometry for one class, transcribed independently from the C++.
///
/// Deliberately *not* derived by calling the port's own helpers: the arithmetic below is a direct
/// rendering of [arena_test-publish-run-is-idempoten-2] and [arena_test-publish-run-is-idempoten-2], so agreement between this and the
/// port is evidence rather than a tautology. The `sizes` sequence is the shifted Fibonacci the topology
/// uses ([arena_test-publish-run-is-idempoten-3], seeded `{1, 2}`), and the rank is the first whose span covers `pages`.
#[derive(Debug, PartialEq, Eq)]
struct ExpectedSmall {
    rank: u8,
    units: usize,
    stride: usize,
    slots: usize,
    capacity: u32,
    reciprocal: u32,
    magazine: u8,
    tier: u8,
    vacant: [u64; 2],
    hint_pages: usize,
}

/// Derives every value `new_small` should write, from the C++ text.
///
/// Kept in upstream's raw rounding spellings rather than `div_ceil`, for the same reason
/// `stride_and_reciprocal_match_the_arena_formula` is ([arena_test-publish-run-is-idempoten-4]): rewriting the oracle in
/// the port's own vocabulary would make the comparison check the implementation against itself.
#[allow(
    clippy::manual_div_ceil,
    reason = "upstream writes the ceiling as (x + d - 1) / d at [c160], [c161] and [c162]; keeping that \
              spelling here is the point, so the oracle is not the port's own div_ceil re-tested against itself"
)]
fn expected_small(cls: usize) -> ExpectedSmall {
    const SIZES: [usize; 13] = [1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233, 377];
    const MEDIUM: [usize; 9] = [576, 768, 1024, 1280, 1536, 2048, 2560, 3072, 4096];
    // [arena_test-expected-small-1]: the capacity ladder, then magazine = number of distinct classes so far.
    let mut mag = 0usize;
    let mut prev_cls = usize::MAX;
    for i in 0..cls {
        let n = (i + 1) * 32;
        let mut capacity = n;
        if n > 512 {
            for limit in MEDIUM {
                if limit >= n {
                    capacity = limit;
                    break;
                }
            }
        }
        let cls_of = capacity / 32;
        if i == 0 || cls_of != prev_cls {
            mag += 1;
        }
        prev_cls = cls_of;
    }
    let magazine = (mag - 1) as u8; // `result.count - 1` (`[c163]`)
    // [arena_test-expected-small-2].
    let stride = ((cls * 32 + FIB_HEAD + FIB_RZ + 31) / 32) * 32;
    let goal = if cls > 16 { 16 } else { 8 };
    let pages = ((stride * goal + FIB_UNIT - 1) / FIB_UNIT).min(SIZES[SIZES.len() - 1]);
    let rank = SIZES.iter().position(|&s| s >= pages).expect("a covering rank") as u8;
    let units = SIZES[usize::from(rank)];
    let bytes = units * FIB_UNIT;
    let slots = RUN_SLOTS.min(bytes / stride);
    let capacity = (cls * 32) as u32;
    let allowed = |word: usize| -> u64 {
        let n = slots as i64 - (word * 64) as i64;
        if n >= 64 {
            u64::MAX
        } else if n > 0 {
            (1u64 << n) - 1
        } else {
            0
        }
    };
    // [arena_test-expected-small-3] reads the tier from `capacity - 1`, not `capacity`.
    let tier = if (capacity as usize - 1) <= CLASS_SMALL {
        0
    } else if (capacity as usize - 1) < CLASS_MEDIUM {
        1
    } else if (capacity as usize - 1) <= CLASS_LARGE {
        2
    } else if (capacity as usize - 1) <= CLASS_HUGE {
        3
    } else {
        4
    };
    ExpectedSmall {
        rank,
        units,
        stride,
        slots,
        capacity,
        reciprocal: (65536u32 + (stride / 32) as u32 - 1) / (stride / 32) as u32,
        magazine,
        tier,
        vacant: [allowed(0), allowed(1)],
        hint_pages: (bytes + FIB_UNIT - 1) / FIB_UNIT,
    }
}

#[test]
fn new_small_geometry_matches_the_upstream_formulas_for_every_class() {
    // The heart of this unit: all twelve fields `new_small` writes, for every class it accepts, checked
    // against values derived from the C++ text. Written as a sweep because the interesting failures here
    // are boundary shifts - a `>` where [arena_test-new-small-geometry-match-1] has one, a rounding that moves one class - and a handful
    // of spot checks would each sit comfortably inside one region of the table.
    let _s = serialise();
    for cls in 1..=128usize {
        let mut st = ArenaState::new();
        let want = expected_small(cls);
        let r = st.new_small(cls as u8).expect("every real class grants");
        unsafe {
            let (w, at, units) = grant_of(r);
            let run = &mut *r.as_ptr();
            assert_eq!(run.cls as usize, cls, "cls echo for {cls}");
            assert_eq!(run.rank, want.rank, "rank for cls={cls}");
            assert_eq!(units, want.units, "node units for cls={cls}");
            assert_eq!(run.stride as usize, want.stride, "stride for cls={cls}");
            assert_eq!(run.slots as usize, want.slots, "slots for cls={cls}");
            assert_eq!(run.capacity, want.capacity, "capacity for cls={cls}");
            assert_eq!(run.reciprocal, want.reciprocal, "reciprocal for cls={cls}");
            assert_eq!(run.magazine, want.magazine, "magazine for cls={cls}");
            assert_eq!(run.tier, want.tier, "tier for cls={cls}");
            assert_eq!(run.vacant_bits, want.vacant, "vacant bits for cls={cls}");
            // The publish ran for the whole grant, which `new_small`'s [arena_test-new-small-geometry-match-2] call is responsible for.
            for i in at..at + units {
                assert_eq!(
                    (*w).start[i].load(Ordering::Relaxed) as usize,
                    at + 1,
                    "publish cls={cls} page {i}"
                );
            }
            drain_windows(&mut st);
        }
    }
}

#[test]
fn new_small_only_reaches_six_of_the_thirteen_ranks() {
    // Measured from the sweep above and worth pinning separately, because it is the shape of the whole
    // demand side: `new_small` asks for at most 16 slots of one class, which never needs a block wider
    // than 21 units. Ranks 0, 2, 3, 4, 5 and 6 only - rank 1 and everything from 7 up are left for the
    // large/whole paths. A rank change here means the `goal`/`pages` arithmetic moved, which feeds
    // directly into which free blocks the tree gets asked to split.
    let _s = serialise();
    let mut seen: Vec<(u8, usize, usize)> = Vec::new();
    for cls in 1..=128usize {
        let mut st = ArenaState::new();
        let r = st.new_small(cls as u8).expect("grant");
        let rank = unsafe { (*r.as_ptr()).rank };
        let _ = r;
        seen.push((rank, cls, 0));
        unsafe { drain_windows(&mut st) };
    }
    let mut by_rank = std::collections::BTreeMap::<u8, (usize, usize)>::new();
    for &(rank, cls, _) in &seen {
        let e = by_rank.entry(rank).or_insert((cls, cls));
        e.1 = cls;
    }
    let got: Vec<(u8, usize, usize)> = by_rank.iter().map(|(r, &(a, b))| (*r, a, b)).collect();
    assert_eq!(
        got,
        vec![(0, 1, 16), (2, 17, 24), (3, 25, 40), (4, 41, 64), (5, 65, 104), (6, 105, 128)],
        "class ranges per rank: the smallest and largest class landing on each rank"
    );
}

#[test]
fn new_small_seeds_both_vacant_words_from_the_slot_count() {
    // [arena_test-new-small-seeds-both-vac-1]. The two words are `r->allowed(0)` and `r->allowed(1)`, so a class with 22 slots
    // must advertise 22 bits and no more: slot 22 does not exist, and a stray bit there would hand a
    // finder a slot outside the grant.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.new_small(17).expect("class 17 -> 22 slots");
        let run = &*r.as_ptr();
        assert_eq!(run.slots, 22, "setup: 22 slots (3 units of 4096 / 544)");
        assert_eq!(run.vacant_bits, [0x3f_ffff, 0], "22 bits in word 0, word 1 empty");
        // Class 1 is the only class whose second word is set at all: 128 slots fills both words.
        let r1 = st.new_small(1).expect("class 1 -> 128 slots");
        let run1 = &*r1.as_ptr();
        assert_eq!(run1.slots, 128, "setup: 128 slots");
        assert_eq!(run1.vacant_bits, [u64::MAX, u64::MAX], "both words fully vacant");
        // Class 64: exactly 64 slots, i.e. word 0 full and word 1 empty - the boundary where a
        // `<=` in `allowed` would set one bit of word 1.
        let r64 = st.new_small(64).expect("class 64 -> 16 slots");
        assert_eq!((*r64.as_ptr()).vacant_bits, [0xffff, 0], "16 slots -> bits 0..16");
        drain_windows(&mut st);
    }
}

#[test]
fn new_small_advances_the_address_past_the_header_after_sizing_the_extent() {
    // [arena_test-new-small-advances-the-a-1]. `bytes` is the *whole* grant including the header, while `address` moves to the
    // first payload slot. On this profile `FIB_HEAD` is 0 ([arena_test-new-small-advances-the-a-2]: doctor off, redzone
    // off), so the useful half of this test is that the pointer is still inside the grant and that the
    // tier accounting used the full extent rather than the payload remainder.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.new_small(8).expect("class 8 -> rank 0");
        let (w, at, units) = grant_of(r);
        let run = &*r.as_ptr();
        let base = (*w).region.base as usize;
        let want_addr = base + at * FIB_UNIT + FIB_HEAD;
        assert_eq!(run.address as usize, want_addr, "address is the grant start plus the header");
        assert_eq!(units, 1, "setup: one unit");
        // A header-bearing profile would push the address inside the same page; assert containment
        // rather than equality so the test survives a `head` config change.
        assert!(
            (run.address as usize) >= base + at * FIB_UNIT
                && (run.address as usize) < base + (at + units) * FIB_UNIT,
            "the first slot stays inside the grant"
        );
        drain_windows(&mut st);
    }
}

#[test]
fn new_small_tiers_from_capacity_minus_one() {
    // [arena_test-new-small-tiers-from-cap-1]: `r->tier = __fib_tier(r->capacity - 1)`. Class 128 is the one place in the table where
    // this matters - capacity 4096 equals `CLASS_MEDIUM`, so `tier(capacity)` would be 2 while
    // `tier(capacity - 1)` is 1. The sweep checks all 128; this names the boundary case.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.new_small(128).expect("class 128 -> capacity 4096");
        let run = &*r.as_ptr();
        assert_eq!(run.capacity, 4096, "setup: capacity lands exactly on CLASS_MEDIUM");
        assert_eq!(run.tier, 1, "tiered by capacity-1, so still the medium-low tier");
        assert_ne!(crate::runs::tier(4096), run.tier, "tier(capacity) would have disagreed");
        // Class 16 (capacity 512) is the top of tier 0; class 17 (544) starts tier 1.
        let r16 = st.new_small(16).expect("grant");
        assert_eq!((*r16.as_ptr()).tier, 0, "capacity 512 -> tier 0");
        let r17 = st.new_small(17).expect("grant");
        assert_eq!((*r17.as_ptr()).tier, 1, "capacity 544 -> tier 1");
        drain_windows(&mut st);
    }
}

#[test]
fn new_small_credits_tier_bytes_by_the_whole_extent() {
    // [arena_test-new-small-credits-tier-b-1]: `account(tier_bytes[r->tier], tier_bytes[r->tier] + bytes)`. Two things to pin: the
    // counter is the one the run's own tier names, and the amount is `units * FIB_UNIT`, i.e. the full
    // grant rather than the usable payload. A rank-2 grant is 3 pages, so charging `slots * stride`
    // (22 * 544 = 11968) instead of 12288 has to fail here.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        assert_eq!(st.tier_bytes[1].load(Ordering::Relaxed), 0, "fresh arena, nothing charged");
        let r = st.new_small(17).expect("class 17 -> rank 2, tier 1");
        let (w, _at, units) = grant_of(r);
        let bytes = units * FIB_UNIT;
        assert_eq!(bytes, 12288, "setup: 3 units");
        assert_eq!(st.tier_bytes[1].load(Ordering::Relaxed), bytes, "charged to the run's tier");
        assert_eq!(st.tier_bytes[0].load(Ordering::Relaxed), 0, "no other tier moved");
        // `reserve_run` debits `free_pages` by the same extent ([arena_test-new-small-credits-tier-b-2]).
        let free = st.free_pages.load(Ordering::Relaxed);
        let win_pages = (*w).region.bytes / FIB_UNIT;
        assert_eq!(free, win_pages - units, "free_pages = window pages minus this grant's units");
        drain_windows(&mut st);
    }
}

#[test]
fn new_small_publishes_before_it_lists() {
    // [arena_test-new-small-publishes-befo-1]. Upstream's comment at [arena_test-new-small-publishes-befo-1] is the reason: a reader that finds the run through
    // the class list or through `start[]` must see consistent geometry. Both effects are visible after
    // the call, so the order is pinned through the *state*, not through timing: after `new_small`
    // returns, the run is on its class list *and* its span is published. If listing came first and the
    // publish were later skipped or reordered against a `?`, the list would name an unpublished run.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.new_small(41).expect("class 41");
        let (w, at, units) = grant_of(r);
        assert!((*r.as_ptr()).listed, "list_run ran");
        assert_eq!(st.active[41], Some(r), "listed in its own class bucket, not another");
        assert!((*r.as_ptr()).next.is_none(), "first run in the class, so no successor");
        for i in at..at + units {
            assert_eq!((*w).start[i].load(Ordering::Relaxed) as usize, at + 1, "published at {i}");
        }
        // A second run of the same class links behind the first, and both stay published.
        let r2 = st.new_small(41).expect("second class-41 grant");
        assert_eq!(st.active[41], Some(r2), "the newest run heads the list");
        assert_eq!((*r2.as_ptr()).next, Some(r), "the earlier run is its successor");
        assert!((*r2.as_ptr()).prev.is_none(), "head has no predecessor");
        assert_eq!((*r.as_ptr()).prev, Some(r2), "the first run was back-linked by list_run");
        let (w2, at2, u2) = grant_of(r2);
        for i in at2..at2 + u2 {
            assert_eq!(
                (*w2).start[i].load(Ordering::Relaxed) as usize,
                at2 + 1,
                "second run published"
            );
        }
        // The first run's markers survived the second grant.
        assert_eq!(
            (*w).start[at].load(Ordering::Relaxed) as usize,
            at + 1,
            "first run still published"
        );
        drain_windows(&mut st);
    }
}

#[test]
fn new_small_records_one_hint_per_page_of_the_grant() {
    // [arena_test-new-small-records-one-hi-1], inside `if constexpr ( hot_enabled )`, which is true on this profile. Upstream
    // steps `offset` by `__fib_unit` over `bytes`, so a 21-unit grant earns 21 hints, not one. Hint
    // tags are *absolute* virtual pages ([arena_test-new-small-records-one-hi-2]: `tag: page + 1` from `p / FIB_UNIT`), so the
    // expected range runs from the run's own page, not from the window base.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.new_small(128).expect("class 128 -> rank 6, 21 units");
        let (_w, _at, units) = grant_of(r);
        assert_eq!(units, 21, "setup: 21 units");
        let first_page = (*r.as_ptr()).address as usize / FIB_UNIT;
        let mut named = 0usize;
        let mut pages = Vec::new();
        for i in 0..HINT_COUNT {
            let h = st.hints.peek(i);
            if h.run == Some(r) {
                named += 1;
                pages.push(h.tag - 1);
            }
        }
        assert_eq!(named, units, "one hint per page of the grant");
        for &p in &pages {
            assert!(
                p >= first_page && p < first_page + units,
                "hint page {p} outside {first_page}..{}",
                first_page + units
            );
        }
        pages.sort_unstable();
        pages.dedup();
        assert_eq!(pages.len(), units, "each page of the grant landed on its own hint slot");
        assert_eq!(
            pages,
            (first_page..first_page + units).collect::<Vec<_>>(),
            "and they are contiguous"
        );
        drain_windows(&mut st);
    }
}

#[test]
fn new_small_leaves_the_run_unmarked_for_any_other_state() {
    // What `new_small` must *not* do. Upstream initialises exactly the twelve fields at [arena_test-new-small-leaves-the-run-1]
    // and nothing else; the run arrives from `reserve_run`, which value-initialises it ([arena_test-new-small-leaves-the-run-2]).
    // So `used`, `retired`, `dead`, `live`, `parked`, `trim` and the list back-links other than
    // `list_run`'s own must all still be at their grant-time values. A stray write here would make a
    // fresh run look partly consumed to the reclaim paths.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.new_small(3).expect("class 3");
        let run = &*r.as_ptr();
        assert_eq!(run.used, 0, "nothing handed out");
        assert_eq!(run.retired, 0, "nothing retired");
        assert_eq!(run.dead, [0, 0], "no dead slots");
        assert!(run.live.iter().all(|l| l.load(Ordering::Relaxed) == 0), "no live slots");
        assert!(!run.parked, "a fresh small run is not parked");
        assert!(!run.temporal, "no temporal-reuse flag");
        // `Deferred` is value-initialised by `reserve_run`'s `Run::new()`, so every member is at its
        // empty form: no chain link, no base, both epoch pairs zero, no stride.
        assert!(run.deferred.next.is_none(), "not on the deferred list");
        assert!(run.deferred.base.is_null(), "no deferred region");
        assert_eq!(run.deferred.ready, [0, 0], "no ready epoch");
        assert_eq!(run.deferred.retire, [0, 0], "no retire epoch");
        assert_eq!(run.deferred.stride, 0, "no deferred stride");
        assert_eq!(run.stride, 96, "setup: class 3 pitch");
        drain_windows(&mut st);
    }
}

#[cfg_attr(debug_assertions, should_panic(expected = "class 0 has no capacity"))]
#[test]
fn new_small_refuses_class_zero() {
    // Deviation 1. Upstream computes `entries[cls - 1]` ([arena_test-new-small-refuses-class-1]) with `cls` a `u8` that promotes [arena_test-new-small-refuses-class--1]
    // `int`, so 0 reads `entries[-1]`; in Rust the same expression wraps to a huge index instead. Three
    // call sites were checked (`allocate` at [arena_test-new-small-refuses-class-2], `__hint_pop` at [arena_test-new-small-refuses-class-2], `boot` via `hint_class` at [arena_test-new-small-refuses-class--2]
    // [arena_test-new-small-refuses-class-3]/[arena_test-new-small-refuses-class-3]) and none can pass 0, so this arm only bites on misuse. In release the guard returns [arena_test-new-small-refuses-class--3]
    // None without granting, which the assertions below observe.
    let _s = serialise();
    let mut st = ArenaState::new();
    let before = st.window_count;
    assert!(st.new_small(0).is_none(), "class 0 is refused");
    assert_eq!(st.window_count, before, "refused before any grant");
    assert_eq!(st.free_pages.load(Ordering::Relaxed), 0, "no extent was taken");
    for t in &st.tier_bytes {
        assert_eq!(t.load(Ordering::Relaxed), 0, "no tier was charged");
    }
}

#[cfg_attr(debug_assertions, should_panic(expected = "past the 128-entry class table"))]
#[test]
fn new_small_refuses_a_class_past_the_table() {
    // The upper bound. `FIB_CLASSES` is 129 but the table `CLASSES_BY_SIZE` is 128 entries indexed by
    // `cls - 1`, so 129 is out of range even though `129 < FIB_CLASSES` passes `boot`'s loop bound.
    // Checked before the grant, which is what deviation 4's no-leak argument depends on: a class this
    // bad must not consume a window extent.
    let _s = serialise();
    let mut st = ArenaState::new();
    assert!(st.new_small(129).is_none(), "class 129 has no table entry");
    assert_eq!(st.free_pages.load(Ordering::Relaxed), 0, "no extent was taken");
    assert!(st.windows.is_none() || st.active.iter().all(|a| a.is_none()), "no run was created");
    for t in &st.tier_bytes {
        assert_eq!(t.load(Ordering::Relaxed), 0, "no tier was charged");
    }
}

#[test]
fn new_small_grants_the_largest_class_and_stays_in_range() {
    // Deviation 2's measured bound, asserted rather than only argued: the largest `pages` any accepted
    // class asks for is 16, against a clamp of `sizes[max_rank]` = 377 and a 511-entry `RANKS` table.
    // So `RANKS[pages]` cannot land in the table's documented out-of-range tail ([arena_test-new-small-grants-the-lar-1]
    // [arena_test-new-small-grants-the-lar-2], which returns 13 past 377 and would silently select a rank rather than panic).
    let _s = serialise();
    let mut worst_pages = 0usize;
    let mut worst_stride = 0usize;
    for cls in 1..=128usize {
        let want = expected_small(cls);
        worst_pages = worst_pages.max(want.units);
        worst_stride = worst_stride.max(want.stride);
    }
    assert!(
        worst_pages < FIB_UNITS,
        "largest extent {worst_pages} units stays inside the {FIB_UNITS}-page window"
    );
    assert!(worst_stride <= u16::MAX as usize, "largest stride {worst_stride} fits the u16 field");
    let mut st = ArenaState::new();
    unsafe {
        let r = st.new_small(128).expect("the largest class still grants");
        let run = &*r.as_ptr();
        assert_eq!(run.rank, 6, "class 128 -> rank 6");
        assert_eq!(run.slots, 21, "one 4096-byte slot per page of a 21-page grant");
        assert_eq!(run.capacity, 4096, "capacity is cls * 32");
        assert!(run.window.is_some(), "the grant is in a live window");
        drain_windows(&mut st);
    }
}

// --------------------------------------------------------- U4: gaps found by mutate-new-small-sam.py
//
// Three survivors from the first harness run were genuine holes rather than profile equivalences, and
// each is closed below. The two that remain unaddressed (`drop the pages clamp`, `slots ignore the
// cap`) are marked [equiv] in the harness with the measurements that make them equivalent: the largest
// unclamped `pages` any accepted class asks for is 16 against a 377 clamp, and the largest unbounded
// `bytes / stride` is exactly 128, which equals `RUN_SLOTS`, so neither `min` has anything to do.

#[cfg_attr(debug_assertions, should_panic(expected = "run node"))]
#[test]
fn publish_run_refuses_the_nil_node_zero() {
    // Kills `pub: drop node-0 refusal`. Node 0 is the permanent nil sentinel (`FibNode::ZERO` at
    // [arena_test-publish-run-refuses-the-1], start 0 / rank 0), so with only the length test left, a run carrying [arena_test-publish-run-refuses-the--1]
    // node 0 would publish sizes[0] = 1 page at `at = 0` with marker 1. That
    // is a *valid-looking* publish: it would claim a run begins at page 0 when the run begins
    // somewhere else entirely, which is exactly the corruption `release_run` refuses node 0 for at
    // [arena_test-publish-run-refuses-the-2]. [arena_test-publish-run-refuses-the--2]
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        // A grant that does NOT start on page 0, so a node-0 publish has somewhere visible to go wrong.
        let r = st.new_small(1).expect("a class-1 grant");
        let (w, at, _u) = grant_of(r);
        assert!(at > 0, "setup: this grant must not be the window's first page, got {at}");
        let mine = (*w).start[at].load(Ordering::Relaxed);
        let below = (*w).start[0].load(Ordering::Relaxed);
        // SAFETY: live run; only `node` is rewritten, and the run is published nowhere after this.
        (*r.as_ptr()).node = 0;
        ArenaState::publish_run(&mut *r.as_ptr());
        assert_eq!(
            (*w).start[0].load(Ordering::Relaxed),
            below,
            "page 0 was not claimed by node 0"
        );
        assert_eq!(
            (*w).start[at].load(Ordering::Relaxed),
            mine,
            "and the run's own page is untouched"
        );
        drain_windows(&mut st);
    }
}

#[cfg_attr(debug_assertions, should_panic(expected = "run node"))]
#[test]
fn publish_run_refuses_a_node_id_exactly_at_the_table_length() {
    // Kills `pub: node bound off by one`. The table is 1023 entries, so the correct bound is
    // `node_id >= len`; a `>` lets 1023 through into `nodes[1023]`, which is out of bounds. Using
    // `len` rather than a value past it is the only way to tell the two predicates apart: 9999 is
    // refused by both.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let len = crate::topology::TOPOLOGY.nodes.len();
        assert_eq!(len, 1023, "setup: NODE_COUNT");
        let (r, w, at) = publish_sabotage(&mut st, 4, len as u16);
        let before = (*w).start[at].load(Ordering::Relaxed);
        // The correct bound returns; a `>` bound would index past the slice and panic, which libtest
        // reports as a failure of *this* test rather than of the assertion below.
        ArenaState::publish_run(&mut *r.as_ptr());
        assert_eq!((*w).start[at].load(Ordering::Relaxed), before, "nothing was written");
        drain_windows(&mut st);
    }
}

#[cfg_attr(debug_assertions, should_panic(expected = "outside the sizes table"))]
#[test]
fn publish_run_refuses_a_rank_exactly_at_the_sizes_length() {
    // Kills `pub: rank bound off by one`. `sizes` is 16 long while only 13 entries are real ranks
    // ([arena_test-publish-run-refuses-a-ra-2]), so the guard must be `rank >= 16`, not `rank > 16`. Rank 16 is the
    // first index that does not exist, and it is the one case that separates the two.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let (r, w, at) = publish_sabotage(&mut st, crate::topology::TOPOLOGY.sizes.len() as u8, 1);
        let before = (*w).start[at].load(Ordering::Relaxed);
        ArenaState::publish_run(&mut *r.as_ptr());
        assert_eq!((*w).start[at].load(Ordering::Relaxed), before, "the run stayed unpublished");
        drain_windows(&mut st);
    }
}

#[test]
fn new_small_tier_bytes_accumulate_across_grants() {
    // Kills `small: overwrite not add`. Upstream passes the *sum* to `account` ([arena_test-new-small-tier-bytes-acc-1]:
    // `account(tier_bytes[r->tier], tier_bytes[r->tier] + bytes)`), and `account` is a store, not an
    // add (`arena.rs` `account_stores_the_value_it_is_given`). So a single grant cannot tell
    // `charged + bytes` from a bare `bytes`: on a fresh arena `charged` is 0 and both give the same
    // number. The second grant is what makes the two disagree, and it has to land on the *same* tier
    // or the comparison is about different counters.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        // cls 17 and cls 18 both tier 1 and both rank 2, i.e. 3 units / 12288 bytes each (measured).
        let a = st.new_small(17).expect("class 17");
        let (aw, _aat, aunits) = grant_of(a);
        let one = aunits * FIB_UNIT;
        assert_eq!(one, 12288, "setup: 3 units");
        assert_eq!(st.tier_bytes[1].load(Ordering::Relaxed), one, "first grant credited");
        let b = st.new_small(18).expect("class 18");
        let (_bw, _bat, bunits) = grant_of(b);
        assert_eq!(bunits, aunits, "setup: both grants are the same width, so both land on tier 1");
        assert_eq!(
            st.tier_bytes[1].load(Ordering::Relaxed),
            one + bunits * FIB_UNIT,
            "the second grant adds to the balance; an overwrite would leave one grant's worth"
        );
        assert!((*aw).region.base as usize != 0, "setup: first window still mapped");
        drain_windows(&mut st);
    }
}

#[test]
fn publish_run_window_arm_cannot_be_inverted() {
    // Kills the `pub: drop window refusal` mutant class. The arm's *refusal* half is pinned by
    // `publish_run_refuses_a_run_with_no_window`; what was unpinned was that the arm must not also
    // refuse a run that *does* have a window, since `let ... else` is the only unwrap in the function
    // and a guard that always fires would make publish_run a silent no-op. The harness could not
    // express "always refuse" as a one-line edit that compiles, so it is pinned here instead: a real
    // grant publishes, which is the same statement seen from the other side.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.reserve_run(3).expect("a rank-3 grant");
        let (w, at, units) = grant_of(r);
        assert_eq!(units, 5, "setup: rank 3 spans 5 units");
        assert!((*r.as_ptr()).window.is_some(), "setup: a granted run always has a window");
        ArenaState::publish_run(&mut *r.as_ptr());
        for i in at..at + units {
            assert_eq!(
                (*w).start[i].load(Ordering::Relaxed) as usize,
                at + 1,
                "the arm let a windowed run through at page {i}"
            );
        }
        drain_windows(&mut st);
    }
}

// ====================================================================== whole (U5)
//
// `whole` ([arena_test-publish-run-window-arm-c-1]) grants a rank as a single-slot run. Expected values below come from
// two independent sources, per the U4 discipline: the C++ formulas re-implemented in `whole_oracle`
// (tier boundaries 512/4096/32768/262144, `bytes = sizes[rank] * __fib_unit`, `__fib_diagnostic` = 0 in
// this profile), and a measurement probe over all 13 ranks that was removed before landing. Both agree.

/// How many hint slots in the table currently name `r`. `whole` must write exactly one (at the base
/// page), where `new_small` writes one per page of its extent, so this count is the discriminator.
unsafe fn hint_slots_naming(st: &ArenaState, r: *const Run) -> usize {
    let table = &st.hints;
    (0..HINT_COUNT)
        .filter(|&i| table.peek(i).run.map(|p| p.as_ptr()) == Some(r as *mut Run))
        .count()
}

/// The grant `whole` handed back: its window, page, and the run, re-derived from the returned pointer
/// rather than from a run handle (`whole` returns a `Chunk`, not a run).
unsafe fn whole_grant(st: &ArenaState, c: &Chunk) -> (*mut Window, usize, *mut Run) {
    let mut wp = st.windows;
    unsafe {
        while let Some(mut wpp) = wp {
            let w = wpp.as_mut();
            let base = w.region.base as usize;
            if (c.ptr as usize) >= base && (c.ptr as usize) < base + FIB_UNITS * FIB_UNIT {
                let at = ((c.ptr as usize) - base) / FIB_UNIT;
                return (w as *mut Window, at, core::ptr::addr_of_mut!(w.runs[at]));
            }
            wp = w.next;
        }
    }
    panic!("whole returned a pointer into no tracked window");
}

#[test]
fn whole_grants_the_requested_rank_for_every_rank() {
    // Kills `wh: units/sizes read the wrong table`. Upstream takes `bytes` from `sizes[rank]` for the
    // *requested* rank ([arena_test-whole-grants-the-request-1]) and returns `r->capacity` ([arena_test-whole-grants-the-request-1]). Across all 13 ranks the returned
    // length must equal the oracle's `sizes[rank] * __fib_unit`, which is the whole Fibonacci extent
    // table exercised against an independent transcription, not against the Rust port.
    let _s = serialise();
    let sizes = &crate::topology::TOPOLOGY.sizes[..];
    for rank in 0..RANK_COUNT as u8 {
        let mut st = ArenaState::new();
        // size arg is deliberately constant and far from every extent, so a `tier`-from-extent or a
        // `bytes`-from-size mutant cannot hide behind a coincidental match.
        let c = st.whole(rank, 700_000);
        unsafe {
            assert!(!c.ptr.is_null(), "rank {rank} must grant");
            let oracle_bytes = usize::from(sizes[usize::from(rank)]) * FIB_UNIT;
            assert_eq!(c.len, oracle_bytes, "rank {rank}: len is the Fibonacci extent in bytes");
            let (_w, _at, rp) = whole_grant(&st, &c);
            assert_eq!(
                (*rp).capacity as usize,
                oracle_bytes,
                "rank {rank}: capacity == bytes (diagnostic 0)"
            );
            assert_eq!(
                (*rp).rank,
                rank,
                "[c164] keeps the requested rank, which is what makes sizes[rank] the true extent"
            );
            drain_windows(&mut st);
        }
    }
}

#[test]
fn whole_marks_the_run_a_single_slot() {
    // [arena_test-whole-marks-the-run-a-si-1] `r->slots = 1`. A whole grant is one slot covering the extent, which is why slot 0 is the
    // only address that resolves. Kills a dropped or wrong-valued `slots = 1`.
    let _s = serialise();
    let mut st = ArenaState::new();
    let c = st.whole(3, 700_000);
    unsafe {
        let (_w, _at, rp) = whole_grant(&st, &c);
        assert_eq!((*rp).slots, 1, "[c165] one slot");
        assert_eq!((*rp).index(c.ptr as *const u8), 0, "the grant address is slot 0");
        drain_windows(&mut st);
    }
}

#[test]
fn whole_tiers_from_the_size_argument_not_the_extent() {
    // [arena_test-whole-tiers-from-the-siz-1] `r->tier = __fib_tier(size)`. The tier comes from the caller's requested size, not the
    // granted extent. rank 0 spans 4096 bytes; `tier(4096)` is 2 but `tier(512)` is 0. So size=512 on a
    // 4096-byte extent must yield tier 0. The reverse pairing (size 700000 -> tier 4 on the same
    // 4096-byte extent) rules out "tier is always the extent's".
    let _s = serialise();
    let mut st = ArenaState::new();
    let c = st.whole(0, 512);
    unsafe {
        let (_w, _at, rp) = whole_grant(&st, &c);
        assert_eq!((*rp).capacity as usize, 4096, "setup: rank 0 spans one unit");
        assert_eq!((*rp).tier, 0, "tier(512)=0, from the argument");
        drain_windows(&mut st);
    }
    let mut st = ArenaState::new();
    let c = st.whole(0, 700_000);
    unsafe {
        let (_w, _at, rp) = whole_grant(&st, &c);
        assert_eq!((*rp).capacity as usize, 4096, "setup: same extent");
        assert_eq!(
            (*rp).tier,
            4,
            "tier(700000)=4: the extent is unchanged, only the argument moved"
        );
        drain_windows(&mut st);
    }
}

#[test]
fn whole_credits_tier_bytes_by_the_extent_not_the_size() {
    // [arena_test-whole-credits-tier-bytes-1] credits `bytes` (the Fibonacci extent) to `tier_bytes[tier]`, not the requested `size`.
    // rank 3 spans 5 units = 20480 bytes; with size=700000 the two disagree by a factor of 34, so this
    // kills a `credit size instead of bytes` mutant. The credit lands on the tier the size selected.
    let _s = serialise();
    let mut st = ArenaState::new();
    let c = st.whole(3, 700_000);
    unsafe {
        assert_eq!(c.len, 20480, "setup: 5 units");
        assert_eq!(
            st.tier_bytes[4].load(Ordering::Relaxed),
            20480,
            "credited the extent, to the size's tier"
        );
        for (i, tb) in st.tier_bytes.iter().enumerate() {
            if i != 4 {
                assert_eq!(tb.load(Ordering::Relaxed), 0, "tier {i} untouched");
            }
        }
        drain_windows(&mut st);
    }
}

#[test]
fn whole_tier_bytes_accumulate_across_grants() {
    // Kills "overwrite instead of add". `account` is a store, so one grant cannot distinguish
    // `charged + bytes` from `bytes`; the second grant onto the same tier can. Both use size=400000
    // (tier 4) with the same rank, so both credit the same counter.
    let _s = serialise();
    let mut st = ArenaState::new();
    let a = st.whole(4, 400_000); // 8 units = 32768
    let first = a.len;
    let b = st.whole(4, 400_000);
    unsafe {
        assert_eq!(first, 32768, "setup: rank 4 is 8 units");
        assert_eq!(b.len, first, "setup: same extent");
        assert_eq!(st.tier_bytes[4].load(Ordering::Relaxed), first + b.len, "two grants add");
        drain_windows(&mut st);
    }
}

#[test]
fn whole_marks_slot_zero_live_and_counts_used() {
    // [arena_test-whole-marks-slot-zero-li-1]: `set(0, true)` stores the liveness byte and `used = 1`. The window's
    // `live_objects` bump is gated on `trim` ([arena_test-whole-marks-slot-zero-li-2]), which these layouts do not set, so the
    // byte store is the observable half that does not depend on trim, and `used` is the direct read.
    let _s = serialise();
    let mut st = ArenaState::new();
    let c = st.whole(5, 700_000);
    unsafe {
        let (_w, _at, rp) = whole_grant(&st, &c);
        assert!((*rp).has(0), "[c166] slot 0 is live");
        assert_eq!((*rp).used, 1, "[c167] one live unit");
        assert_eq!((*rp).retired, 0, "nothing retired on a fresh grant");
        drain_windows(&mut st);
    }
}

#[test]
fn whole_publishes_the_extent_via_publish_run() {
    // [arena_test-whole-publishes-the-exte-1] calls `publish_run`, which seeds `start[at..at+units]` with `at + 1`. rank 9 spans 89
    // units, so this checks a wide span, not a single page: every page of the grant must carry the
    // run's start marker, and the page just past it must not.
    let _s = serialise();
    let mut st = ArenaState::new();
    let c = st.whole(9, 700_000);
    unsafe {
        let (w, at, _rp) = whole_grant(&st, &c);
        let units = c.len / FIB_UNIT;
        assert_eq!(units, 89, "setup: sizes[9]=89");
        for i in at..at + units {
            assert_eq!(
                (*w).start[i].load(Ordering::Relaxed) as usize,
                at + 1,
                "page {i} published at start {at}"
            );
        }
        assert_eq!(
            (*w).start[at + units].load(Ordering::Relaxed) as usize,
            0,
            "the page past the extent is not the run"
        );
        drain_windows(&mut st);
    }
}

#[test]
fn whole_arms_hot_with_the_grant_and_one_hint() {
    // [arena_test-whole-arms-hot-with-the-1]: hot becomes `{ address, r, 0, false }` and a single hint is written at the base [arena_test-whole-arms-hot-with-the--1]
    // page. Distinct from `new_small`, which writes one hint per page of the extent, so the count of
    // table slots naming this run must be exactly 1. Kills a whole-vs-small hint-density confusion and
    // a wrong hot.slot/hot.available.
    let _s = serialise();
    let mut st = ArenaState::new();
    let c = st.whole(10, 700_000); // 144 units
    unsafe {
        let (_w, _at, rp) = whole_grant(&st, &c);
        assert_eq!(st.hot.ptr, c.ptr, "hot.ptr is the grant address");
        assert_eq!(st.hot.run.map(|p| p.as_ptr()), Some(rp), "hot.run is the granted run");
        assert_eq!(st.hot.slot, 0, "hot.slot = 0 (whole grant)");
        assert!(!st.hot.available, "the new hot slot is not armed");
        assert_eq!(
            hint_slots_naming(&st, rp),
            1,
            "exactly one hint, unlike new_small's one-per-page"
        );
        drain_windows(&mut st);
    }
}

#[test]
fn whole_flushes_a_prior_hot_owner_before_adopting() {
    // Exercises the `if (hot.available) spill_hot()` arm ([arena_test-whole-flushes-a-prior-ho-1]). Without it the prior owner's cached
    // slot is silently dropped. Mirrors the take_parked flush test's construction.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let rb = st.reserve_run(6).expect("a grant to be the prior hot owner");
        let (_wb, _atb, _u) = grant_of(rb);
        (*rb.as_ptr()).magazine = 0;
        (*rb.as_ptr()).cls = 1;
        (*rb.as_ptr()).used = 3;
        (*rb.as_ptr()).listed = true;
        (*rb.as_ptr()).trim = false;
        st.hot = HotSlot { ptr: (*rb.as_ptr()).address, run: Some(rb), slot: 2, available: true };
        assert!(st.recent[0].empty(), "setup: magazine 0 empty");
        let _ = st.whole(6, 700_000);
        assert!(!st.recent[0].empty(), "the prior owner's slot 2 was spilled into magazine 0");
        assert!(!st.hot.available, "the new hot slot is not armed");
        assert_ne!(st.hot.run, Some(rb), "hot no longer names the flushed owner");
        drain_windows(&mut st);
    }
}

#[test]
fn whole_flushes_only_an_available_hot_owner() {
    // The other half of [arena_test-whole-flushes-only-an-av-1]. A hot slot whose `available` is false holds a run but no outstanding
    // hand: nothing was taken from it, so there is nothing to spill back. Flushing unconditionally would
    // push a slot nobody owns into its magazine, which the empty-magazine assertion below catches.
    //
    // The prior owner is a standalone boxed run, deliberately not an arena grant: measured, `whole`'s
    // own `reserve_run` recycles a just-handed-out run object, so using `reserve_run` for the prior owner
    // can make the "old owner" and "the new grant" the same allocation, which erases the `used`/magazine
    // distinction the test depends on (rank 7 and 8 both did this; rank 6 happened not to).
    let _s = serialise();
    let mut st = ArenaState::new();
    let runs = boxed_runs(1);
    let rb = runs[0];
    unsafe {
        (*rb).magazine = 0;
        (*rb).cls = 1;
        (*rb).used = 3;
        (*rb).listed = true;
        st.hot = HotSlot {
            ptr: (*rb).address,
            run: Some(NonNull::from(&mut *rb)),
            slot: 2,
            available: false,
        };
        assert!(st.recent[0].empty(), "setup: magazine 0 starts empty");
        let c = st.whole(7, 700_000);
        assert!(!c.ptr.is_null(), "setup: the grant succeeded");
        assert_ne!(c.ptr, (*rb).address, "setup: the grant is a different allocation");
        assert!(st.recent[0].empty(), "a not-available hot slot was not spilled into magazine 0");
        assert_eq!((*rb).used, 3, "and the old owner's used count is untouched");
        assert_ne!(
            st.hot.run,
            Some(NonNull::from(&mut *rb)),
            "hot no longer names the untouched owner"
        );
        assert!(!st.hot.available, "the new hot slot is not armed");
        let (_w, _at, rp) = whole_grant(&st, &c);
        assert_eq!(st.hot.run.map(|p| p.as_ptr()), Some(rp), "hot names the grant");
        // Detach hot from the arena before draining, so no release path reaches the boxed run.
        st.hot = HotSlot::default();
        drain_windows(&mut st);
        free_runs(&runs);
    }
}

#[test]
fn whole_hints_the_base_page_of_the_grant() {
    // [arena_test-whole-hints-the-base-pag-1] writes one hint at `r->address`. Counting the table slots that name the run (as
    // whole_arms_hot_with_the_grant_and_one_hint does) pins the *density* but is blind to *where*: a hint
    // written one page off still names the same run and still counts as one. The tag is the discriminating
    // field, because `remember_hint` stores `page + 1` for the page it was handed ([arena_test-whole-hints-the-base-pag-2]).
    let _s = serialise();
    let mut st = ArenaState::new();
    let c = st.whole(10, 700_000); // 144 units, so an off-by-one page is well inside the extent
    unsafe {
        let (_w, _at, rp) = whole_grant(&st, &c);
        assert_eq!(c.len, 144 * FIB_UNIT, "setup: rank 10 spans 144 units");
        let page = (c.ptr as usize) / FIB_UNIT;
        let h = st.hints.peek(hint_index(page) as usize);
        assert_eq!(h.tag, page + 1, "the hint's tag names the grant's base page");
        assert_eq!(h.run.map(|p| p.as_ptr()), Some(rp), "and names the granted run");
        // No other page of the extent carries a hint for this run, which is the whole-vs-small split
        // stated as a position rather than a count. Measured first: the table is 256 slots against 512
        // pages per window, so `hint_index` is NOT injective over a window - page p and page p+256 share a
        // slot (probe: 256 distinct slots for 512 pages, max 2 pages per slot, hint_index(5) ==
        // hint_index(261)). That is why the loop checks the *tag* before the run: a colliding page's hint
        // carries that page's own tag, so only an entry actually written for this run can match.
        for off in FIB_UNIT..c.len {
            let p = (c.ptr as usize + off) / FIB_UNIT;
            let h = st.hints.peek(hint_index(p) as usize);
            if h.tag == p + 1 {
                assert_ne!(
                    h.run.map(|q| q.as_ptr()),
                    Some(rp),
                    "page offset {off} should not be hinted"
                );
            }
        }
        drain_windows(&mut st);
    }
}

#[test]
fn whole_prefers_a_parked_run_over_a_fresh_grant() {
    // [arena_test-whole-prefers-a-parked-r-1]: a parked run of the rank is handed to `take_parked` and no new run is reserved. The
    // tell is the capacity: `park_a_grant` stores a sentinel capacity, and a parked short-circuit
    // returns *that*, whereas falling through to `reserve_run` would return `sizes[rank] * FIB_UNIT`.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let sentinel = 0x1234u32;
        let (r, _w, _at) = park_a_grant(&mut st, 4, sentinel);
        assert_eq!(
            st.parked[4].map(|p| p.as_ptr()),
            Some(r.as_ptr()),
            "setup: run parked at rank 4"
        );
        let before = st.window_count;
        let c = st.whole(4, 700_000);
        assert_eq!(
            c.len,
            usize::try_from(sentinel).unwrap(),
            "returned the parked run's stored capacity"
        );
        assert_eq!(c.ptr, (*r.as_ptr()).address, "returned the parked run's address");
        assert!(st.parked[4].is_none(), "the parked list was popped");
        assert_eq!(st.parked_count[4], 0, "the parked count was debited");
        assert_eq!(st.window_count, before, "no fresh window was mapped for a parked hit");
        assert_eq!(st.hot.run.map(|p| p.as_ptr()), Some(r.as_ptr()), "hot adopted the parked run");
        assert!(!(*r.as_ptr()).parked, "the run is no longer flagged parked");
        drain_windows(&mut st);
    }
}

#[test]
#[cfg_attr(
    debug_assertions,
    should_panic(expected = "outside the 13-entry parked and sizes tables")
)]
fn whole_refuses_a_rank_past_the_tables() {
    // Deviation 1: `rank >= RANK_COUNT` is refused with an empty chunk, where the C++ would index
    // `parked` out of bounds. The argument is RANK_COUNT itself, not a far-out value, because `sizes` is
    // 16 wide while `parked` and `parked_count` are RANK_COUNT = 13 wide: only the exact off-by-one
    // boundary distinguishes "bounded by the parked tables" from "bounded by sizes", and a widened guard
    // would read `parked[13]` and abort with a different message. Debug builds take the debug_assert path
    // (the loud half); the assertions below are the release half.
    let _s = serialise();
    let mut st = ArenaState::new();
    // The boundary from the inside first: the highest legal rank must still grant, so the guard is not
    // simply too tight. 12 is RANK_COUNT - 1.
    let last = st.whole((RANK_COUNT - 1) as u8, 700_000);
    unsafe {
        assert!(!last.ptr.is_null(), "rank {} is legal and must grant", RANK_COUNT - 1);
        // Measured, not derived: RANK_COUNT is 12 + 1 and `sizes` is a 16-entry Fibonacci table whose
        // entry 12 is 377 units. The table keeps going (610, 987, 1597) past the rank `whole` accepts, so
        // the largest *reachable* whole-grant extent is 377 * 4096, not 1597 * 4096.
        assert_eq!(RANK_COUNT, 13, "the guard boundary is a measured constant, not a guess");
        assert_eq!(crate::topology::TOPOLOGY.sizes[RANK_COUNT - 1], 377, "sizes[12] = 377 units");
        assert_eq!(
            crate::topology::TOPOLOGY.sizes.len(),
            16,
            "and sizes runs three entries further"
        );
        assert_eq!(last.len, 377 * FIB_UNIT, "rank 12 grants 377 units");
        drain_windows(&mut st);
    }
    let c = st.whole(RANK_COUNT as u8, 4096);
    assert_eq!(c.ptr, core::ptr::null_mut(), "an out-of-range rank grants nothing");
    assert_eq!(c.len, 0);
    assert_eq!(st.window_count, 0, "and reserves nothing");
    assert_eq!(st.hot.run, None, "and does not arm hot");
    assert_eq!(st.mapped_bytes.load(Ordering::Relaxed), 0, "nothing was backed");
}

#[test]
fn whole_credits_tier_zero_when_the_size_is_small() {
    // The other half of the tier-from-argument split: with size = 1 the tier is 0, so the credit has to
    // land in `tier_bytes[0]` even though the granted extent is still the rank's full 8 units. Pairs
    // with `whole_credits_tier_bytes_by_the_extent_not_the_size`, which uses tier 4, so together they
    // rule out a hardcoded or always-high tier index.
    let _s = serialise();
    let mut st = ArenaState::new();
    let c = st.whole(4, 1);
    unsafe {
        assert_eq!(c.len, 8 * FIB_UNIT, "setup: rank 4 is 8 units regardless of size");
        let (_w, _at, rp) = whole_grant(&st, &c);
        assert_eq!((*rp).tier, 0, "tier(1) = 0");
        assert_eq!(st.tier_bytes[0].load(Ordering::Relaxed), 8 * FIB_UNIT, "credited the low tier");
        for (i, tb) in st.tier_bytes.iter().enumerate() {
            if i != 0 {
                assert_eq!(tb.load(Ordering::Relaxed), 0, "tier {i} untouched");
            }
        }
        drain_windows(&mut st);
    }
}

// ---------------------------------------------------------------------------
// U5 `bin` ([arena_test-whole-credits-tier-zero-1]), the C++ `static unsigned bin(usize)`. [arena_test-whole-credits-tier-zero--1]
//
// The header's own body is one call to `micron::log2_floor`, which is itself `bit_width(x) - 1`, so the
// interesting properties are all at the edges: zero, exact powers of two, and whether the width of the
// argument is 64 bits or 32. The middle of the range is uninteresting, which is why these tests are
// boundary tests and one exhaustive sweep rather than a table of arbitrary sizes.
// ---------------------------------------------------------------------------

/// `bin(0)` is the whole deviation. C++ `log2_floor(0)` is `bit_width(0) - 1` = `0 - 1` = `-1` as `int`,
/// converted to `unsigned`, i.e. `u32::MAX`. The natural Rust spelling (`ilog2`) panics here, so this test
/// is what stops a "simplifying" rewrite of the body from changing a defined value into an abort.
#[test]
fn bin_zero_is_the_unsigned_wrap_not_a_panic_or_a_clamp() {
    assert_eq!(ArenaState::bin(0), u32::MAX, "log2_floor(0) is bit_width(0) - 1 = -1 as unsigned");
    // Not clamped to a usable bin, and not the sentinel `usize::MAX` either: the C++ type is `unsigned`.
    assert_ne!(ArenaState::bin(0), 0, "clamping zero to bin 0 would silently answer a bad request");
    assert_eq!(
        ArenaState::bin(0),
        u32::MAX,
        "the return is 32-bit, so zero must not widen to usize::MAX"
    );
}

/// One is `2^0`, so bin 0. This is the low anchor for the whole ladder and the case that separates
/// `bit_width(x) - 1` from `bit_width(x)`, which would give 1.
#[test]
fn bin_one_is_zero() {
    assert_eq!(ArenaState::bin(1), 0);
}

/// Exact powers of two are the identity `bin(2^k) == k`, for every `k` a 64-bit size can hold. Sweeping
/// all 64 rather than sampling: a mutation that narrowed the argument to `u32` (`.bit_width()` on
/// `size as u32`) agrees for `k < 32` and is wrong for every `k >= 32`, so only the full sweep catches it.
#[test]
fn bin_exact_powers_of_two_hit_their_own_exponent() {
    for k in 0..64usize {
        let size = 1usize << k;
        assert_eq!(ArenaState::bin(size) as usize, k, "bin(2^{k})");
    }
}

/// The floor half: one below a power of two belongs to the previous bin. Together with the powers test
/// this pins `bin` on both sides of every boundary, which is what rules out a `ceil` or a round-to-nearest
/// substitution. `2^k - 1` for `k = 0` would underflow, so the sweep starts at 1.
#[test]
fn bin_one_below_a_power_falls_to_the_previous_bin() {
    for k in 1..64usize {
        let size = (1usize << k) - 1;
        assert_eq!(ArenaState::bin(size) as usize, k - 1, "bin(2^{k} - 1)");
    }
}

/// The defining inequality, checked exhaustively over the low range and at every power boundary above it:
/// `2^bin(n) <= n < 2^(bin(n)+1)` for all nonzero `n`. This is the property `direct_cache`'s sizing
/// argument relies on, and it catches any single-step off-by-one in either direction on its own, without
/// needing the reader to know what `bin` is supposed to return.
#[test]
fn bin_is_the_floor_of_log2_over_a_dense_sweep() {
    for n in 1..=65_536usize {
        let b = ArenaState::bin(n);
        assert!(1usize << (b as usize) <= n, "bin({n}) = {b} but 2^{b} > {n}");
        assert!(
            n < (1usize << ((b as usize) + 1)),
            "bin({n}) = {b} but {n} >= 2^{}",
            (b as usize) + 1
        );
    }
    // And the same at the top of the range, where a 32-bit intermediate would have failed already. The
    // upper bound is only checked while `b + 1 < 64`, because `1usize << 64` overflows: the statement
    // `n < 2^64` is unprovable inside Rust for a 64-bit `n` and vacuous for every `n`, so the only
    // measurable claim at `b = 63` is the lower bound.
    //
    // Neighbours are built with usize arithmetic, not `((1 << k) as isize + d) as usize`. That form
    // panics: at k = 63 the cast gives `isize::MIN`, and `isize::MIN - 1` is an add-with-overflow abort
    // in a debug build, which is a bug in the test rather than in `bin`.
    for k in 32..64usize {
        let pow = 1usize << k;
        // `pow - 1` is exact for k >= 1; `pow + 1` can only overflow at usize::MAX, which k < 64 excludes.
        for &n in &[pow - 1, pow, pow + 1] {
            let b = ArenaState::bin(n);
            assert!(1usize << (b as usize) <= n, "bin({n}) = {b} too high near 2^{k}");
            if (b as usize) + 1 < 64 {
                assert!(n < (1usize << ((b as usize) + 1)), "bin({n}) = {b} too low near 2^{k}");
            } else {
                assert_eq!(b, 63, "only the top bin may skip the upper bound");
            }
        }
    }
}

/// `dedicated` ([arena_test-bin-is-the-floor-of-log2-1]) uses the value as an array index and [arena_test-bin-is-the-floor-of-log2-1] scales a step by `1 << index`, so a
/// non-monotonic bin would let a larger request pick a smaller bucket than a smaller one. Two walks,
/// each restarting from its own low anchor: a dense one where a boundary can only be crossed by
/// incrementing, and a boundary one that visits `2^k - 1, 2^k, 2^k + 1` in increasing order.
#[test]
fn bin_never_decreases_over_a_dense_sweep() {
    // Zero is excluded by design: `bin(0)` is `u32::MAX`, which is deliberately larger than every real
    // bin. Including it would assert a falsehood about the deviation tested above.
    let mut prev = ArenaState::bin(1);
    for n in 2..=65_536usize {
        let cur = ArenaState::bin(n);
        assert!(cur >= prev, "bin({n}) = {cur} after bin({}) = {prev}", n - 1);
        prev = cur;
    }
}

/// The boundary walk over `2^k - 1, 2^k, 2^k + 1` for every k, visiting sizes strictly in increasing
/// order. The raw triple is *not* already ascending across k: `2^k + 1` and `2^(k+1) - 1` coincide at
/// k = 1, where both are 3, so the sequence repeats a value. That is harmless for a function (equal
/// input must give equal output) but it is not a strict increase, so the sizes are collected, sorted,
/// and deduplicated first and the walk asserts both properties explicitly. Built in usize so k = 63 is
/// reachable without a signed-overflow abort.
#[test]
fn bin_never_decreases_across_power_boundaries() {
    let mut sizes: Vec<usize> =
        (1..64usize).flat_map(|k| [1usize << k, (1usize << k) + 1]).collect();
    // `2^k - 1` for k >= 1, added separately so the k = 1 case (which is 1) stays in range.
    sizes.extend((1..64usize).map(|k| (1usize << k) - 1));
    sizes.sort_unstable();
    sizes.dedup();
    assert_eq!(sizes.first(), Some(&1), "walk starts at the lowest nonzero size");
    assert_eq!(sizes.last(), Some(&((1usize << 63) + 1)), "walk reaches the top bin");

    let mut prev = ArenaState::bin(sizes[0]);
    for &n in &sizes[1..] {
        let cur = ArenaState::bin(n);
        assert!(cur >= prev, "bin({n}) = {cur} after a smaller size mapped to {prev}");
        prev = cur;
    }
    assert_eq!(prev, 63, "walk must actually reach the top bin");
}

/// The in-bounds property that makes the value usable as an index at all: every nonzero size maps inside
/// `direct_cache`, whose length is `DIRECT_CACHE_BINS` ([arena_test-bin-never-decreases-acro-1]). Checked over the low range, over
/// every power of two, and at `usize::MAX`. Zero is deliberately excluded - it is the one input whose
/// `bin` is out of bounds, which is deviation 1 in the doc and tested above.
#[test]
fn bin_of_every_nonzero_size_indexes_direct_cache() {
    for n in 1..=70_000usize {
        assert!(
            (ArenaState::bin(n) as usize) < DIRECT_CACHE_BINS,
            "bin({n}) = {} is past {DIRECT_CACHE_BINS} bins",
            ArenaState::bin(n)
        );
    }
    for k in 0..64usize {
        let n = 1usize << k;
        assert!((ArenaState::bin(n) as usize) < DIRECT_CACHE_BINS, "bin(2^{k}) out of bounds");
    }
    assert!(
        (ArenaState::bin(usize::MAX) as usize) < DIRECT_CACHE_BINS,
        "bin(usize::MAX) out of bounds"
    );
    // Highest bin any real size can reach is 63, exactly one below the table width.
    assert_eq!(ArenaState::bin(usize::MAX), (DIRECT_CACHE_BINS - 1) as u32);
}

/// `dedicated` is only reached for `n > FIB_DIRECT_LIMIT` ([arena_test-bin-of-every-nonzero-siz-1]), so the bins `direct_cache` is actually
/// consulted through are a narrow band with a floor. Pinning the floor catches a mutation that biases the
/// result downward, which the general boundary tests would still pass.
#[test]
fn bin_of_sizes_that_reach_dedicated_starts_at_the_direct_limit_exponent() {
    let floor = ArenaState::bin(crate::config::FIB_DIRECT_LIMIT + 1);
    assert_eq!(floor, 18, "the first size routed to dedicated is one past 2^18");
    assert_eq!(
        ArenaState::bin(crate::config::FIB_DIRECT_LIMIT),
        18,
        "the limit itself, if ever passed"
    );
    for n in [crate::config::FIB_DIRECT_LIMIT + 1, 1 << 20, 1 << 24, 1 << 32, 1 << 48, usize::MAX] {
        let b = ArenaState::bin(n);
        assert!(b >= floor, "bin({n}) = {b} is below the dedicated floor {floor}");
        assert!((b as usize) < DIRECT_CACHE_BINS, "bin({n}) = {b} out of bounds");
    }
}

/// The body is the C++ identity over `bit_width`, and `bit_width` is available on the same target the rest
/// of the file uses. Cross-checked against `ilog2` for every nonzero input in a dense range, so the test
/// fails if the chosen spelling drifts from the documented equivalence rather than from the C++.
#[test]
fn bin_matches_ilog2_for_every_nonzero_size() {
    for n in 1..=65_536usize {
        assert_eq!(ArenaState::bin(n), n.ilog2(), "bin({n}) vs ilog2");
    }
    for k in 0..64usize {
        let pow = 1usize << k;
        for n in [pow, pow.wrapping_add(1)] {
            if n != 0 && n >= pow {
                assert_eq!(ArenaState::bin(n), n.ilog2(), "bin({n}) vs ilog2 near 2^{k}");
            }
        }
    }
}

/// `bin` is declared `const fn`, which is only true if the body is. Using it in array-length and `static`
/// position proves it at compile time; a rewrite to `checked_ilog2(..).unwrap_or(..)` is const-callable
/// only behind a feature gate, so this test is the guard on the spelling chosen for deviation 1.
#[test]
fn bin_is_const_callable() {
    static POWERS: [u32; 8] = [
        ArenaState::bin(1),
        ArenaState::bin(2),
        ArenaState::bin(4),
        ArenaState::bin(8),
        ArenaState::bin(16),
        ArenaState::bin(32),
        ArenaState::bin(64),
        ArenaState::bin(128),
    ];
    const ZERO: u32 = ArenaState::bin(0);
    assert_eq!(POWERS, [0, 1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(ZERO, u32::MAX);
    const _: [u8; ArenaState::bin(1024) as usize + 1] = [0; 11];
}

// ---------------------------------------------------------------------------
// U6 `temporal_key` ([arena_test-bin-is-const-callable-1]), the C++ `unsigned temporal_key(usize) const`.
//
// Unlike `bin` this is not a single-expression floor; it is a three-band dispatch over two different
// tables, and the properties worth pinning are the band *boundaries* and the *disjointness* of the
// ranges, because the whole design is that three size regimes share one flat `last_temporal[143]` array
// without colliding. A mutation that moves a `<`/`<=` or swaps `cls` for `magazine` shifts a boundary or
// overlaps two bands, and only a boundary-and-range test catches that, not a mid-band sample. So these
// tests (1) fix the exact arms at each edge, (2) prove every reachable key is a valid array index, and
// (3) prove the three bands never overlap.
// ---------------------------------------------------------------------------

/// The three bands are exactly disjoint, which is the property that lets them index one array. Class
/// band is `cls` in 1..=128, rank band is 129..=138, the spare arm is 142. No index may be claimed by
/// two bands at once, which the per-index collision check below measures directly.
#[test]
fn temporal_key_bands_are_disjoint() {
    let st = ArenaState::new();
    let mut saw_class = [false; LAST_TEMPORAL_LEN];
    let mut saw_rank = [false; LAST_TEMPORAL_LEN];
    let mut saw_spare = [false; LAST_TEMPORAL_LEN];
    // Class band: every `n` under one unit. These must land strictly below FIB_CLASSES.
    for n in 1..FIB_UNIT {
        let k = st.temporal_key(n) as usize;
        assert!(k < FIB_CLASSES, "class-band key {k} for n={n} must be < FIB_CLASSES");
        saw_class[k] = true;
    }
    // Rank band: sizes from one unit to the direct limit. These land in FIB_CLASSES..(FIB_CLASSES + RANK_COUNT).
    // Swept densely, not just at sample points, because the *reachable* top of the band is a claim worth
    // pinning: the unit index is capped at `FIB_DIRECT_LIMIT / FIB_UNIT` = 64 and RANKS[64] = 9, so the
    // largest key any in-band size can produce is 129 + 9 = 138, not the arithmetic ceiling 141. A sweep
    // catches a table edit that would push a rank to 10, 11 or 12 within the reachable index range.
    let mut rank_max = 0usize;
    let at_limit = crate::config::FIB_DIRECT_LIMIT - crate::config::FIB_DIAGNOSTIC;
    let mut n = FIB_UNIT;
    while n <= at_limit {
        let k = st.temporal_key(n) as usize;
        assert!(
            (FIB_CLASSES..FIB_CLASSES + RANK_COUNT).contains(&k),
            "rank-band key {k} for n={n} must be in FIB_CLASSES..FIB_CLASSES+RANK_COUNT"
        );
        saw_rank[k] = true;
        rank_max = rank_max.max(k);
        n += 1;
    }
    assert_eq!(rank_max, 138, "the reachable rank band tops out at FIB_CLASSES + 9, not 141");
    assert!(!saw_rank[FIB_CLASSES + RANK_COUNT - 1], "no in-band size may key index 141");
    // The sampled points must still all agree with the sweep, as a guard against the sweep's range drifting
    // off the band if the config constants ever change shape.
    for n in [FIB_UNIT, 8192, 65536, 131072, crate::config::FIB_DIRECT_LIMIT, at_limit] {
        let k = st.temporal_key(n) as usize;
        assert!(
            (FIB_CLASSES..FIB_CLASSES + RANK_COUNT).contains(&k),
            "rank-band key {k} for n={n} must be in FIB_CLASSES..FIB_CLASSES+RANK_COUNT"
        );
        saw_rank[k] = true;
    }
    // Spare arm: past the direct limit. Always exactly the one top slot.
    let spare = FIB_CLASSES + RANK_COUNT;
    for n in
        [crate::config::FIB_DIRECT_LIMIT + 1, crate::config::FIB_DIRECT_LIMIT + FIB_UNIT, 1 << 20]
    {
        let k = st.temporal_key(n) as usize;
        assert_eq!(k, spare, "oversize n={n} must key the spare slot");
        saw_spare[k] = true;
    }
    // Disjointness: no index is claimed by two bands. The class band tops out below the rank band, which
    // tops out below the spare, by construction of the ranges asserted above.
    for i in 0..LAST_TEMPORAL_LEN {
        let count = saw_class[i] as u32 + saw_rank[i] as u32 + saw_spare[i] as u32;
        assert!(count <= 1, "band collision at index {i}");
    }
    // The spare slot is reachable and nothing beyond the array is.
    assert!(saw_spare[spare], "the spare slot {spare} is the whole point of the +1");
    assert_eq!(spare, LAST_TEMPORAL_LEN - 1, "spare is the last valid index");
}

/// The lower bound of each band is exact, not approximate. `n = 1` is the smallest legal request; the
/// class band ends the instant `n` reaches a whole unit; the rank band ends at `direct_limit - diagnostic`
/// inclusive and the very next size crosses into the spare arm. These four neighbours are where an
/// off-by-one `<` vs `<=` lives.
#[test]
fn temporal_key_band_edges_are_exact() {
    let st = ArenaState::new();
    // Just below a unit -> class band; exactly a unit -> rank band. C++ is `n < __fib_unit`.
    assert!(st.temporal_key(FIB_UNIT - 1) < FIB_CLASSES as u32, "unit-1 is still class band");
    assert!(
        st.temporal_key(FIB_UNIT) >= FIB_CLASSES as u32,
        "exactly one unit is rank band, not class band"
    );
    // The direct-limit test is `<=`, so the limit itself is rank band and limit+1 is the spare arm.
    let at_limit = crate::config::FIB_DIRECT_LIMIT - crate::config::FIB_DIAGNOSTIC;
    assert!(
        st.temporal_key(at_limit) < (FIB_CLASSES + RANK_COUNT) as u32,
        "n == limit is rank band (the test is <=)"
    );
    assert_eq!(
        st.temporal_key(at_limit + 1) as usize,
        FIB_CLASSES + RANK_COUNT,
        "one past the limit crosses to the spare arm"
    );
}

/// The class band tracks the size-class table, not a linear byte count. Consecutive 32-byte buckets that
/// the table rounds to the *same* class must give the same key, and the documented 512/544 jump means
/// those two buckets give *different* keys (class 16 vs 18). This pins that the key is `entries[..].cls`
/// and would catch a mutation to `entries[..].magazine`, which is a different field of the same table.
#[test]
fn temporal_key_class_band_follows_cls_not_a_linear_size() {
    let st = ArenaState::new();
    // Within one 32-byte bucket the key is constant, because (n-1)/32 is constant across it.
    for n in [1usize, 16, 32] {
        assert_eq!(st.temporal_key(n), st.temporal_key(1), "1..=32 are all one class, so one key");
    }
    // Cross-check against the table directly: the key equals the entry's cls for the bucket.
    for n in [1usize, 33, 96, 512] {
        let expect = u32::from(crate::runs::CLASSES_BY_SIZE[(n - 1) / 32].cls);
        assert_eq!(
            st.temporal_key(n),
            expect,
            "class-band key for n={n} is CLASSES_BY_SIZE[..].cls"
        );
    }
    // The two-phase rounding: 512 -> class 16, 544 -> class 18. A key that just divided by 32 would say 17.
    assert_eq!(st.temporal_key(512), 16, "512 is its own class");
    assert_eq!(st.temporal_key(544), 18, "544 rounds up to the 576 class, skipping 17");
    assert_ne!(st.temporal_key(544), st.temporal_key(512) + 1, "not a linear bucket count");
}

/// Every reachable, non-zero request keys inside the array. The band test proves the three bands are
/// disjoint; this one proves none of them can run past `LAST_TEMPORAL_LEN`, which is the safety property
/// its doc comment claims (`arena.rs`, the paragraph naming the 143 entries and the reachable ranges).
/// Refers to that by symbol rather than line number because the paragraph's content is what matters and a
/// bare coordinate would drift the moment the range citation inside it is corrected. Sweeps unit
/// boundaries and class boundaries.
#[test]
fn temporal_key_every_size_indexes_last_temporal() {
    let st = ArenaState::new();
    // A dense sweep under the unit, then every unit boundary up to and past the direct limit.
    for n in 1..FIB_UNIT {
        assert!((st.temporal_key(n) as usize) < LAST_TEMPORAL_LEN, "class key OOB for n={n}");
    }
    for units in 1..=(crate::config::FIB_DIRECT_LIMIT / FIB_UNIT + 2) {
        for delta in [0usize, 1, FIB_UNIT / 2, FIB_UNIT.saturating_sub(1)] {
            let n = units * FIB_UNIT + delta;
            assert!(
                (st.temporal_key(n) as usize) < LAST_TEMPORAL_LEN,
                "rank/spare key OOB for n={n} ({units} units)"
            );
        }
    }
}

/// The rank band returns `FIB_CLASSES + rank`, and the rank is the same buddy-rank lookup `new_small`
/// uses one step later. This cross-checks the mid arm against `RANKS` directly so a mutation to the
/// rounding (`div_ceil` vs a floor, or dropping the diagnostic offset) shows up as a rank mismatch, not
/// just an out-of-range index (the bands would still be in range).
#[test]
fn temporal_key_rank_band_offsets_by_classes() {
    let st = ArenaState::new();
    for n in [4096usize, 4097, 16384, 65536, 200000, crate::config::FIB_DIRECT_LIMIT] {
        let units = (n + crate::config::FIB_DIAGNOSTIC).div_ceil(FIB_UNIT);
        let rank = usize::from(crate::topology::RANKS[units]);
        assert_eq!(
            st.temporal_key(n) as usize,
            FIB_CLASSES + rank,
            "rank-band key for n={n} is FIB_CLASSES + RANKS[ceil(n/unit)]"
        );
    }
    // Sanity on the offset itself: rank band never dips into the class band.
    assert!(st.temporal_key(FIB_UNIT) >= FIB_CLASSES as u32);
}

/// The top arm is a constant, not a table read: past `direct_limit - diagnostic` the answer is always
/// `FIB_CLASSES + RANK_COUNT`, and it does not grow with `n`. A mutation that dropped the ternary and
/// always indexed `RANKS[...]` would run off the end of the 512-entry table for a large `n`; this proves
/// that arm is never taken for oversize requests by checking several far-past-limit sizes give one value.
#[test]
fn temporal_key_spare_arm_is_constant_past_the_limit() {
    let st = ArenaState::new();
    let spare = (FIB_CLASSES + RANK_COUNT) as u32;
    for n in [crate::config::FIB_DIRECT_LIMIT + 1, 1 << 20, 1 << 32, usize::MAX / 2, usize::MAX] {
        assert_eq!(st.temporal_key(n), spare, "oversize n={n} must give the spare constant");
    }
    // And the constant is the last valid index, matching LAST_TEMPORAL_LEN's documented +1 slot.
    assert_eq!(spare as usize, LAST_TEMPORAL_LEN - 1);
}

/// `temporal_key(0)` is undefined in C++ (it reads `entries[usize::MAX / 32]`), so this port turns it
/// into a debug-asserted contract violation rather than a silent OOB read. Both profiles must abort, with
/// the message naming the caller in debug and the bounds check firing in release, mirroring the
/// `prepare_window` precedent at [arena_test-temporal-key-spare-arm-i-1]: no bare `should_panic`, because an empty expected
/// would pass on the wrong mechanism.
#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "the caller must reject an empty request"))]
#[cfg_attr(not(debug_assertions), should_panic(expected = "index out of bounds"))]
fn temporal_key_zero_is_a_contract_violation() {
    let st = ArenaState::new();
    let _ = st.temporal_key(0);
}

// ---------------------------------------------------------------------------
// U7: run_at ([arena_test-temporal-key-zero-is-a-c-1])
// ---------------------------------------------------------------------------

/// A window with a fake but self-consistent backing. `region.base` points at a real allocation of
/// `FIB_UNITS * FIB_UNIT` bytes, so page arithmetic inside the window resolves against an address range the
/// test owns, and `addr(page)` is what a caller holding a `lookup` result would hand to `run_at`. The window
/// is boxed so `region.base` can be set without moving the window.
///
/// `_buf` owns the backing and `base` is only a cached pointer into it. That matters for Miri: a `Vec::leak`
/// here would be simpler but makes the leak checker fire on every test that builds one, which forces
/// `-Zmiri-ignore-leaks` and disables the check for the whole filter, including any real leak introduced later.
/// The buffer is heap-allocated, so it stays put when `Self` is returned from `new` and `base` remains valid.
struct BackedWindow {
    w: Box<Window>,
    _buf: Vec<u8>,
    base: *mut u8,
}

impl BackedWindow {
    fn new() -> Self {
        let mut buf = vec![0u8; FIB_UNITS * FIB_UNIT];
        let base = buf.as_mut_ptr();
        let mut w = Box::new(Window::new());
        w.region.base = base;
        w.region.bytes = FIB_UNITS * FIB_UNIT;
        Self { w, _buf: buf, base }
    }

    /// Write the publish marker for a run starting at page `at` and spanning `units` pages, exactly as
    /// `publish_run` ([arena_test-new-1]) does: the value `at + 1` across `[at, at + units)`.
    fn mark(&mut self, at: usize, units: usize) {
        for slot in &mut self.w.start[at..at + units] {
            slot.store((at + 1) as u16, Ordering::Relaxed);
        }
    }

    /// Address of the *first byte* of `page`. Split out so callers can bind it before taking `&mut w`, which
    /// is what the borrow checker requires when both appear in one call.
    fn addr(&self, page: usize) -> *const u8 {
        unsafe { self.base.add(page * FIB_UNIT) as *const u8 }
    }

    /// `&runs[i]` as a raw pointer, for identity comparisons against what `run_at` returned.
    fn run_ptr(&mut self, i: usize) -> *mut Run {
        std::ptr::addr_of_mut!(self.w.runs[i])
    }
}

/// `first == 0` is the "no run here" marker and must give `None`, not `runs[0]`. This is the branch where
/// dropping the zero test would silently alias run 0, which is a real run whenever any run starts at page 0.
#[test]
fn run_at_unpublished_page_is_none() {
    let mut bw = BackedWindow::new();
    for page in [0usize, 100, FIB_UNITS - 1] {
        let p = bw.addr(page);
        assert!(
            ArenaState::run_at(&mut bw.w, p).is_none(),
            "all-zero start[] finds nothing at {page}"
        );
    }
}

/// The `- 1` on read is the inverse of the `+ 1` on write. A run starting at page 7 publishes marker 8 and
/// must resolve to `runs[7]`. Both halves are pinned at once: the page division and the back-conversion,
/// because dropping either still returns *a* run and only the identity check catches which one.
#[test]
fn run_at_marker_decodes_to_the_starting_page() {
    let mut bw = BackedWindow::new();
    let at = 7;
    bw.mark(at, 1);
    let p = bw.addr(at);
    let want = bw.run_ptr(at);
    let r = ArenaState::run_at(&mut bw.w, p).expect("marker is present");
    assert_eq!(r.as_ptr(), want, "marker at+1 = 8 resolves to runs[7], not runs[8]");
}

/// A run spans several pages and every page in the span carries the *same* marker, so `run_at` from an
/// interior page must still find the run. That is what the `+ 1` encoding buys: the marker is a run index
/// published across the whole span, not a first-page flag.
#[test]
fn run_at_resolves_from_any_page_in_the_span() {
    let mut bw = BackedWindow::new();
    let (at, units) = (20usize, 8usize);
    bw.mark(at, units);
    let want = bw.run_ptr(at);
    for off in 0..units {
        let p = bw.addr(at + off);
        let r = ArenaState::run_at(&mut bw.w, p).expect("span is fully marked");
        assert_eq!(
            r.as_ptr(),
            want,
            "page {} inside span [{at},{units}) resolves to runs[{at}]",
            at + off
        );
    }
    // `publish_run`'s loop is `i < end`, so the top of the span is exclusive and stays unmarked.
    let past = bw.addr(at + units);
    assert!(
        ArenaState::run_at(&mut bw.w, past).is_none(),
        "one past the span is unmarked, so end is exclusive"
    );
}

/// Two runs in one window must resolve to their own indexes. Markers 3 and 9 come from runs starting at
/// pages 2 and 8; a read that ignored which page it loaded, or returned the first marker anywhere in the
/// array, passes every single-run test above and fails here.
#[test]
fn run_at_two_runs_resolve_to_their_own_indexes() {
    let mut bw = BackedWindow::new();
    bw.mark(2, 6);
    bw.mark(8, 4);
    let want_a = bw.run_ptr(2);
    let want_b = bw.run_ptr(8);
    let pa = bw.addr(2);
    let pb = bw.addr(10);
    let a = ArenaState::run_at(&mut bw.w, pa).expect("first run");
    let b = ArenaState::run_at(&mut bw.w, pb).expect("second run, interior page");
    assert_eq!(a.as_ptr(), want_a);
    assert_eq!(b.as_ptr(), want_b);
    assert_ne!(a.as_ptr(), b.as_ptr(), "distinct runs, not one alias");
}

/// The offset is divided by the page size, so every byte of a page resolves to that page: `base`, the last
/// byte of page 0, and the first byte of page 1 must give page 0, page 0, page 1. Pins `/ FIB_UNIT` and would
/// catch a shift by the wrong amount or a divisor that used an object size instead of the page size.
#[test]
fn run_at_page_is_floor_of_the_byte_offset() {
    let mut bw = BackedWindow::new();
    bw.mark(0, 1);
    bw.mark(1, 1);
    let want0 = bw.run_ptr(0);
    let want1 = bw.run_ptr(1);
    let first = bw.base as *const u8;
    let last0 = unsafe { bw.base.add(FIB_UNIT - 1) } as *const u8;
    let first1 = unsafe { bw.base.add(FIB_UNIT) } as *const u8;
    let a = ArenaState::run_at(&mut bw.w, first).expect("page 0");
    let b = ArenaState::run_at(&mut bw.w, last0).expect("last byte of page 0");
    let c = ArenaState::run_at(&mut bw.w, first1).expect("first byte of page 1");
    assert_eq!(a.as_ptr(), b.as_ptr(), "the whole page belongs to one run");
    assert_eq!(a.as_ptr(), want0);
    assert_eq!(c.as_ptr(), want1, "one byte further crosses to the next page");
}

/// The highest indexable page must work. This is where `page < FIB_UNITS` vs `<=`, or `start` and the
/// divisor ever disagreeing on size, would show up first.
#[test]
fn run_at_last_page_of_the_window_is_reachable() {
    let mut bw = BackedWindow::new();
    let last = FIB_UNITS - 1;
    bw.mark(last, 1);
    let p = bw.addr(last);
    let want = bw.run_ptr(last);
    let r = ArenaState::run_at(&mut bw.w, p).expect("last page is in range");
    assert_eq!(r.as_ptr(), want);
}

/// Deviation 2 claims an out-of-window `p` is a caller bug that surfaces loudly. Below `base` the offset
/// wraps, so the page index is huge: a debug assertion in a debug build, an index panic in a release build.
/// Neither outcome is a silent read of an unrelated run, which is what the unchecked C++ would do.
#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "not inside the window"))]
#[cfg_attr(not(debug_assertions), should_panic(expected = "index out of bounds"))]
fn run_at_address_below_base_is_a_contract_violation() {
    let mut bw = BackedWindow::new();
    bw.mark(0, 1);
    // `wrapping_sub`, not `sub`. Miri caught the earlier draft: `base.sub(FIB_UNIT)` is UB the moment it is
    // computed, because `offset`/`add`/`sub` require the *result* to stay inside the allocation and one page
    // below the first byte does not. That holds even though nothing ever dereferences `below`, and it is a
    // property of how the test fabricates the address, not of `run_at` - whose body turns `p` into a `usize`
    // before subtracting, so it does no pointer arithmetic at all and is sound for any address. `wrapping_sub`
    // on a raw pointer is a safe method, so no `unsafe` block is needed.
    let below = bw.base.wrapping_sub(FIB_UNIT) as *const u8;
    let _ = ArenaState::run_at(&mut bw.w, below);
}

/// The exact page-count boundary, distinct from the below-base case. `p = base + FIB_UNITS * FIB_UNIT` is
/// the first address *past* the window, giving `page == FIB_UNITS`. The bound is `page < FIB_UNITS`, so this
/// must be rejected; an off-by-one to `<=` would let it through and then read `start[FIB_UNITS]`, which is
/// one past the array. The two failures are told apart by message: correct code panics in the debug assert
/// ("not inside the window"), the `<=` mutant reaches the array first and panics "index out of bounds". The
/// below-base test cannot catch that mutant because there the offset wraps to a page far larger than
/// FIB_UNITS, so both `<` and `<=` reject it. This is the one input that separates them.
#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "not inside the window"))]
#[cfg_attr(not(debug_assertions), should_panic(expected = "index out of bounds"))]
fn run_at_exactly_one_page_past_the_window_is_rejected() {
    let mut bw = BackedWindow::new();
    // Mark every real page so that if the bound wrongly admitted page FIB_UNITS, the read of a
    // one-past-the-array marker would be the only thing standing between it and returning a bogus run.
    bw.mark(0, FIB_UNITS);
    let past = unsafe { bw.base.add(FIB_UNITS * FIB_UNIT) } as *const u8;
    let _ = ArenaState::run_at(&mut bw.w, past);
}

/// End to end against the real publisher. Everything above writes markers the test invented, so this is the
/// one case showing `run_at`'s acquire side matches what `publish_run` actually releases for a granted run.
#[test]
fn run_at_finds_a_real_published_run() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.new_small(41).expect("a class-41 grant");
        let (w, at, units) = grant_of(r);
        // The premise the rest of the test leans on: a granted run *is* its window's `runs[at]`. Without
        // this, `found == r` would not be evidence that the marker decoded to `at` rather than to wherever
        // the grant happened to live.
        assert_eq!(
            r.as_ptr(),
            std::ptr::addr_of_mut!((*w).runs[at]),
            "setup: the granted run is runs[{at}]"
        );
        for off in 0..units {
            let p = (*w).region.base.add((at + off) * FIB_UNIT) as *const u8;
            let found = ArenaState::run_at(&mut *w, p).expect("published span is findable");
            assert_eq!(found.as_ptr(), r.as_ptr(), "page {} of the granted run", at + off);
        }
        drain_windows(&mut st);
    }
}

// --------------------------------------------------------------------------- U8: region narrowing (`*_of`)
//
// These test the container-of helpers that replace upstream's `static_cast<__fib_window *>` /
// `static_cast<__fib_direct *>`. The premise under test is a *layout* fact, so each expected value is measured
// from `offset_of!` at test time rather than written as a literal - the same rule the module header states for
// every number in this file. A hardcoded figure would pass today and silently break the day `runs.rs` changes.
//
// Miri policy for this lane, because these helpers are the first ones whose whole failure mode is pointer
// provenance rather than a wrong value:
//
//   MIRIFLAGS=-Zmiri-strict-provenance \
//     cargo +nightly miri test -p fibmalloc-core --lib -- \
//       arena::arena_test::narrowing arena::arena_test::window_of arena::arena_test::direct_of
//
// That filter is the set worth running. They use `Box`/`Vec` fixtures, so Miri owns every allocation and can see
// an out-of-bounds narrowing as the error it is. Leak checking is left *on* deliberately; `BackedWindow` owns its
// buffer for that reason, so no `-Zmiri-ignore-leaks` is needed and the check stays live for regressions.
//
// `-Zmiri-strict-provenance` is not decoration. Rewriting a narrowing body as `(region as usize - off) as
// *const Window` passes plain `cargo miri` with only an "integer-to-pointer cast" warning, and passes the native
// test suite outright, because the address is still right. Under strict provenance it is an error. Verified both
// ways on this build: the real code above passes all six, the rewrite is rejected.
//
// Not under the filter, and why: `run_at_finds_a_real_published_run` and
// `lookup_then_narrow_reaches_the_published_window` go through the real mapping path, and Miri refuses it -
// "does not support calls to mmap/mprotect with protections other than PROT_READ and PROT_READ|PROT_WRITE".
// That is a Miri limit, not a test defect, so those two stay on the native runner. Two `run_at` tests do pass
// under Miri and are worth including when the goal is the narrowing-adjacent pointer arithmetic:
// `run_at_address_below_base_is_a_contract_violation` and
// `run_at_exactly_one_page_past_the_window_is_rejected`.

/// `region` is not at offset 0 of `Window`, which is the whole reason these helpers exist. Asserting the
/// mismatch (rather than just computing through it) means a future `#[repr(C)]` on `Window` or a field reorder
/// that *did* move region to 0 shows up here as a changed expectation instead of quietly making the narrowing
/// a no-op that no longer proves anything.
#[test]
fn narrowing_offset_is_not_zero_and_is_measured_not_assumed() {
    let win_off = offset_of!(Window, region);
    let dir_off = offset_of!(Direct, region);
    assert_ne!(win_off, 0, "Window's region is not at offset 0, so a bare cast would be wrong");
    assert_ne!(dir_off, 0, "Direct's region is not at offset 0 either");
    // Both offsets must be inside their object, or the subtraction below goes before the allocation's start.
    assert!(win_off < size_of::<Window>(), "window offset {win_off} exceeds Window");
    assert!(dir_off < size_of::<Direct>(), "direct offset {dir_off} exceeds Direct");
    // The region must be reachable from the derived base, i.e. the round trip is at least self-consistent.
    let w = Window::new();
    let r: *const Region = core::ptr::addr_of!(w.region);
    let back = unsafe { window_of(r) };
    assert_eq!(
        unsafe { core::ptr::addr_of!((*back).region) },
        r,
        "window_of round-trips the field address"
    );
    // The discriminant the two helpers assert on must actually be inside the region they read, or the assert is
    // reading someone else's bytes. Measured here rather than quoted in the doc comment, because a prose number
    // has no way to notice the layout moving under it.
    assert!(
        offset_of!(Region, direct) < size_of::<Region>(),
        "region.direct offset exceeds Region, so the helpers' assert reads outside the object"
    );
    println!(
        "SAM measured window_region={win_off} direct_region={dir_off} region_direct_off={} region_size={}",
        offset_of!(Region, direct),
        size_of::<Region>()
    );
}

/// The core property: narrowing a field address lands on the object's base, and the fields agree. Done on a
/// real `Box<Window>` so Miri owns the allocation and can see a bad offset as an out-of-bounds dereference
/// rather than a plausible-looking read of adjacent heap.
#[test]
fn window_of_walks_back_to_the_enclosing_window() {
    let bw = BackedWindow::new();
    let region_addr: *const Region = core::ptr::addr_of!(bw.w.region);
    let derived = unsafe { window_of(region_addr) };
    assert_eq!(derived, core::ptr::from_ref(&*bw.w), "window_of must reach the Window's own base");
    // Dereference through the derived pointer. This is the operation a bare cast gets wrong: `region` is far
    // from offset 0 of `Window` (pinned by the test above), so treating the field address as the base would send
    // every read past the end of the object and Miri flags it here rather than returning garbage.
    let d = unsafe { &*derived };
    assert_eq!(
        d.region.base, bw.base,
        "region reached through the narrowed window is the same region"
    );
    assert_eq!(d.region.bytes, FIB_UNITS * FIB_UNIT, "and carries the fixture's own extent");
    assert_eq!(
        core::ptr::addr_of!(d.start),
        core::ptr::addr_of!(bw.w.start),
        "start resolves through the base"
    );
}

/// `Direct` is the other half. [arena_test-window-of-walks-back-to-1] still has no `impl Direct`, so this test builds its value from [arena_test-window-of-walks-back-to--1]
/// a field literal, which needs no change to `runs.rs` and claims nothing about a production constructor.
/// The `{}` state itself is settled by `impl ValueInitialised for Direct` at [arena_test-window-of-walks-back-to-2], not here. [arena_test-window-of-walks-back-to--2]
/// A literal is used instead of casting raw bytes because Miri rejected that: the earlier draft leaked a
/// `vec![0u8; size_of::<Direct>()]` and cast it, and Miri reported "accessing memory based on pointer with
/// alignment 4, but alignment 8 is required" - byte storage cannot carry `Direct`'s alignment, so the very first
/// read through the cast pointer is UB regardless of the bytes' values.
#[test]
fn direct_of_walks_back_to_the_enclosing_direct() {
    let mut d = Box::new(Direct {
        region: Region::new(),
        next: None,
        prev: None,
        capacity: 0,
        cache_bin: 0,
        live: core::sync::atomic::AtomicBool::new(false),
        temporal: false,
        deferred: Deferred::new(),
    });
    // The tag is the helper's precondition, not decoration: left clear, `direct_of`'s debug assert fires, which
    // is the correct rejection of a region that does not claim to belong to a Direct.
    d.region.direct = true;
    let base: *const Direct = core::ptr::from_ref(&*d);
    let region_addr: *const Region = core::ptr::addr_of!(d.region);
    let derived = unsafe { direct_of(region_addr) };
    assert_eq!(derived, base, "direct_of must reach the Direct's own base");
    assert_eq!(
        region_addr as usize - derived as usize,
        offset_of!(Direct, region),
        "and by the real offset"
    );
    // Readable through the narrowed pointer, which is the point: the object is genuinely initialised.
    assert!(!unsafe { (*derived).temporal }, "narrowed Direct is dereferenceable");
}

/// Null maps to null. Upstream would dereference null at [arena_test-direct-of-walks-back-to-1]; the port is total so a caller that [arena_test-direct-of-walks-back-to--1]
/// forwards an untested `lookup` result gets a null window it must reject, not an address it can read.
#[test]
fn narrowing_null_is_null() {
    assert!(unsafe { window_of(core::ptr::null()) }.is_null(), "null region gives a null window");
    assert!(unsafe { direct_of(core::ptr::null()) }.is_null(), "null region gives a null direct");
}

/// The debug guards catch the mistake that actually happens: a caller that forgot the `direct` branch and
/// narrowed a window region with `direct_of`, or vice versa. Release builds compile the asserts away, so the
/// tests exist only for debug. They cannot be exercised on a real mismatched object without first reading a
/// field of the wrong type, which is the UB the helper's contract exists to avoid, so each feeds a region
/// whose only purpose is to be readable and correctly tagged on one side.
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "region.direct is set, so this is a Direct not a Window")]
fn window_of_rejects_a_direct_region() {
    let mut d = Box::new(Direct {
        region: Region::new(),
        next: None,
        prev: None,
        capacity: 0,
        cache_bin: 0,
        live: core::sync::atomic::AtomicBool::new(false),
        temporal: false,
        deferred: Deferred::new(),
    });
    d.region.direct = true;
    let _ = unsafe { window_of(core::ptr::addr_of!(d.region)) };
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "region.direct is clear, so this is a Window not a Direct")]
fn direct_of_rejects_a_window_region() {
    let bw = BackedWindow::new();
    let _ = unsafe { direct_of(core::ptr::addr_of!(bw.w.region)) };
}

/// End to end against a genuinely published window: `lookup` gives back the inner region address, and narrowing
/// it must reach the window `new_small` actually allocated. This is the case the helpers exist for, and it uses
/// the real publication path rather than a hand-made address, so it also proves `publish` stores the field
/// address and not the outer object.
#[test]
fn lookup_then_narrow_reaches_the_published_window() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.new_small(41).expect("a class-41 grant");
        let (w, _at, _units) = grant_of(r);
        let found = crate::region::lookup((*w).region.base);
        assert!(!found.is_null(), "the published window must resolve its own base");
        let narrowed = window_of(found);
        assert_eq!(narrowed.cast_mut(), w, "lookup + window_of must reach the granting window");
        // The narrowed window is usable, not just address-equal: run_at through it finds the granted run, and
        // the region reached through it is the very region lookup indexed on.
        assert_eq!((*narrowed).region.base, (*w).region.base, "same region either way");
        let p = (*w).region.base.cast_const();
        let back =
            ArenaState::run_at(&mut *w, p).expect("the granted run's first page is published");
        assert_eq!(back.as_ptr(), r.as_ptr(), "narrowing lands on the window the grant came from");
        drain_windows(&mut st);
    }
}

// - U9: extent ([arena_test-lookup-then-narrow-reach-1])
//
// `extent` answers "how many bytes is the allocation at p", with 0 standing for "not ours". It is the first
// real consumer of U8's narrowing helpers, and it is reached from `__size_of_alloc` ([arena_test-lookup-then-narrow-reach-2]), which takes no
// gate. So the fixtures here deliberately avoid `&mut` access to the window where the port's own contract does
// not need it: `run_at_shared` is exercised through `&Window`, and the tests below compare it against the
// mutable `run_at` to keep the two from drifting apart.
//
// Miri policy is the same as for U8 above, extended with this section's prefix:
//
//   MIRIFLAGS=-Zmiri-strict-provenance \
//     cargo +nightly miri test -p fibmalloc-core --lib -- \
//       arena::arena_test::narrowing arena::arena_test::window_of arena::arena_test::direct_of \
//       arena::arena_test::extent arena::arena_test::run_at_shared
//
// The one real-mapping test (`extent_matches_a_published_small_grant`) is excluded for the same reason
// `lookup_then_narrow_reaches_the_published_window` is: Miri refuses the `PROT_NONE` arena mapping.

/// A `Direct` with its region tagged and based, for the extent tests that need a live large grant without
/// `dedicated`, which would need a real mapping for each one. A literal rather than a cast of byte storage,
/// for the alignment reason recorded in `direct_of_walks_back_to_the_enclosing_direct`.
fn direct_fixture(base: *mut u8, capacity: usize, live: bool) -> Box<Direct> {
    let mut d = Box::new(Direct {
        region: Region::new(),
        next: None,
        prev: None,
        capacity,
        cache_bin: 0,
        live: core::sync::atomic::AtomicBool::new(live),
        temporal: false,
        deferred: Deferred::new(),
    });
    d.region.direct = true;
    d.region.base = base;
    d
}

/// The read-only locator and the mutable one must agree. Upstream has a single function here; the port has two
/// because `extent` cannot fabricate `&mut Window`, and that split is only safe if the copies cannot drift. This
/// is the pin that replaces the shared body a common helper would have given.
#[test]
fn run_at_shared_and_run_at_agree_on_every_page() {
    let mut bw = BackedWindow::new();
    // Three marker layouts: nothing published, a run at page 0, and a wide run in the middle whose interior
    // pages carry the same marker. All FIB_UNITS pages are queried under each.
    let layouts: [(usize, usize); 3] = [(0, 0), (1, 1), (40, 17)];
    for &(at, units) in &layouts {
        if units != 0 {
            bw.mark(at, units);
        }
        for page in 0..FIB_UNITS {
            let p = bw.addr(page);
            // Bound the marker so the shared call's debug assertion on `page` is the only gate being tested,
            // not an out-of-range run index.
            let want = if units != 0 && page >= at && page < at + units {
                Some(bw.run_ptr(at) as *const Run)
            } else {
                None
            };
            let shared = ArenaState::run_at_shared(&bw.w, p).map(core::ptr::from_ref);
            assert_eq!(shared, want, "layout ({at},{units}) page {page}: shared locator");
            // Same page through the mutable form, which is the code U7's harness swept.
            let mutable = ArenaState::run_at(&mut bw.w, p).map(|n| n.as_ptr() as *const Run);
            assert_eq!(
                shared, mutable,
                "layout ({at},{units}) page {page}: shared and mutable must not diverge"
            );
        }
        if units != 0 {
            // Un-mark for the next layout, so each case starts from a known table.
            for slot in &mut bw.w.start[at..at + units] {
                slot.store(0, Ordering::Relaxed);
            }
        }
    }
}

/// Deviation 2's shared counterpart: an unpublished page finds nothing, in the read-only form too.
#[test]
fn run_at_shared_unpublished_page_is_none() {
    let bw = BackedWindow::new();
    for page in [0usize, 64, FIB_UNITS - 1] {
        assert!(
            ArenaState::run_at_shared(&bw.w, bw.addr(page)).is_none(),
            "an all-zero start[] finds nothing at {page}"
        );
    }
}

/// The exact page-count boundary, for the read-only form. This is deliberately a second test rather than a
/// reuse of `run_at_exactly_one_page_past_the_window_is_rejected`: `run_at_shared` is a copy of `run_at`'s
/// body, so it needs its own bound pinned, and `extent` calls *this* one. An off-by-one to `<=` lets
/// `page == FIB_UNITS` through and reads one past `start`, which is a bogus run rather than a refusal.
///
/// The two failure modes are told apart by message, the same way U7 does it: correct code fails the debug
/// assert ("not inside the window"), the `<=` mutant reaches the array first and panics "index out of
/// bounds". A release build has no assert, so the bounds check on the slice index is what refuses - and
/// that check is unconditional in Rust, unlike arithmetic overflow checks, so the release expectation holds.
#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "not inside the window"))]
#[cfg_attr(not(debug_assertions), should_panic(expected = "index out of bounds"))]
fn run_at_shared_exactly_one_page_past_the_window_is_rejected() {
    let mut bw = BackedWindow::new();
    // Mark every real page, so if the bound wrongly admitted page FIB_UNITS the one-past-the-array marker
    // read is the only thing between the mutant and returning some unrelated run.
    bw.mark(0, FIB_UNITS);
    let past = unsafe { bw.base.add(FIB_UNITS * FIB_UNIT) } as *const u8;
    let _ = ArenaState::run_at_shared(&bw.w, past);
}

/// Below `base` the wrapping offset yields a page vastly larger than `FIB_UNITS`, so the bound rejects it and
/// the failure is attributed to the window contract. Written as a plain subtract instead - the mutation this
/// pins - the panic would come from the arithmetic in a debug build and be about overflow rather than about
/// the caller, which is why the port wraps. Same separating-message technique U7 uses.
#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "not inside the window"))]
#[cfg_attr(not(debug_assertions), should_panic(expected = "index out of bounds"))]
fn run_at_shared_address_below_base_is_a_contract_violation() {
    let bw = BackedWindow::new();
    // `wrapping_sub` on a raw pointer is a safe method. `sub` would itself be UB here, one page below the
    // first byte of the allocation, even though nothing dereferences the result.
    let below = bw.base.wrapping_sub(FIB_UNIT) as *const u8;
    let _ = ArenaState::run_at_shared(&bw.w, below);
}

/// The same boundary seen through `extent`, which is the path a real caller uses: a size query must refuse
/// an address outside the window rather than report a neighbour's run. Same separating message as above,
/// because `extent` inherits the bound from the locator it calls.
#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "not inside the window"))]
#[cfg_attr(not(debug_assertions), should_panic(expected = "index out of bounds"))]
fn extent_past_the_window_is_a_contract_violation() {
    let mut bw = BackedWindow::new();
    bw.mark(0, FIB_UNITS);
    let region: *const Region = core::ptr::addr_of!(bw.w.region);
    let past = unsafe { bw.base.add(FIB_UNITS * FIB_UNIT) } as *const u8;
    let _ = unsafe { ArenaState::extent(region, past) };
}

/// `extent(null, p)` is 0. Upstream cannot be called this way without dereferencing null first; the port is
/// total, and 0 is the answer `__size_of_alloc` already produces for an unknown pointer.
#[test]
fn extent_null_region_is_zero() {
    assert_eq!(unsafe { ArenaState::extent(core::ptr::null(), core::ptr::null()) }, 0);
    let buf = [0u8; 64];
    assert_eq!(unsafe { ArenaState::extent(core::ptr::null(), buf.as_ptr()) }, 0);
}

/// The direct arm, live case: `p == d->base` and `live` set gives `capacity` ([arena_test-extent-null-region-is-ze-1]).
#[test]
fn extent_direct_live_base_returns_capacity() {
    let mut buf = [0u8; 64];
    let base = buf.as_mut_ptr();
    let d = direct_fixture(base, 200_000, true);
    let region: *const Region = core::ptr::addr_of!(d.region);
    assert_eq!(unsafe { ArenaState::extent(region, base.cast_const()) }, 200_000);
}

/// `live` clear means the grant is gone, and the size must be 0 even though the address matches. This is the
/// arm that makes `present` honest about a freed direct allocation.
#[test]
fn extent_direct_not_live_is_zero() {
    let mut buf = [0u8; 64];
    let base = buf.as_mut_ptr();
    let d = direct_fixture(base, 200_000, false);
    let region: *const Region = core::ptr::addr_of!(d.region);
    assert_eq!(
        unsafe { ArenaState::extent(region, base.cast_const()) },
        0,
        "live=false is not an extent"
    );
    // And flipping it back, so the 0 above cannot be attributed to a stale field or a wrong narrowing.
    d.live.store(true, Ordering::Release);
    assert_eq!(
        unsafe { ArenaState::extent(region, base.cast_const()) },
        200_000,
        "same fixture, now live"
    );
}

/// Identity, not containment: an interior address of a live direct is not a grant address and reports 0.
#[test]
fn extent_direct_interior_address_is_zero() {
    let mut buf = [0u8; 64];
    let base = buf.as_mut_ptr();
    let d = direct_fixture(base, 200_000, true);
    let region: *const Region = core::ptr::addr_of!(d.region);
    for off in [1usize, 4096, 200_000, 200_001] {
        let p = base.wrapping_add(off);
        assert_eq!(
            unsafe { ArenaState::extent(region, p.cast_const()) },
            0,
            "base+{off} is not d->base"
        );
    }
}

/// A window with no published run answers 0 ([arena_test-extent-direct-interior-a-1]). Uses the narrowing path end to end: a raw field address
/// in, container-of inside `extent`, run lookup out.
#[test]
fn extent_unpublished_window_is_zero() {
    let bw = BackedWindow::new();
    let region: *const Region = core::ptr::addr_of!(bw.w.region);
    for page in [0usize, 50, FIB_UNITS - 1] {
        assert_eq!(
            unsafe { ArenaState::extent(region, bw.addr(page)) },
            0,
            "no marker at page {page}"
        );
    }
}

/// Fill a run slot's metadata so `index` resolves. The values are computed with the same public helpers the
/// class table uses, not copied from a measurement.
fn shape_run(r: &mut Run, address: *mut u8, cls: u8, slots: u16) {
    let stride = crate::runs::stride_for(cls);
    r.address = address;
    r.cls = cls;
    r.stride = stride as u16;
    r.reciprocal = crate::runs::reciprocal_for(stride);
    r.slots = slots;
    r.capacity = stride as u32;
}

/// A classed, live slot reports `capacity` ([arena_test-shape-run-1] true arm). Every slot start resolves, and a byte *inside* a
/// slot does not, which is the `index` exact-offset test showing up through `extent`.
///
/// `capacity` is then deliberately set to a value no other field can produce, because in this profile
/// `stride_for(cls) == cls * 32 == capacity` for every real class and the two are otherwise
/// indistinguishable: a mutant that returns `stride`, `slots`, or `reciprocal` in place of `capacity` would
/// pass a test built on honest-looking fixtures. The final assertion uses that.
#[test]
fn extent_classed_run_reports_capacity_per_slot() {
    let mut bw = BackedWindow::new();
    let cls = 13u8; // 416 bytes
    let stride = crate::runs::stride_for(cls);
    let slots = 8u16;
    let at = 5;
    let address = unsafe { bw.base.add(at * FIB_UNIT) };
    bw.mark(at, 2);
    {
        let r = &mut bw.w.runs[at];
        shape_run(r, address, cls, slots);
    }
    let region: *const Region = core::ptr::addr_of!(bw.w.region);
    for (k, live) in bw.w.runs[at].live.iter().enumerate().take(usize::from(slots)) {
        let p = address.wrapping_add(k * stride);
        assert_eq!(
            unsafe { ArenaState::extent(region, p.cast_const()) },
            0,
            "slot {k} exists but its liveness byte is clear"
        );
        live.store(1, Ordering::Release);
        assert_eq!(unsafe { ArenaState::extent(region, p.cast_const()) }, stride, "live slot {k}");
        // Interior bytes are not slot starts, so not grants. Checked against the next slot's start too, so a
        // `stride` off by anything shows up as a mismatch on one of the two.
        if k + 1 < usize::from(slots) {
            let interior = unsafe { p.add(1) };
            assert_eq!(
                unsafe { ArenaState::extent(region, interior.cast_const()) },
                0,
                "one byte into slot {k} is not a grant"
            );
        }
    }
    // Break the stride/capacity coincidence: nothing else in the run equals this, so the value below can only
    // have come from `capacity`.
    bw.w.runs[at].capacity = 0xDEAD;
    assert_eq!(
        unsafe { ArenaState::extent(region, address.cast_const()) },
        0xDEAD,
        "the reported length is `capacity`, not stride, slots, or reciprocal"
    );
}

/// `cls == 0` is the whole-grant shape, where `capacity` is the extent less the diagnostic ([arena_test-extent-classed-run-repor-1]) rather
/// than a per-class size, and `slots` is 1 ([arena_test-extent-classed-run-repor-2]). With redzones off both arms of the length expression
/// agree today; this pins the `cls` test itself, which is the part that survives a redzone switch.
#[test]
fn extent_whole_grant_reports_full_extent() {
    let mut bw = BackedWindow::new();
    let at = 9;
    let extent_bytes = 5 * FIB_UNIT;
    let address = unsafe { bw.base.add(at * FIB_UNIT) };
    bw.mark(at, 5);
    {
        let r = &mut bw.w.runs[at];
        r.address = address;
        r.cls = 0;
        r.stride = 0;
        r.reciprocal = 0;
        r.slots = 1;
        r.capacity = extent_bytes as u32;
        r.live[0].store(1, Ordering::Release);
    }
    let region: *const Region = core::ptr::addr_of!(bw.w.region);
    assert_eq!(
        unsafe { ArenaState::extent(region, address.cast_const()) },
        extent_bytes,
        "the single slot of a whole grant covers the extent"
    );
    // Interior of a whole grant: upstream's `index` gives -1 because stride is 0 and d != 0, so extent is 0.
    assert_eq!(unsafe { ArenaState::extent(region, address.wrapping_add(1).cast_const()) }, 0);
    assert_eq!(
        unsafe { ArenaState::extent(region, address.wrapping_add(FIB_UNIT).cast_const()) },
        0
    );
    // Clearing liveness again yields 0, so the answer above is not just `capacity` returned unconditionally.
    bw.w.runs[at].live[0].store(0, Ordering::Release);
    assert_eq!(
        unsafe { ArenaState::extent(region, address.cast_const()) },
        0,
        "dead slot has no extent"
    );
}

/// The case that forced `Run::index` to wrap: a pointer *before* a run's first slot address but still on a
/// page that run marked. `start[page]` resolves the run, then the difference is negative. Upstream's unsigned
/// `usize d = uintptr_t(p) - uintptr_t(address)` ([arena_test-extent-whole-grant-repor-1]) turns that into a huge offset that fails
/// the exact-offset test, so extent is 0; the port panicked on it before the fix. `HEAD_GAP` stands in for
/// `FIB_HEAD`, which is 0 in this profile (`REDZONE` false, `DOCTOR` off), so the header band has to be
/// manufactured rather than inherited.
#[test]
fn extent_below_the_run_address_is_zero() {
    const HEAD_GAP: usize = 64;
    let mut bw = BackedWindow::new();
    let cls = 13u8;
    let stride = crate::runs::stride_for(cls);
    let at = 0;
    // address deliberately HEAD_GAP bytes after the page start, so bytes below it still index page 0.
    let address = unsafe { bw.base.add(at * FIB_UNIT + HEAD_GAP) };
    bw.mark(at, 1);
    {
        let r = &mut bw.w.runs[at];
        shape_run(r, address, cls, 4);
        r.live[0].store(1, Ordering::Release);
    }
    let region: *const Region = core::ptr::addr_of!(bw.w.region);
    for off in [1usize, 8, HEAD_GAP / 2, HEAD_GAP - 1] {
        let p = address.wrapping_sub(off);
        assert!(
            ArenaState::run_at_shared(&bw.w, p.cast_const()).is_some(),
            "setup: address-{off} must still resolve the run via start[page], or the 0 below proves nothing"
        );
        assert_eq!(
            unsafe { ArenaState::extent(region, p.cast_const()) },
            0,
            "address-{off} is not a grant"
        );
    }
    // Control: the real slot 0 at `address` does resolve, so the zeros above come from the bound and not from
    // a fixture that never finds the run at all.
    assert_eq!(unsafe { ArenaState::extent(region, address.cast_const()) }, stride);
}

/// End to end against a genuinely published window: `lookup` + `extent` must report the class capacity,
/// which is exactly how `__size_of_alloc` ([arena_test-extent-below-the-run-add-1]) uses it. Uses the real mapping path, so it stays on the
/// native runner and out of the Miri filter.
///
/// The middle assertion is the one that was wrong in the first draft, and it is the reason this test exists
/// rather than being a rerun of the fixture cases. `new_small` reserves a run and publishes it, but it does
/// *not* claim slot 0: upstream's `new_small` ([arena_test-extent-below-the-run-add-2]) has no `r->set` at all, and liveness belongs
/// the granting caller ([arena_test-extent-below-the-run-add-3] in `whole`, and the `small`/`take_slot` path). A freshly granted run is
/// therefore a *published page whose slot is unclaimed*, and `extent` correctly reports 0 for it. Asserting
/// the capacity straight after `new_small` measures nothing about the liveness arm; asserting both halves
/// measures it, which is the arm a mutant can otherwise drop.
#[test]
fn extent_matches_a_published_small_grant() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.new_small(41).expect("a class-41 grant");
        let (w, _at, _units) = grant_of(r);
        let found = crate::region::lookup((*w).region.base);
        assert!(!found.is_null(), "the published window must resolve its own base");
        let p = (*r.as_ptr()).address.cast_const();
        let want = (*r.as_ptr()).capacity as usize;
        assert_eq!(want, 41 * 32, "setup: a classed run's capacity is cls * 32");
        assert_eq!(
            ArenaState::extent(found, p),
            0,
            "published but unclaimed slot 0 has no extent: new_small does not call set"
        );
        // Now actually hand out slot 0, the way the granting caller does.
        let _ = (*r.as_ptr()).set(0, true, &*w);
        assert_eq!(
            ArenaState::extent(found, p),
            want,
            "extent of a claimed slot is its capacity, reached through lookup + window_of"
        );
        // Slot 1 exists but was never claimed, so the answer is per-slot, not per-run or per-region.
        let next = p.wrapping_add(usize::from((*r.as_ptr()).stride));
        assert!(!(*r.as_ptr()).has(1), "setup: slot 1 is unclaimed");
        assert_eq!(ArenaState::extent(found, next), 0, "an unclaimed slot reports no extent");
        // And an interior byte of the claimed slot is not a grant address either.
        assert_eq!(
            ArenaState::extent(found, p.wrapping_add(1)),
            0,
            "one byte in is not a slot start"
        );
        drain_windows(&mut st);
    }
}

// ========================================================================= U3/U4 pull-forward: purge
//
// `purge` ([arena_test-extent-matches-a-publish-1]) belongs to U11, which U12's remote free path depends on, and none of its six callsites
// has landed yet - `whole` is not one of them, because it allocates and never frees. It is ported here anyway because
// it is the head of the blocked chain, and because `drain_windows` already relies on its shape (`evict` then
// `discard_window`).
//
// The tests below drive real grants rather than hand-built windows. `release_setup` cannot be used: it constructs a
// `Window` with `Box::new` and never links it into `st.windows`, and `discard_window` debug-asserts list membership
// ([arena_test-extent-matches-a-publish-2]) because it unlinks and unmaps. So every purge test goes through `whole`, which calls
// `reserve_run`, which calls `prepare_window`, and lands on a genuinely linked window.
//
// Measured facts these tests rely on, from `whole` on a fresh arena (not assumed, probed):
//   - `whole(0, 8)` and `whole(1, 8)` both land in the *first* window, at pages 14 and 11, both `tier` 0, charging
//     `tier_bytes[0]` = 4096 + 8192 = 12288.
//   - `whole(6, 700_000)` needs a *second* window and lands at page 34 with `tier` 3, charging 86016.
//   - for every one of those grants `node.rank == run.rank`, which is exactly why the debit-source test has to break
//     the equality by hand rather than trust the grant.

/// Every live run of `w`, as (page, node).
unsafe fn live_runs(w: *mut Window) -> Vec<(usize, u16)> {
    let mut out = Vec::new();
    // SAFETY: the caller passes a live window object.
    let win = unsafe { &*w };
    for (i, r) in win.runs.iter().enumerate() {
        if r.node != 0 {
            out.push((i, r.node));
        }
    }
    out
}

#[test]
fn purge_forgets_refs_debits_tier_bytes_and_discards_the_window() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        // Two grants in one window. `whole` leaves the second run hot, so this also gives the test a reference that
        // only `evict` can clear - which is the proof that purge runs evict before discarding.
        let c0 = st.whole(0, 8);
        let c1 = st.whole(1, 8);
        assert!(!c0.ptr.is_null() && !c1.ptr.is_null(), "both grants must succeed");
        let w = st.windows.expect("the grants must have provisioned a window").as_ptr();
        assert_eq!(live_runs(w).len(), 2, "both runs land in this one window");
        assert_eq!(
            st.tier_bytes[0].load(Ordering::Relaxed),
            (1 + 2) * FIB_UNIT,
            "the two grants charge sizes[0]+sizes[1] units, and nothing else charges tier 0"
        );
        assert!(st.hot.run.is_some(), "a whole grant leaves its run hot");
        let free_before = st.free_pages.load(Ordering::Relaxed);
        let mapped_before = st.mapped_bytes.load(Ordering::Relaxed);
        let count_before = st.window_count;
        // Read the window's own shape *before* purging it. `discard_window` unbacks the region and `untrack_window`
        // resets the tree, so both numbers below are dead after the call - reading them afterwards would lean on
        // memory upstream declares unsafe to touch past [arena_test-purge-forgets-refs-debit-1].
        let region_bytes = (*w).region.bytes;
        let held_pages = usize::from((*w).pages_in_use);

        // SAFETY: `w` is the live head of `st.windows` on the owner thread, which is purge's stated precondition.
        st.purge(&mut *w, false);

        // [arena_test-purge-forgets-refs-debit-2] debited both runs, so tier 0 is back to empty rather than merely smaller.
        assert_eq!(st.tier_bytes[0].load(Ordering::Relaxed), 0, "both tier-0 charges are gone");
        // [arena_test-purge-forgets-refs-debit-3] ran ahead of the discard, so the arena no longer names a run inside it.
        assert!(st.hot.run.is_none(), "evict must run before the discard, or `hot` dangles");
        // [arena_test-purge-forgets-refs-debit-4] forwarded: the window left `windows` and landed on `idle_window`.
        assert_eq!(st.window_count, count_before - 1, "`[c168]` ran");
        assert_eq!(
            st.mapped_bytes.load(Ordering::Relaxed),
            mapped_before - region_bytes,
            "`[c169]` debited exactly the window's own bytes"
        );
        assert!(
            st.idle_window.is_some(),
            "the object went to the idle list, not straight to unmap"
        );
        // `free_pages` goes *down*, which is the opposite of what "we just gave the window back" suggests.
        // `prepare_window` credited the whole span at [arena_test-purge-forgets-refs-debit-5], and `untrack_window` takes back only the part the
        // runs did not hold ([arena_test-purge-forgets-refs-debit-6], `w.bytes / __fib_unit - w.pages_in_use`); `purge` never calls `release_run`
        // so the runs' own pages are never credited. The net is therefore a debit, and it has to be exact - a
        // purge that also released each run would double-count and come out ahead.
        assert_eq!(
            st.free_pages.load(Ordering::Relaxed),
            free_before - (region_bytes / FIB_UNIT - held_pages),
            "only `[c170]`'s unused-span debit moves this counter"
        );
        drain_windows(&mut st);
    }
}

#[test]
fn purge_sizes_the_debit_from_the_topology_node_and_not_from_the_run() {
    let _s = serialise();
    // Same trap `release_run` had ([arena_test-purge-sizes-the-debit-fr-1]): `Run` carries a `rank` that `reserve_run` fills in, so
    // `sizes[run.rank]` looks right and agrees with `sizes[nodes[run.node].rank]` for every real grant. [arena_test-purge-sizes-the-debit-fr-2]
    // reads the node. A test that leaves the two equal cannot tell the two expressions apart, so break it here.
    // `account` saturates, so a debit that overshoots is indistinguishable from an exact one if the assertion is
    // simply "the counter reached zero". Parking an unrelated charge of the same size as the run's own means the
    // correct debit lands on a nonzero residual, while both an under-debit and a debit taken from a wider rank
    // miss it: `sizes[8]` is 55 units, so `run.rank` overshoots by two orders of magnitude and clamps to zero.
    const OTHER_TIER0_BYTES: usize = FIB_UNIT;
    let mut st = ArenaState::new();
    unsafe {
        let c1 = st.whole(1, 8);
        assert!(!c1.ptr.is_null(), "the rank-1 grant must succeed");
        let w = st.windows.expect("the grant must have provisioned a window").as_ptr();
        let runs = live_runs(w);
        assert_eq!(runs.len(), 1, "one grant, one run");
        let (page, node) = runs[0];
        let node_rank = usize::from(crate::topology::TOPOLOGY.nodes[usize::from(node)].rank);
        let owed = usize::from(crate::topology::TOPOLOGY.sizes[node_rank]) * FIB_UNIT;
        assert_eq!(owed, 2 * FIB_UNIT, "sizes[1] is 2 units");
        // Lie about the cached rank, and by an amount no clamping can hide: sizes[8] is 55 units, so a debit taken
        // from `run.rank` misses by two orders of magnitude instead of by a page.
        // SAFETY: `page` names a live run of this window; `rank` is not read by `evict`.
        (*w).runs[page].rank = 8;
        ArenaState::account(&st.tier_bytes[0], owed + OTHER_TIER0_BYTES);
        assert_eq!(
            st.tier_bytes[0].load(Ordering::Relaxed),
            owed + OTHER_TIER0_BYTES,
            "the charge is the node's span, plus a byte block that is not this window's"
        );

        // SAFETY: live window at the head of `st.windows`.
        st.purge(&mut *w, false);

        assert_eq!(
            st.tier_bytes[0].load(Ordering::Relaxed),
            OTHER_TIER0_BYTES,
            "the debit equals the charge exactly: no more (which would come from `run.rank`) and no less \
             (which would come from no debit at all), and the unrelated charge survives untouched"
        );
        drain_windows(&mut st);
    }
}

#[test]
fn purge_debits_only_runs_that_still_have_a_node() {
    let _s = serialise();
    // `if ( run.node )` ([arena_test-purge-debits-only-runs-t-1]) is what stops the loop charging back bytes a `release_run` already returned
    // ([arena_test-purge-debits-only-runs-t-2], which zeroes `node` at [arena_test-purge-debits-only-runs-t-2] for exactly this reason). With `account` saturating, a stray extra
    // debit into an empty counter is invisible, so the test parks a charge of its own in tier 0 that belongs to no
    // run of this window: the correct result is that amount untouched, and *any* extra debit shows up as a shortfall.
    const OTHER_WINDOWS: usize = 20_000;
    let mut st = ArenaState::new();
    unsafe {
        let c0 = st.whole(0, 8);
        let c1 = st.whole(1, 8);
        assert!(!c0.ptr.is_null() && !c1.ptr.is_null(), "both grants must succeed");
        let w = st.windows.expect("grants provisioned a window").as_ptr();
        let runs = live_runs(w);
        assert_eq!(runs.len(), 2);

        // Release the *bigger* run first: [arena_test-purge-debits-only-runs-t-3] debits 8192, leaving 4096 for the run purge must still debit.
        let released = runs
            .iter()
            .find(|(_, n)| usize::from(crate::topology::TOPOLOGY.nodes[usize::from(*n)].rank) == 1)
            .expect("the rank-1 run is one of the two")
            .0;
        // SAFETY: live window, page names a live run of it.
        st.release_run(&mut *w, released, false);
        assert_eq!(
            st.tier_bytes[0].load(Ordering::Relaxed),
            FIB_UNIT,
            "release_run took back the 2-unit charge and left the 1-unit one"
        );
        let free_after_release = st.free_pages.load(Ordering::Relaxed);
        // Captured before the discard for the reason given on the first purge test.
        let region_bytes = (*w).region.bytes;
        let held_pages = usize::from((*w).pages_in_use);
        // Stand in for a run this window does not own.
        let charged = st.tier_bytes[0].load(Ordering::Relaxed);
        ArenaState::account(&st.tier_bytes[0], charged + OTHER_WINDOWS);

        // SAFETY: live window at the head of `st.windows`.
        st.purge(&mut *w, false);

        assert_eq!(
            st.tier_bytes[0].load(Ordering::Relaxed),
            OTHER_WINDOWS,
            "purge debited the surviving run and skipped the released one"
        );
        // The skipped run's pages must not move this counter a second time either; that credit belongs to
        // `release_run` ([arena_test-purge-debits-only-runs-t-4]), which already ran, and purge itself only ever debits `free_pages` once, inside
        // `untrack_window` ([arena_test-purge-debits-only-runs-t-5]).
        assert_eq!(
            st.free_pages.load(Ordering::Relaxed),
            free_after_release - (region_bytes / FIB_UNIT - held_pages),
            "only the window's own unused span comes off, not the released run's span again"
        );
        drain_windows(&mut st);
    }
}

#[test]
fn purge_forwards_recycle_to_the_discard() {
    let _s = serialise();
    // `purge(w, recycle)` ([arena_test-purge-forwards-recycle-t-1]) is the only way its callers reach `discard_window`'s spare arm ([arena_test-purge-forwards-recycle-t-1]), and two
    // of the six callsites pass `false` ([arena_test-purge-forwards-recycle-t-2], [arena_test-purge-forwards-recycle-t-2]). A purge that hardcoded either default would be
    // indistinguishable from correct without this. `trim` is set by hand because the *rule* that sets it is already
    // pinned by `prepare_window_sets_trim_only_after_eight_windows_over_the_initial_count`; re-driving nine windows
    // here would test that rule again rather than the forwarding.
    let mut st = ArenaState::new();
    unsafe {
        // A full window, because [arena_test-purge-forwards-recycle-t-3] demands `bytes == __fib_units * __fib_unit`. A grant cannot produce one:
        // `whole(0, 8)` goes through `reserve_run`, which picks layout 0 and provisions a 61440-byte window
        // (measured), so the arm would be unreachable for reasons unrelated to `recycle`.
        assert!(st.prepare_window(FIB_UNITS, MAX_RANK), "a full window must provision");
        let mut w = st.windows.expect("the window must be linked");
        // SAFETY: the head window, live, owner thread.
        let win = w.as_mut();
        assert_eq!(win.region.bytes, FIB_UNITS * FIB_UNIT, "the shape `[c171]` tests for");
        assert!(
            !win.trim,
            "`[c172]` must not have trimmed this one, so the write below is the only cause"
        );
        assert!(st.spare.base.is_null(), "the spare must start empty for the arm to be reachable");
        win.trim = true;

        // SAFETY: live window in `st.windows`.
        st.purge(win, true);

        // [arena_test-purge-forwards-recycle-t-4]: the backing moved to `spare` instead of being unbacked, so the region is still mapped.
        assert!(
            !st.spare.base.is_null() && st.spare.base == (*w.as_ptr()).region.base,
            "recycle: true must hand the region to the spare"
        );
        assert!(st.idle_window.is_some(), "and the object still went to the idle list");
        // `drop_spare` unbacks the aliased region and resets the field, so the spare mapping does not outlive
        // this test and bias a later `mapped_bytes` baseline.
        st.drop_spare();
        drain_windows(&mut st);
    }
}

// ========================================================================= U4 tail: cache_slot / take_slot / small
//
// The three close the small grant path: `small` picks the run, `take_slot` cuts a slot out of it, `cache_slot`
// returns one. They are driven through real grants, for the reason the purge tests above give - `cache_slot`
// can reach `purge`, which unmaps, so a hand-built window would fail `discard_window`'s list-membership
// assertion instead of testing anything.
//
// Measured on this board before being asserted (probed, not reasoned, because two of these three numbers are
// not what the arithmetic in `arena.hpp` suggests at a glance):
//   - class 41 grants capacity 1312, **stride 1312**, slots **24**, magazine 20, tier 1.
//   - class 3  grants capacity 96,   stride 96,    slots **42**.
//   The stride equals the capacity rather than capacity-plus-header because `FIB_HEAD` and `FIB_RZ` are both 0
//   on this profile (`config.rs`), so `stride_for` rounds `cls * 32` up from a zero header. The slot count is
//   then `bytes / stride` of the granted run, which is why it is *not* 128 or the obvious `pages * unit / stride`.
//   - a run granted on a fresh arena has `trim == false` and its window has `live_objects == 0`, because
//     `prepare_window` sets trim only after eight windows over the initial count ([arena_test-purge-forwards-recycle-t-5]). So
//     `Run::set` reports "not empty" for every free and `cache_slot` takes the caching arm by construction
//     unless a test forces the state.

/// The four tests below this point assert *stack-magazine* bookkeeping, so they are gated off under
/// `run-batch` rather than weakened. `BatchMagazine::refill` adopts a whole word ([arena_test-purge-forwards-recycle-t-6], upstream
/// [arena_test-purge-forwards-recycle-t-7]), which is the shape upstream itself asserts ([arena_test-purge-forwards-recycle-t-7], used == cached ?
/// 64 : 1`): the first grant leaves the run with `used` charged by the popcount and its bitmap word cleared.
/// Batch behaviour is covered by the `batch_*` tests in `runs_test.rs` and by the profile-agnostic eviction
/// test above, so gating here loses no coverage; it only declines to assert the wrong profile's numbers.
#[cfg(not(feature = "run-batch"))]
#[test]
fn small_grants_the_first_slot_of_a_new_run_and_lists_it() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let c = st.small(41, 40);
        assert!(!c.ptr.is_null(), "a fresh class is served by a new grant");
        assert_eq!(c.len, 1312, "the length is the run capacity, not the 40 bytes requested");
        let r = st.active[41].expect("[c173] leaves a run with free slots on the list");
        assert_eq!((*r.as_ptr()).address.cast_const(), c.ptr, "slot 0 is the payload base");
        assert_eq!((*r.as_ptr()).used, 1, "[c174] counted the one live slot");
        assert!((*r.as_ptr()).has(0), "[c175] marked slot 0 live");
        assert!(!(*r.as_ptr()).has(1), "and only slot 0");
        // allowed(0) for 24 slots is the 24 low bits ([arena_test-small-grants-the-first-s-1], `allowed(&self, word: usize)`), and taking
        // Kernighan's `bits & (bits - 1)`. The run is not batch-cached here because RUN_BATCH is off on
        // this profile ([arena_test-small-grants-the-first-s-2], `RUN_BATCH: bool`), so refill takes the plain write-back arm.
        assert_eq!((*r.as_ptr()).vacant_bits[0], 0x00ff_fffe, "24 slots minus the one granted");
        assert_eq!((*r.as_ptr()).vacant_bits[1], 0, "24 slots never reach word 1");
        assert_eq!(st.vacant[41], None, "[c176] had no representative to clear on a brand-new run");
        drain_windows(&mut st);
    }
}

/// See `small_grants_the_first_slot_of_a_new_run_and_lists_it`: under `run-batch` the adoption charge unlinks
/// the run on the first take, so the per-take `used` progression asserted here does not exist in that profile.
#[cfg(not(feature = "run-batch"))]
#[test]
fn take_slot_hands_out_every_slot_and_unlinks_the_run_when_none_remain() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let mut r = st.new_small(41).expect("a class-41 grant");
        let total = usize::from((*r.as_ptr()).slots);
        assert_eq!(total, 24, "setup: the measured slot count for this class");
        let mut seen = std::collections::HashSet::new();
        for i in 0..total {
            let c = st.take_slot(r.as_mut(), 0);
            assert!(!c.ptr.is_null(), "slot {i} of {total} must be grantable");
            assert!(seen.insert(c.ptr), "take {i} repeated an address");
            assert_eq!(usize::from((*r.as_ptr()).used), i + 1, "one unit counted per take");
        }
        assert_eq!(seen.len(), total, "every grant was distinct");
        assert_eq!(
            (*r.as_ptr()).vacant_bits[0] | (*r.as_ptr()).vacant_bits[1],
            0,
            "nothing left free"
        );
        assert_ne!(st.active[41], Some(r), "[c177] unlinked a run with no vacancy");
        assert!(!(*r.as_ptr()).listed, "and its own flag went with it");
        drain_windows(&mut st);
    }
}

/// Fill a granted run completely, then ask for one slot too many. Split out so `catch_unwind` covers only the
/// call that is supposed to complain, and the window teardown still runs in the release profile.
///
/// Only meaningful on the stack magazine. Under `run-batch` the first `take_slot` adoption clears the run's word
/// and moves ownership into the magazine ([arena_test-take-slot-hands-out-ever-1]), so this loop exhausts the bitmap after one take while
/// slots remain cached, and the assert below fires as setup rather than as the refusal it is meant to observe.
/// The same profile makes the `debug_assert` unreachable in the arm being tested, because `bits == 0` returns
/// `Chunk::EMPTY` before it. Gating loses no coverage: `batch_refill_adopts_a_whole_word_only_when_empty`
/// ([arena_test-take-slot-hands-out-ever-2]) asserts the adoption the stack profile does not have.
#[cfg(not(feature = "run-batch"))]
unsafe fn take_one_slot_too_many(st: &mut ArenaState) {
    let mut r = st.new_small(3).expect("a class-3 grant");
    // SAFETY: `r` came from `new_small` and is not otherwise borrowed here.
    unsafe {
        let r = r.as_mut();
        for _ in 0..usize::from(r.slots) {
            assert!(!st.take_slot(r, 0).ptr.is_null(), "setup: a fresh slot per take");
        }
        let c = st.take_slot(r, 0);
        assert!(c.ptr.is_null(), "release profile: refused rather than indexed past the bitmap");
        assert_eq!(c.len, 0, "and no length was invented either");
    }
}

#[test]
#[cfg(not(feature = "run-batch"))]
fn take_slot_refuses_a_run_that_has_no_vacancy() {
    // Deviation 1: upstream reads `countr_zero(0)` as 64 and produces slot 128, which is past both the
    // two-word bitmap and the 128-entry `live` array. Debug builds must say so out loud.
    let _s = serialise();
    let mut st = ArenaState::new();
    #[cfg(debug_assertions)]
    let complained = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        take_one_slot_too_many(&mut st);
    }))
    .is_err();
    #[cfg(not(debug_assertions))]
    let complained = {
        unsafe { take_one_slot_too_many(&mut st) };
        true
    };
    assert!(complained, "an exhausted run must not hand out slot 128");
    unsafe { drain_windows(&mut st) };
}

#[cfg_attr(debug_assertions, should_panic(expected = "outside the 129-entry active array"))]
#[test]
fn small_refuses_a_class_the_active_array_does_not_have() {
    // Deviation 1 of `small`: `cls` is a raw u8 against a 129-entry array. The release profile must refuse
    // without indexing, and without granting a run for a class that cannot exist.
    let _s = serialise();
    let mut st = ArenaState::new();
    let c = st.small(200, 64);
    assert!(c.ptr.is_null(), "release profile: refused, not indexed past");
    assert_eq!(c.len, 0);
    assert_eq!(st.window_count, 0, "a refused class must not map a window");
}

/// See `small_grants_the_first_slot_of_a_new_run_and_lists_it`: under `run-batch` the magazine is already full
/// of adopted bits, so `put` refuses and the bitmap-not-unchanged claim below is the wrong profile's.
#[cfg(not(feature = "run-batch"))]
#[test]
fn cache_slot_returns_a_slot_to_its_run_without_touching_the_window() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let a = st.small(41, 40);
        let b = st.small(41, 40);
        let mut r = st.active[41].expect("two takes leave the run listed");
        assert_ne!(a.ptr, b.ptr, "setup: two distinct slots");
        assert_eq!((*r.as_ptr()).used, 2, "setup: both counted live");
        let mag = usize::from((*r.as_ptr()).magazine);
        assert!(st.recent[mag].empty(), "setup: that magazine is untouched");
        let bits_before = (*r.as_ptr()).vacant_bits;
        assert!(st.cache_slot(b.ptr, r.as_mut(), 1), "[c178] is an unconditional true");
        assert!(!(*r.as_ptr()).has(1), "the liveness byte cleared");
        assert!(!st.recent[mag].empty(), "the slot went to its magazine");
        assert_eq!((*r.as_ptr()).used, 2, "a cached slot is not vacated, so used stands");
        assert_eq!(st.window_count, 1, "no purge: the window was not emptied");
        assert_eq!(
            (*r.as_ptr()).vacant_bits,
            bits_before,
            "the bitmap is unchanged, which is what distinguishes a cache from a vacate"
        );
        drain_windows(&mut st);
    }
}

/// See `small_grants_the_first_slot_of_a_new_run_and_lists_it`: under `run-batch` the grant adopts the run's
/// whole word, so `active[41]` no longer names the run this test needs to reach `cache_slot` with.
#[cfg(not(feature = "run-batch"))]
#[test]
fn cache_slot_purges_a_trimming_window_the_free_empties() {
    // Deviation 2 is the whole point of this test: `purge` is reached only when `Run::set` says the window
    // became empty, and `set` says that only when `r.trim` is set. A fresh arena is not trim-marked
    // (`prepare_window` sets it eight windows past the initial count, [arena_test-cache-slot-purges-a-trim-1]), so the state
    // this test needs is the one a *mature* arena is in, and it is forced rather than waited for.
    //
    // `live_objects` is then maintained by hand on both sides of the free, because `Run::set` is the only
    // writer and this is the sole callsite in the file that needs the counter to mean something. That makes
    // the purge arm observable while leaving `cache_slot`'s own decision (`set`'s return value) untouched:
    // the function still computes emptiness for itself, and the assertion below is about what it *did* with it.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let c = st.small(41, 40);
        let mut r = st.active[41].expect("listed after one take");
        let w = (*r.as_ptr()).window.expect("reserve_run fills .window");
        let base = (*w.as_ptr()).region.base;
        assert!(!(*r.as_ptr()).trim, "setup: a fresh window does not trim");
        (*r.as_ptr()).trim = true;
        (*w.as_ptr()).live_objects.store(1, Ordering::Relaxed);
        // The window has exactly one live object, which is the slot about to be freed.
        assert!(st.cache_slot(c.ptr, r.as_mut(), 0), "the free succeeds either way");
        assert_eq!(st.window_count, 0, "[c179] purged the emptied window whole");
        assert!(crate::region::lookup(base).is_null(), "and the purged region no longer resolves");
        let mag = usize::from((*r.as_ptr()).magazine);
        assert!(
            st.recent[mag].empty(),
            "nothing was cached on the purge arm, so the pile stays empty"
        );
        // Deliberately *not* asserted: the run's own vacancy bits. `purge` does not clear them, and the
        // C++ does not either. That is safe rather than sloppy, because a page handed back to the tree is
        // fully re-initialised before it can be granted again - `reserve_run` writes `*r = Run::new()`
        // ([arena_test-cache-slot-purges-a-trim-2], `Run::new()`), which erases a recycled run's vacant_bits, used, listed and parked
        // together. A run that is no longer in a live window has no reachable stale state.
    }
}

#[cfg_attr(debug_assertions, should_panic(expected = "has no window"))]
#[test]
fn cache_slot_without_a_window_stores_the_slot_rather_than_unmapping() {
    // Deviation 1 of `cache_slot`: upstream would dereference a null `r.window`. Unreachable for a run this
    // arena granted, so a hand-built run is the only way to reach the branch at all, and it is the branch
    // that decides whether a lost window becomes a wild unmap or an ordinary cache.
    let _s = serialise();
    let mut st = ArenaState::new();
    let runs = boxed_runs(1);
    let p = runs[0];
    unsafe {
        shape_run(&mut *p, p.cast::<u8>().wrapping_add(64), 1, 4);
        (*p).magazine = 0;
        (*p).window = None;
        (*p).used = 1;
        (*p).vacant_bits[0] = 0;
        assert!(st.cache_slot((*p).address, &mut *p, 0), "still reports success");
        assert!(!st.recent[0].empty(), "the slot went to store_slot, which needs no window");
        assert_eq!((*p).vacant_bits[0], 0, "and nothing was vacated behind it");
    }
    unsafe { free_runs(&runs) };
}

#[test]
fn cache_whole_parks_a_clean_run_on_its_rank_list() {
    // [arena_test-cache-whole-parks-a-clea-1]. Slot 0 is the whole grant; clearing it empties the run, and because the window is not
    // being trimmed (`trim` is false on a fresh grant, measured) `set` reports "not empty" and the run is
    // worth keeping: used back to 0, and on the parked list for `take_parked` to hand out again.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let c = st.whole(1, 8);
        assert!(!c.ptr.is_null(), "the rank-1 grant must succeed");
        let w = st.windows.expect("the grant must have provisioned a window");
        let page =
            (*w.as_ptr()).runs.iter().position(|r| r.address == c.ptr).expect("the grant's run");
        let r = &mut (*w.as_ptr()).runs[page];
        assert_eq!(
            r.tier, 0,
            "the tier comes from the requested size, so a small one is under the cap"
        );
        assert_eq!(r.used, 1, "the grant used its one slot");
        assert!(!r.parked, "setup: not parked yet");
        assert!(st.cache_whole(r), "`[c180]`");
        assert_eq!(r.used, 0, "`[c181]`");
        assert!(r.parked, "`[c182]` put it on the list");
        assert_eq!(st.parked_count[1], 1, "the rank counter rose");
        assert_eq!(
            st.parked[1].map(|p| p.as_ptr()),
            Some(core::ptr::from_mut(r)),
            "and it is the head of that rank's list"
        );
        assert_eq!(st.window_count, 1, "parking is not reclaiming: the window stays");
        assert!(st.hot.run.is_some(), "and the hot slot is left alone, as upstream `[c183]` does");
    }
}

#[test]
fn cache_whole_purges_when_clearing_the_slot_empties_a_trim_eligible_window() {
    // [arena_test-cache-whole-purges-when-1]. `Run::set` only reports emptiness when the window is trim eligible, so this is the one [arena_test-cache-whole-purges-when--1]
    // way the purge arm is reachable, and it is the arm the older notes meant when they said `cache_whole`
    // waited on `purge`. No assertion touches `r` after the call, and that is deliberate: upstream keeps the
    // runs inside the window ([arena_test-cache-whole-purges-when-2], `__fib_run runs[__fib_units]`), so once `purge` releases it [arena_test-cache-whole-purges-when--2]
    // this `&mut Run` points at freed memory. Everything asserted afterwards is arena state. That is
    // deviation 5 of the function, and reading `r` here would be testing freed memory rather than the port.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let c = st.whole(1, 8);
        let w = st.windows.expect("the grant must have provisioned a window");
        let page =
            (*w.as_ptr()).runs.iter().position(|r| r.address == c.ptr).expect("the grant's run");
        let before = st.window_count;
        // Upstream reaches this state from the reclaim path; nothing in the port sets it yet, so the test
        // does. `live_objects` 1 is "this slot is the window's last live object", which is what makes
        // clearing it report emptiness.
        (*w.as_ptr()).runs[page].trim = true;
        (*w.as_ptr()).live_objects.store(1, Ordering::Relaxed);
        let r = &mut (*w.as_ptr()).runs[page];
        assert_eq!(r.tier, 0, "so the tier test at `[c184]` cannot be what stops this path");
        let ret = st.cache_whole(r);
        assert!(ret, "the purge arm also reports true at `[c185]`");
        assert_eq!(st.window_count, before - 1, "purge ran, and discarded the window");
        assert_eq!(st.window_count, 0, "it was the only one");
        assert!(st.windows.is_none(), "and the list is empty behind it");
        assert_eq!(st.parked_count[1], 0, "the run was purged, never parked");
        assert!(st.parked[1].is_none(), "so the rank list is still empty");
        assert_eq!(
            st.tier_bytes[0].load(Ordering::Relaxed),
            0,
            "purge debits the tier from the node's span (`[c186]`)"
        );
        assert!(st.hot.run.is_none(), "evict dropped the reference `whole` armed at `[c187]`");
        assert!(!st.hot.available, "and the hot slot is not offered as usable");
    }
}

#[test]
fn cache_whole_refuses_tier_four() {
    // [arena_test-cache-whole-refuses-tier-1], first half. Cache policy, not correctness: a tier 4 run is large enough that a parked-list slot
    // is not worth it, and `take_parked` would walk a list holding multi-hundred-KB runs. Every `whole` grant
    // with a size above CLASS_HUGE lands here, because `whole` derives the tier from the *requested size*
    // ([arena_test-cache-whole-refuses-tier-2]) rather than from the extent it actually handed out.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let c = st.whole(4, 700_000);
        let w = st.windows.expect("the grant must have provisioned a window");
        let page =
            (*w.as_ptr()).runs.iter().position(|r| r.address == c.ptr).expect("the grant's run");
        let r = &mut (*w.as_ptr()).runs[page];
        assert_eq!(
            r.tier, 4,
            "700_000 is past CLASS_HUGE, so `[c188]` puts it in the refused tier"
        );
        assert!(!st.cache_whole(r), "`[c189]` refuses it");
        assert_eq!(r.used, 1, "and touches nothing: no clear, no park");
        assert!(!r.parked, "not parked");
        assert_eq!(st.parked_count[4], 0, "the rank counter stays down");
        assert!(st.parked[4].is_none(), "the rank list stays empty");
        assert_eq!(st.window_count, 1, "and the window is not purged");
    }
}

#[test]
fn cache_whole_refuses_a_rank_list_at_the_cap() {
    // [arena_test-cache-whole-refuses-a-ra-1], second half. Without this a rank's list grows without bound, which costs `take_parked` a linear
    // walk of everything parked at that rank.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let c = st.whole(1, 8);
        let w = st.windows.expect("the grant must have provisioned a window");
        let page =
            (*w.as_ptr()).runs.iter().position(|r| r.address == c.ptr).expect("the grant's run");
        let r = &mut (*w.as_ptr()).runs[page];
        assert_eq!(r.tier, 0, "so the tier test is not what rejects this");
        st.parked_count[1] = PARKED_LIMIT as u32;
        assert!(!st.cache_whole(r), "a list at the cap cannot take another");
        assert!(!r.parked, "refused before any state changed");
        assert_eq!(r.used, 1, "used stays as granted");
        assert_eq!(st.parked_count[1] as usize, PARKED_LIMIT, "and the cap is not overrun");
    }
}

#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "outside the 13-entry parked arrays"))]
fn cache_whole_refuses_a_rank_past_the_tables() {
    // Deviation 1: upstream indexes `parked_count[rank]` with the raw `u8` ([arena_test-cache-whole-refuses-a-ra-2]), which for a corrupted
    // rank reads up to 243 bytes past a 13-entry array. The bound is checked here rather than left to
    // `park`'s own test ([arena_test-cache-whole-refuses-a-ra-3]), because that one runs after [arena_test-cache-whole-refuses-a-ra-3] has already indexed. Debug
    // builds take the debug_assert path (the loud half, which is why nothing below it runs there); the
    // assertions are the release half.
    let _s = serialise();
    let mut st = ArenaState::new();
    let mut r = Run::new();
    r.rank = RANK_COUNT as u8;
    r.tier = 0;
    r.used = 3;
    assert!(!st.cache_whole(&mut r), "an out-of-range rank is refused");
    assert!(!r.parked, "and the run is not parked");
    assert_eq!(r.used, 3, "nothing was written");
    assert_eq!(st.window_count, 0, "and nothing was purged");
}

#[cfg_attr(
    debug_assertions,
    should_panic(expected = "cache_whole: whole-granted run has no window")
)]
#[test]
fn cache_whole_parks_a_windowless_run_and_reports_success() {
    // Deviation 2. A run whose window is gone cannot be shown empty, so it is not purgeable - and upstream
    // has no such run to worry about, because [arena_test-cache-whole-parks-a-wind-1] would dereference a null `r.window` and crash. The
    // port parks it instead, with `used` cleared, for the same reason `cache_slot` deviation 1 gives: the
    // caller's free succeeded either way, and a run that cannot be identified must not go back on a list
    // where `take_parked` would hand it out as reusable. `whole` never produces a windowless run, so
    // clearing the field is the only way to reach the branch.
    let _s = serialise();
    let mut st = ArenaState::new();
    let c = st.whole(1, 8);
    let w = st.windows.expect("the grant must have provisioned a window");
    let page = unsafe {
        (*w.as_ptr()).runs.iter().position(|r| r.address == c.ptr).expect("the grant's run")
    };
    unsafe {
        let r = &mut (*w.as_ptr()).runs[page];
        r.window = None;
        assert!(st.cache_whole(r), "`[c190]` still reports the run was taken");
        assert_eq!(r.used, 0, "parked clean rather than purged");
        assert!(r.parked, "and on the list");
        assert_eq!(st.parked_count[1], 1, "the counter rose for the rank");
        assert_eq!(st.window_count, 1, "and nothing was discarded for want of a window");
    }
}

#[test]
fn dedicated_grants_a_region_of_its_own_and_accounts_the_rounded_length() {
    // [arena_test-dedicated-grants-a-regio-1]. The grant goes on the `large` list and the accounting takes the *rounded* `bytes`
    // not the granted capacity. They coincide here only because this profile has `FIB_DIAGNOSTIC` 0; the
    // descriptor's own `region.bytes` is what `drop_direct` will later subtract, so the pair has to agree.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let c = st.dedicated(700_000);
        assert!(!c.ptr.is_null(), "a tier-4 request must be granted");
        assert_eq!(c.len, 720_896, "bin 19 rounds to a 32768 step, so 700_000 becomes 720_896");
        assert_eq!(
            st.mapped_bytes.load(Ordering::Relaxed),
            c.len,
            "mapped_bytes charges the rounded bytes, `[c191]`"
        );
        assert_eq!(
            st.tier_bytes[4].load(Ordering::Relaxed),
            c.len,
            "and the tier-4 counter charges the same amount, `[c192]`"
        );
        let d = st.large.expect("the grant must be linked into large");
        // The descriptor is metadata in a separate mapping from the range it describes, so the chunk
        // address is not the descriptor address. The link between them is `region.base`.
        assert_eq!(
            (*d.as_ptr()).region.base,
            c.ptr,
            "the head of large describes the granted range"
        );
        assert_eq!((*d.as_ptr()).capacity, c.len);
        assert_eq!((*d.as_ptr()).region.bytes, c.len, "the decrement key matches the increment");
        assert_eq!(
            (*d.as_ptr()).cache_bin,
            usize::try_from(ArenaState::bin(700_000)).unwrap(),
            "`[c193]` records the bin"
        );
        assert!(
            (*d.as_ptr()).live.load(Ordering::Relaxed),
            "`[c194]` marks it live before publishing"
        );
        assert!((*d.as_ptr()).prev.is_none(), "the head has no backward link");
        assert!((*d.as_ptr()).next.is_none(), "and it is the only entry");
        assert!(st.idle_direct.is_none(), "nothing was recycled");
    }
}

#[test]
fn dedicated_links_successive_grants_head_first() {
    // [arena_test-dedicated-links-successi-1]: push, back-link the old head, then re-point `large`. A `prev` that is left stale
    // would make `drop_direct` unlink the wrong node.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let a = st.dedicated(700_000);
        let da = st.large.expect("first grant links a descriptor");
        let b = st.dedicated(3_000_000);
        assert!(!a.ptr.is_null() && !b.ptr.is_null(), "both grants must succeed");
        let head = st.large.unwrap();
        assert_ne!(head.as_ptr(), da.as_ptr(), "the second grant re-points large");
        assert_eq!((*head.as_ptr()).region.base, b.ptr, "the newest grant is the head");
        let old = (*head.as_ptr()).next.expect("the previous grant is still reachable");
        assert_eq!(old.as_ptr(), da.as_ptr(), "and it is the first grant's descriptor");
        assert_eq!((*old.as_ptr()).region.base, a.ptr, "which still describes the first range");
        assert_eq!(
            (*old.as_ptr()).prev.map(|p| p.as_ptr()),
            Some(head.as_ptr()),
            "and the backward link points back at the head"
        );
        assert_eq!(
            st.mapped_bytes.load(Ordering::Relaxed),
            (*head.as_ptr()).region.bytes + (*old.as_ptr()).region.bytes,
            "both grants are charged, and the total is the sum of their own lengths"
        );
    }
}

#[test]
fn dedicated_reuses_a_cached_direct_of_sufficient_capacity() {
    // [arena_test-dedicated-reuses-a-cache-1]. The cache hit must not touch the mapping: no accounting change, no re-linking into
    // `large`, and the release store at [arena_test-dedicated-reuses-a-cache-2] is what makes the descriptor visible again to finders.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let first = st.dedicated(700_000);
        let d = st.large.unwrap();
        let bin = (*d.as_ptr()).cache_bin;
        // Hand the descriptor to the cache the way `release` eventually will; nothing populates
        // `direct_cache` yet, so the test does it directly.
        st.direct_cache[bin] = Some(d);
        st.large = None;
        let mapped = st.mapped_bytes.load(Ordering::Relaxed);
        let c = st.dedicated(700_000);
        assert_eq!(c.ptr, first.ptr, "the cached descriptor is handed back, not a fresh one");
        assert_eq!(c.len, first.len, "with the capacity it already had");
        assert!(st.direct_cache[bin].is_none(), "`[c195]` clears the bin before the capacity test");
        assert!(st.large.is_none(), "a cache hit does not re-link into large");
        assert_eq!(st.mapped_bytes.load(Ordering::Relaxed), mapped, "and does not re-account");
        assert!(
            (*d.as_ptr()).live.load(Ordering::Relaxed),
            "`[c196]` stores live=true with release ordering"
        );
    }
}

#[test]
fn dedicated_drops_a_cached_direct_that_is_too_small() {
    // [arena_test-dedicated-drops-a-cached-1]. Same bin is not the same as big enough: bin is only the power-of-two index, so 530_000
    // 600_000 share bin 19 while the first rounds to 557_056. The cached descriptor has to be retired
    // through `drop_direct` rather than handed out short.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let small = st.dedicated(530_000);
        assert_eq!(small.len, 557_056, "setup: 530_000 rounds down within bin 19's step");
        let d = st.large.unwrap();
        let bin = (*d.as_ptr()).cache_bin;
        assert_eq!(
            bin,
            usize::try_from(ArenaState::bin(600_000)).unwrap(),
            "both sizes share one bin"
        );
        st.direct_cache[bin] = Some(d);
        st.large = None;
        let c = st.dedicated(600_000);
        assert!(!c.ptr.is_null(), "the fresh grant must succeed");
        assert!(c.len >= 600_000, "the new grant fits, which the cached one could not");
        assert!(small.len < 600_000, "setup: the cached descriptor really was too small");
        assert_ne!(c.len, small.len, "so this is a differently sized grant, not the cached one");
        // Measured, and the reason the assertions below are about identity rather than difference: the drop
        // puts the descriptor on `idle_direct` ([arena_test-dedicated-drops-a-cached-2]), and the very next grant pops it back off ([arena_test-dedicated-drops-a-cached-2]
        // [arena_test-dedicated-drops-a-cached-3]), resets it, and re-backs it. So `d` and the new head are the same object, and its
        // capacity is the new one. `drop_direct` also unbacks, so the new range can even be the same
        // virtual address; pointer inequality proves nothing here, but the grant being large enough for
        // 600_000 while the cached capacity was not does prove the too-small descriptor was retired.
        assert_eq!((*d.as_ptr()).capacity, c.len, "the recycled descriptor carries the new grant");
        assert_eq!(c.len, 622_592, "bin 19's 32768 step rounds 600_000 up to 622_592");
        assert!(small.len < 600_000, "setup: what was cached really was too small");
        let head = st.large.expect("the fresh grant links into large");
        assert_eq!(head.as_ptr(), d.as_ptr(), "`[c197]` reused the idle descriptor");
        assert_eq!((*head.as_ptr()).region.base, c.ptr);
        assert!(st.idle_direct.is_none(), "the idle list was consumed");
    }
}

#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "is outside direct_cache"))]
fn dedicated_refuses_size_zero_before_indexing_the_cache() {
    // Deviation 1. `bin(0)` is `u32::MAX` by the signedness documented at [arena_test-dedicated-refuses-size-z-1], which
    // upstream would use to index a 64-entry array. The port bounds-checks first, so a zero request is a
    // refusal that leaves every list and counter untouched. Debug builds take the debug_assert path (the
    // loud half, which is why nothing below runs there); the assertions are the release half.
    let _s = serialise();
    let mut st = ArenaState::new();
    let c = st.dedicated(0);
    assert_eq!(c.ptr, core::ptr::null_mut(), "no grant");
    assert_eq!(c.len, 0);
    assert_eq!(st.mapped_bytes.load(Ordering::Relaxed), 0, "nothing accounted");
    assert!(st.large.is_none(), "nothing linked");
    assert!(st.idle_direct.is_none(), "nothing recycled");
    assert!(st.direct_cache.iter().all(|b| b.is_none()), "and no bin was read or written");
}

#[test]
fn dedicated_refuses_an_unmappable_request_and_parks_the_descriptor() {
    // [arena_test-dedicated-refuses-an-unm-1]. When `back` fails the descriptor is *not* discarded: it goes onto `idle_direct` for
    // reuse, which is why the failure path has to reset it rather than leak it. `mapped_bytes` must not
    // move, because nothing was mapped.
    let _s = serialise();
    let mut st = ArenaState::new();
    let before = st.mapped_bytes.load(Ordering::Relaxed);
    let c = st.dedicated(usize::MAX / 4);
    assert_eq!(c.ptr, core::ptr::null_mut(), "an exabyte-scale request cannot be backed");
    assert_eq!(
        st.mapped_bytes.load(Ordering::Relaxed),
        before,
        "the failed grant accounts nothing"
    );
    assert!(st.large.is_none(), "and links nothing into large");
    assert!(st.idle_direct.is_some(), "`[c198]` recycled the descriptor");
}

#[test]
fn drop_direct_unlinks_accounts_and_recycles() {
    // [arena_test-drop-direct-unlinks-acco-1], and the order the function documents: unpublish, unlink, account, unback, recycle.
    // Dropping the head of a two-element list proves the [arena_test-drop-direct-unlinks-acco-2] arm (head reassignment) and the [arena_test-drop-direct-unlinks-acco-2]
    // arm (fixing the successor's `prev`) at the same time.
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let _a = st.dedicated(700_000);
        let da = st.large.expect("first grant links a descriptor");
        let b = st.dedicated(3_000_000);
        let head = st.large.unwrap();
        let tail = (*head.as_ptr()).next.unwrap();
        assert_eq!((*head.as_ptr()).region.base, b.ptr, "b was granted last, so it is the head");
        assert_eq!(tail.as_ptr(), da.as_ptr(), "and a's descriptor is behind it");
        let a_bytes = (*tail.as_ptr()).region.bytes;
        let b_bytes = (*head.as_ptr()).region.bytes;
        assert_eq!(
            st.mapped_bytes.load(Ordering::Relaxed),
            a_bytes + b_bytes,
            "setup: both grants are charged"
        );
        st.drop_direct(head);
        assert_eq!(
            st.mapped_bytes.load(Ordering::Relaxed),
            a_bytes,
            "`[c199]` subtracts exactly what `[c200]` added"
        );
        assert_eq!(
            st.tier_bytes[4].load(Ordering::Relaxed),
            a_bytes,
            "`[c201]` does the same to the tier-4 counter"
        );
        assert_eq!(st.large.map(|p| p.as_ptr()), Some(tail.as_ptr()), "the successor becomes head");
        assert_eq!(
            (*tail.as_ptr()).prev,
            None,
            "and its backward link is cleared, not left pointing at the dropped node"
        );
        assert_eq!(st.idle_direct.map(|p| p.as_ptr()), Some(head.as_ptr()), "`[c202]`");
        // [arena_test-drop-direct-unlinks-acco-3] clears the *directory* entries; it does not touch `live`. Upstream's `__fib_publish`
        // ([arena_test-drop-direct-unlinks-acco-4]) writes only `__fib_regions`, and the release-store of `live=false`
        // belongs to `release` ([arena_test-drop-direct-unlinks-acco-5]). So a dropped-but-idle descriptor still reads live here
        // and that is faithful rather than a bug: reachability comes from the directory and the lists.
        assert!(
            (*head.as_ptr()).live.load(Ordering::Relaxed),
            "drop_direct unpublishes the region but leaves `live`, as upstream does"
        );
        // Dropping the remaining entry returns every counter to zero and leaves a two-long idle chain.
        st.drop_direct(st.large.unwrap());
        assert_eq!(st.mapped_bytes.load(Ordering::Relaxed), 0, "both charges are gone");
        assert_eq!(st.tier_bytes[4].load(Ordering::Relaxed), 0);
        assert!(st.large.is_none(), "the list is empty");
        let mut n = st.idle_direct;
        let mut count = 0;
        while let Some(q) = n {
            count += 1;
            n = (*q.as_ptr()).next;
        }
        assert_eq!(count, 2, "both descriptors are idle and chained");
    }
}

#[test]
fn drop_direct_of_the_only_entry_leaves_no_stale_links() {
    // The [arena_test-drop-direct-of-the-only-1] arm on its own: `prev` null means `large` itself moves, and with nothing behind it the [arena_test-drop-direct-of-the-only--1]
    // [arena_test-drop-direct-of-the-only-2] test must not run at all. [arena_test-drop-direct-of-the-only--2]
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let c = st.dedicated(700_000);
        let d = st.large.unwrap();
        let bytes = (*d.as_ptr()).region.bytes;
        st.drop_direct(d);
        assert!(st.large.is_none(), "`large = d.next`, and next was null");
        assert_eq!(st.mapped_bytes.load(Ordering::Relaxed), 0);
        assert_eq!(st.tier_bytes[4].load(Ordering::Relaxed), 0);
        assert_eq!(st.idle_direct.map(|p| p.as_ptr()), Some(d.as_ptr()));
        assert!((*d.as_ptr()).next.is_none(), "idle chain ends here");
        assert_eq!(bytes, c.len, "the accounting key is the granted length");
    }
}

// =========================================================================== U6a: forget_temporal / quarantine_run
//
// `forget_temporal` ([arena_test-drop-direct-of-the-only-3]) and `quarantine_run` ([arena_test-drop-direct-of-the-only-3]). Both are small enough [arena_test-drop-direct-of-the-only--3]
// state completely, and both were probed on the running code before any expectation below was written: the
// grant shape, the rank, the page, and the `can_reclaim` transitions are all observed values, not inferred
// from the C++. Where a deviation makes debug and release differ, the test follows
// `park_refuses_an_out_of_range_rank_without_touching_state` ([arena_test-drop-direct-of-the-only-4]): `should_panic` under [arena_test-drop-direct-of-the-only--4]
// `debug_assertions`, and the body asserts the release behaviour, which is the half that has to hold in the
// shipped binary.

/// `last.ptr` null is the documented legal input ([arena_test-drop-direct-of-the-only-5] is unconditional), so the memo is normalised [arena_test-drop-direct-of-the-only--5]
/// nothing is dereferenced. Upstream never reaches `forget_temporal` with a null memo - every call site is
/// behind `if ( last.ptr )` ([arena_test-drop-direct-of-the-only-6], [arena_test-drop-direct-of-the-only-6]) or an equality test ([arena_test-drop-direct-of-the-only-6]) - so this pins the port's own [arena_test-drop-direct-of-the-only--6]
/// total-function choice rather than a C++ path.
#[test]
fn forget_temporal_on_an_empty_memo_only_normalises_it() {
    // `st` is not `mut`: `forget_temporal` is a static function that takes only the memo, which is the
    // whole point of the null-memo case - no arena state is consulted, so a fresh arena is untouched by it.
    // The field is an `AtomicUsize` ([arena_test-forget-temporal-on-an-em-1]), read the way the accounting tests read it.
    let st = ArenaState::new();
    let mut last = Chunk { ptr: core::ptr::null_mut(), len: 4096 };
    unsafe { ArenaState::forget_temporal(&mut last) };
    assert!(last.ptr.is_null(), "the memo stays empty");
    assert_eq!(
        last.len, 0,
        "and the C++ `last = {{}}` clears the length too, not just the pointer"
    );
    assert_eq!(
        st.mapped_bytes.load(Ordering::Relaxed),
        0,
        "an empty memo cannot have touched the mapping"
    );
}

/// The window arm ([arena_test-forget-temporal-on-an-em-2]): a grant's `Run.temporal` is cleared and the memo is emptied, through the real
/// publication path. `new_small(41)` yields rank 4 at page 0 with `node != 0`, measured; the address it
/// returns is one `region::lookup` resolves, which is what makes this end to end rather than a hand-made
/// fixture.
#[test]
fn forget_temporal_clears_the_run_flag_through_a_real_grant() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.new_small(41).expect("a class-41 grant");
        let run = &mut *r.as_ptr();
        run.temporal = true;
        let addr = run.address;
        // Set by the test, because the grant path that would set it (`launder`, [arena_test-forget-temporal-clears-t-1]) is still ahead of
        // U6a. Asserting it here is what makes the later assertion non-vacuous.
        assert!(
            !crate::region::lookup(addr.cast_const()).is_null(),
            "the fixture relies on the grant address resolving, which is the same fact the lookup in \
             forget_temporal depends on"
        );

        let mut last = Chunk { ptr: addr, len: 1024 };
        ArenaState::forget_temporal(&mut last);

        assert!(!(*r.as_ptr()).temporal, "the run that carries last.ptr loses its temporal flag");
        assert!(last.ptr.is_null() && last.len == 0, "`[c203]` empties the memo unconditionally");
        // Only the flag on this run changed: the grant is still listed and still owns its node, because
        // clearing a memo flag is not a release.
        assert_ne!((*r.as_ptr()).node, 0, "forgetting the memo does not release the run");
        drain_windows(&mut st);
    }
}

/// A pointer that resolves to no region cannot have its flag cleared. The port still performs the caller's
/// intent - forgetting the entry - and skips only the write. Debug builds hear about it; release builds
/// complete, and the memo still ends empty, which is the part the grant path depends on.
#[test]
#[cfg_attr(
    debug_assertions,
    should_panic(expected = "forget_temporal: last.ptr did not resolve to a region")
)]
fn forget_temporal_on_an_unresolvable_pointer_still_clears_the_memo() {
    let st = ArenaState::new();
    // Deliberately not inside any reservation, so `lookup` returns null. Derived from a live address rather
    // than a bare integer literal so it is a plausible pointer a stale memo could hold.
    let bogus = (&raw const st as usize ^ 0x5555_5555_0000_0000) as *mut u8;
    assert!(
        crate::region::lookup(bogus.cast_const()).is_null(),
        "the whole point of the fixture: this address must not resolve"
    );
    let mut last = Chunk { ptr: bogus, len: 8 };
    unsafe { ArenaState::forget_temporal(&mut last) };
    assert!(last.ptr.is_null() && last.len == 0, "release: the memo is forgotten regardless");
}

/// `quarantine_run` ([arena_test-forget-temporal-on-an-un-1]) makes the run the sole occupant of its rank slot. One entry per rank
/// ([arena_test-forget-temporal-on-an-un-2]) is the invariant this pins: a second install at the same rank must not coexist.
#[test]
fn quarantine_run_makes_the_run_the_head_of_its_rank() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.new_small(41).expect("a grant");
        let rank = usize::from((*r.as_ptr()).rank);
        assert_eq!(st.quarantined[rank], None, "a fresh arena has an empty quarantine");
        st.quarantine_run(&mut *r.as_ptr());
        assert_eq!(
            st.quarantined[rank].map(|p| p.as_ptr()),
            Some(r.as_ptr()),
            "the run is now the quarantined head for its own rank"
        );
        // Quarantining is a deferral, not a release: the run still owns its tree node.
        assert_ne!(
            (*r.as_ptr()).node,
            0,
            "the head must still hold its node, or there is nothing to defer"
        );
        drain_windows(&mut st);
    }
}

/// The behaviour the function exists for, measured rather than assumed: installing `r` releases whatever it
/// displaced, and that release is what returns the displaced run's memory to the tree. Also pins the
/// ordering consequence - while `r1` is the head, `can_reclaim` refuses its range, and once `r2` displaces
/// it the same range becomes reclaimable again. That flip is the whole reason `can_reclaim`
/// ([arena_test-quarantine-run-makes-the-1]) tests `quarantined[r.rank] == &r`.
#[test]
fn quarantine_run_releases_the_displaced_head_and_undoes_its_reclaim_block() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r1 = st.new_small(41).expect("first grant");
        let (w1, at1, _u1) = grant_of(r1);
        let rank = usize::from((*r1.as_ptr()).rank);

        assert!(st.can_reclaim(&*w1, at1, at1 + 1), "an ordinary run's page range is reclaimable");
        st.quarantine_run(&mut *r1.as_ptr());
        assert!(
            !st.can_reclaim(&*w1, at1, at1 + 1),
            "being the quarantined head is itself a reclaim blocker, which is the deferral upstream \
             `[c204]` exists to provide"
        );

        let r2 = st.new_small(41).expect("second grant, same rank");
        assert_eq!(usize::from((*r2.as_ptr()).rank), rank, "both grants are rank {rank}");
        let (w2, at2, _u2) = grant_of(r2);
        st.quarantine_run(&mut *r2.as_ptr());

        assert_eq!(st.quarantined[rank].map(|p| p.as_ptr()), Some(r2.as_ptr()), "r2 replaced r1");
        assert_eq!(
            (*r1.as_ptr()).node,
            0,
            "the displaced run lost its node: release_run ran on it"
        );
        assert!(
            st.can_reclaim(&*w1, at1, at1 + 1),
            "and its page range became reclaimable again, so the deferral ended exactly when it was displaced"
        );
        // r2 is now the blocker for its own range.
        assert!(!st.can_reclaim(&*w2, at2, at2 + 1), "the new head defers its own range");
        drain_windows(&mut st);
    }
}

/// Deviation 1: `r.rank` is a raw `u8` and upstream indexes `quarantined` unchecked ([arena_test-quarantine-run-releases-1]), which would [arena_test-quarantine-run-releases--1]
/// read and write past a 13-entry array. Here a run that cannot name a slot cannot occupy one, so the
/// whole operation is inert - including for the neighbouring slot, which an off-by-one would corrupt.
#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "quarantine_run: rank"))]
fn quarantine_run_refuses_a_rank_outside_the_array() {
    let mut st = ArenaState::new();
    let runs = boxed_runs(1);
    let p = runs[0];
    unsafe {
        (*p).rank = RANK_COUNT as u8;
        st.quarantine_run(&mut *p);
        // The load-bearing witness is the array itself: the guard returns before the indexed read and write
        // at [arena_test-quarantine-run-refuses-a-1]/[arena_test-quarantine-run-refuses-a-1], so every entry must still be empty. Note this is also what keeps release safe by
        // construction - `quarantined` is a plain Rust array, so removing the guard would turn the release
        // path into an index-out-of-bounds panic rather than silent corruption.
        for (i, slot) in st.quarantined.iter().enumerate() {
            assert_eq!(*slot, None, "slot {i} untouched: a refused rank must not write any entry");
        }
        // Deliberately no claim about the run having "not been released". A boxed synthetic run starts at
        // `node: 0` ([arena_test-quarantine-run-refuses-a-2]), and `release_run_for` ([arena_test-quarantine-run-refuses-a-2]) already refuses a node-0 run on
        // its own account ([arena_test-quarantine-run-refuses-a-3]), so that field would read unchanged whether or not the rank guard
        // existed. Asserting it would be a test that passes for the wrong reason; the displacement release
        // behaviour is covered by `quarantine_run_releases_the_displaced_head_and_undoes_its_reclaim_block`
        // instead, on a real grant that does hold a node.
    }
    unsafe { free_runs(&runs) };
}

/// Deviation 2: re-quarantining the current head would have upstream call `release_run` on the very run
/// whose `&mut` this function holds, which is aliasing rather than merely pointless. Refusing it keeps the
/// caller's borrow sound, and the observable release-profile consequence is that the run keeps its node.
#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "already quarantined this run"))]
fn quarantine_run_does_not_release_a_run_it_already_holds() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let r = st.new_small(41).expect("a grant");
        let rank = usize::from((*r.as_ptr()).rank);
        st.quarantine_run(&mut *r.as_ptr());
        let node_after_first = (*r.as_ptr()).node;
        assert_ne!(node_after_first, 0, "head after the first quarantine");
        st.quarantine_run(&mut *r.as_ptr());
        assert_eq!(
            (*r.as_ptr()).node,
            node_after_first,
            "release: the identity case is inert, so the run was not released out from under its own borrow"
        );
        assert_eq!(
            st.quarantined[rank].map(|p| p.as_ptr()),
            Some(r.as_ptr()),
            "and it is still the head"
        );
        drain_windows(&mut st);
    }
}

// ========================================================================= U6b: release
//
// `release` ([arena_test-quarantine-run-does-not-1]) is the free path, and these tests drive it through grants the arena [arena_test-quarantine-run-does-not--1]
// actually made rather than hand-built runs, for the reason `dedicated_grants_a_region_of_its_own_and_accounts_the_rounded_length`
// gives: a synthetic descriptor can be made to agree with whatever the code under test does, while a real
// one cannot. Every case below starts from `dedicated` or `whole`/`new_small` on a `prepare_window`'d
// arena, so the region, the owner token, the page markers and the run fields all come from production.

/// Release a pointer that resolves to no reservation at all. This is the [arena_test-quarantine-run-does-not-2] answer, and it is the [arena_test-quarantine-run-does-not--2]
/// only way `free` on a foreign pointer can be observed: there is no region to inspect, so the function
/// must decide from the lookup alone.
#[test]
fn release_refuses_a_pointer_in_no_reservation() {
    let _s = serialise();
    let mut st = ArenaState::new();
    assert!(!st.release(core::ptr::null_mut(), 0, false, None), "null is not ours");
    let bogus = 0x1000usize as *mut u8;
    assert!(!st.release(bogus, 0, false, None), "an unmapped address is not ours either");
    // Nothing was claimed, so no state moved at all. This is the witness that the early return
    // precedes the [arena_test-release-refuses-a-pointe-1] hot-slot clear rather than following it.
    st.hot.ptr = bogus;
    assert!(!st.release(bogus, 0, false, None), "still not ours");
    assert!(!st.hot.ptr.is_null(), "a refused free must not touch the hot slot");
}

/// A region owned by another arena is refused, and refused without disturbing the owner. Upstream's
/// `range->owner != this` ([arena_test-release-refuses-a-pointe-2]) is the whole of the cross-arena protection, so this is the case that
/// pins it: were the test dropped, `b` would be able to move `a`'s descriptor onto its own free cache.
#[test]
fn release_refuses_a_region_owned_by_another_arena() {
    let _s = serialise();
    let mut a = ArenaState::new();
    let mut b = ArenaState::new();
    unsafe {
        let c = a.dedicated(700_000);
        assert!(!c.ptr.is_null(), "the owner must have been granted");
        assert!(!b.release(c.ptr, c.len, false, None), "the other arena must refuse it");
        let d = &*direct_of(crate::region::lookup(c.ptr).cast_mut());
        assert!(d.live.load(Ordering::Acquire), "and the refusal must not mark it freed");
        assert!(b.direct_cache.iter().all(|x| x.is_none()), "no bin of b may name it");
        assert!(b.retired_direct.is_none(), "nor may its retired slot");
        assert!(a.release(c.ptr, c.len, false, None), "the owner accepts the same free");
    }
}

/// The direct path, end to end: [arena_test-release-refuses-a-region-1]'s two tests, then [arena_test-release-refuses-a-region-1].
///
/// The interesting half is what a *second* free of the same direct does. The descriptor stays findable
/// once cached - `drop_direct` unlinks the region but nothing clears `live` but this function - so a
/// double free has to be stopped by the liveness byte and not by the lookup.
#[test]
fn release_on_a_direct_grant_caches_it_and_refuses_a_second_free() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let c = st.dedicated(700_000);
        let bin = (*direct_of(crate::region::lookup(c.ptr).cast_mut())).cache_bin;
        assert_eq!(bin, 19, "the request rounds to bin 19, which is what the cache index is");
        assert!(st.release(c.ptr, c.len, false, None), "the owner's free is accepted");
        let d = &*direct_of(crate::region::lookup(c.ptr).cast_mut());
        assert!(!d.live.load(Ordering::Acquire), "`[c205]` cleared liveness");
        assert!(!d.temporal, "`[c206]` cleared the temporal flag");
        // The cached handle is the metadata descriptor, which is a different mapping from the payload
        // `c.ptr` names, so the comparison has to go through `direct_of` rather than the chunk pointer.
        assert_eq!(
            st.direct_cache[bin].map(|p| p.as_ptr()),
            Some(direct_of(crate::region::lookup(c.ptr).cast_mut()).cast_mut()),
            "`[c207]` cached this exact descriptor"
        );
        assert!(
            !st.release(c.ptr, c.len, false, None),
            "a second free of a dead direct is refused"
        );
        // The [arena_test-release-on-a-direct-gran-1] base test: an interior pointer resolves to the same region but is not its base.
        assert!(st.direct_cache[bin].is_some(), "the refusal above left the cache alone");
    }
}

/// [arena_test-release-on-a-direct-gran-2]'s base equality is the only thing separating a direct grant from an interior pointer into it.
/// A window run gets this protection from `index`; a direct has one slot at its base and no index to
/// consult, so the pointer must match exactly or the free is not ours.
#[test]
fn release_refuses_an_interior_pointer_into_a_direct() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let c = st.dedicated(700_000);
        assert!(
            !st.release(c.ptr.add(4096), c.len, false, None),
            "an interior address is not the grant"
        );
        let d = &*direct_of(crate::region::lookup(c.ptr).cast_mut());
        assert!(d.live.load(Ordering::Acquire), "and the refusal leaves it live");
        assert!(st.direct_cache.iter().all(|x| x.is_none()), "nothing was cached");
        assert!(st.release(c.ptr, c.len, false, None), "the real base is accepted");
    }
}

/// A retiring direct goes to the single `retired_direct` slot ([arena_test-release-refuses-an-inter-1]), not to the size cache
/// a second retirement displaces the first by dropping it. Both halves matter: taking the bin path
/// instead would make the object immediately reusable, which is exactly what a retire request forbids.
#[test]
fn release_retiring_a_direct_parks_it_aside_and_displaces_the_previous_one() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let first = st.dedicated(700_000);
        assert!(st.release(first.ptr, first.len, true, None), "a retiring free is accepted");
        assert_eq!(
            st.retired_direct.map(|p| p.as_ptr()),
            Some(direct_of(crate::region::lookup(first.ptr).cast_mut()).cast_mut()),
            "`[c208]` recorded this descriptor"
        );
        assert!(st.direct_cache.iter().all(|x| x.is_none()), "and did not put it in a bin");
        let second = st.dedicated(3_000_000);
        let first_d = direct_of(crate::region::lookup(first.ptr).cast_mut()).cast_mut();
        let second_d = direct_of(crate::region::lookup(second.ptr).cast_mut()).cast_mut();
        assert!(st.release(second.ptr, second.len, true, None), "second retiring free");
        assert_eq!(st.retired_direct.map(|p| p.as_ptr()), Some(second_d), "`[c209]` replaced it");
        assert!(!(*first_d).live.load(Ordering::Acquire), "the first stayed freed");
        // The witness that the displaced descriptor really was released, and not merely unlisted from
        // the retired slot: drop_direct splices it out of the doubly-linked large list and debits
        // mapped_bytes, as its own doc records; neither of which any other branch of release does.
        let mut cur = st.large;
        let mut seen = 0usize;
        let mut found_first = false;
        while let Some(q) = cur {
            seen += 1;
            if q.as_ptr() == first_d {
                found_first = true;
            }
            cur = q.as_ref().next;
        }
        assert_eq!(seen, 1, "only the second direct is still on the large list");
        assert!(!found_first, "`[c210]` dropped the displaced descriptor through drop_direct");
    }
}

/// [arena_test-release-retiring-a-direc-1]: a frozen direct is dropped instead of cached. Upstream reads the flag twice here
/// the second read is what decides; the port reads it from the descriptor's own region.
#[test]
fn release_drops_a_frozen_direct_instead_of_caching_it() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let c = st.dedicated(700_000);
        let d = &mut *direct_of(crate::region::lookup(c.ptr).cast_mut()).cast_mut();
        d.region.frozen.store(true, Ordering::Relaxed);
        let before = st.mapped_bytes.load(Ordering::Relaxed);
        assert!(st.release(c.ptr, c.len, false, None), "a frozen direct is still accepted");
        assert!(st.direct_cache.iter().all(|x| x.is_none()), "but it is not cached");
        assert!(
            st.mapped_bytes.load(Ordering::Relaxed) < before,
            "`drop_direct` released the mapping, which is why mapped_bytes fell"
        );
    }
}

/// Deviation 5. Upstream subscripts `direct_cache[d.cache_bin]` unguarded ([arena_test-release-drops-a-frozen-d-1]); a bin outside the
/// 64-entry array is an out-of-bounds write in the C++. The port refuses it and drops the descriptor,
/// so the debug build asserts and the release build still frees correctly.
#[cfg_attr(debug_assertions, should_panic(expected = "outside the 64-entry cache"))]
#[test]
fn release_refuses_a_cache_bin_outside_the_array() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let c = st.dedicated(700_000);
        let d = &mut *direct_of(crate::region::lookup(c.ptr).cast_mut()).cast_mut();
        d.cache_bin = DIRECT_CACHE_BINS;
        // In a release build this returns true after dropping the direct; in debug it asserts first.
        let _ = st.release(c.ptr, c.len, false, None);
    }
}

/// The window path, end to end on a whole grant: [arena_test-release-refuses-a-cache-1] locate the run, [arena_test-release-refuses-a-cache-1] drops the hot [arena_test-release-refuses-a-cache--1]
/// slot, [arena_test-release-refuses-a-cache-2] clears the only slot, and because the run is unclassed and tier 2 the [arena_test-release-refuses-a-cache-2] park branch [arena_test-release-refuses-a-cache--2]
/// takes it. The second free must fail on `has` rather than silently re-park the same run.
#[test]
fn release_of_a_whole_grant_parks_the_run_and_invalidates_the_hot_slot() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        assert!(st.prepare_window(FIB_UNITS, 0), "need a real window");
        let ch = st.whole(0, 8192);
        assert!(!ch.ptr.is_null(), "rank 0 must grant");
        let reg = NonNull::new(crate::region::lookup(ch.ptr).cast_mut()).unwrap();
        let vw = window_of(reg.as_ptr()).cast_mut();
        let rp = ArenaState::run_at(&mut *vw, ch.ptr).expect("the grant located a run");
        let rank = usize::from(crate::topology::TOPOLOGY.nodes[usize::from(rp.as_ref().node)].rank);
        assert_eq!(rp.as_ref().cls, 0, "a whole grant is unclassed");
        assert_eq!(rp.as_ref().slots, 1, "and has exactly one slot");
        assert_eq!(rp.as_ref().used, 1, "which is live");

        // [arena_test-release-of-a-whole-grant-1]. Park the pointer in the hot slot so the clear is observable, and give the temporal
        // memo a value that is not ours so the park path cannot be confused with a memo drop.
        st.hot.ptr = ch.ptr;
        st.last_temporal[0] = Chunk { ptr: 0x1234 as *mut u8, len: 1 };

        assert!(st.release(ch.ptr, ch.len, false, None), "the arena frees its own grant");
        assert_eq!(rp.as_ref().used, 0, "`[c211]` debited the run");
        assert!(!rp.as_ref().has(0), "`[c212]` cleared the slot");
        assert!(st.hot.ptr.is_null(), "`[c213]` invalidated the hot slot");
        assert_eq!(
            st.last_temporal[0].ptr as usize, 0x1234,
            "the memo did not name this pointer, so `[c214]` must leave it alone"
        );
        assert_eq!(
            st.parked[rank].map(|p| p.as_ptr()),
            Some(rp.as_ptr()),
            "`[c215]` parked the run on its rank"
        );
        assert!(st.quarantined[rank].is_none(), "and did not quarantine it");
        assert!(
            !st.release(ch.ptr, ch.len, false, None),
            "a second free is refused: the slot is no longer live, which is the `[c216]` test doing the work"
        );
        drain_windows(&mut st);
    }
}

/// [arena_test-release-of-a-whole-grant-2] excludes tier 4, so a huge whole grant reaches [arena_test-release-of-a-whole-grant-2] and `TOMBSTONE_HUGE` quarantines it
/// without any retire request. This is the branch that makes the tombstone constants load-bearing, and
/// it is the reason U6b needed them at all.
#[test]
fn release_quarantines_a_huge_whole_grant_without_being_asked_to() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        assert!(st.prepare_window(FIB_UNITS, 0), "need a real window");
        let ch = st.whole(10, 300_000);
        assert!(!ch.ptr.is_null(), "rank 10 must grant a huge run");
        let reg = NonNull::new(crate::region::lookup(ch.ptr).cast_mut()).unwrap();
        let vw = window_of(reg.as_ptr()).cast_mut();
        let rp = ArenaState::run_at(&mut *vw, ch.ptr).expect("the grant located a run");
        let rank = usize::from(rp.as_ref().rank);
        assert!(usize::from(rp.as_ref().tier) >= 3, "the request must land in a tombstone tier");

        assert!(st.release(ch.ptr, ch.len, false, None), "accepted");
        assert_eq!(
            st.quarantined[rank].map(|p| p.as_ptr()),
            Some(rp.as_ptr()),
            "`[c217]` quarantined it on `[c218]`'s tier clause, not on `retire`"
        );
        assert!(st.parked[rank].is_none(), "a quarantined run is not also parked");
        drain_windows(&mut st);
    }
}

/// Measured, and the reason the tombstone `tier == 3` clause at [arena_test-release-quarantines-a-hu-1] cannot decide anything here: a
/// tier-3 whole grant is taken by the [arena_test-release-quarantines-a-hu-2] park branch first, because `tier <= 3` passes
/// `PER_CLASS_FREE_CACHE` holds. The test pins the *actual* outcome rather than the one the constant
/// appears to ask for, so a future change to either flag shows up here instead of as a silent
/// behavioural flip.
#[test]
fn release_parks_a_large_whole_grant_rather_than_quarantining_it() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        assert!(st.prepare_window(FIB_UNITS, 0), "need a real window");
        let ch = st.whole(8, 40_000);
        assert!(!ch.ptr.is_null(), "rank 8 must grant");
        let reg = NonNull::new(crate::region::lookup(ch.ptr).cast_mut()).unwrap();
        let vw = window_of(reg.as_ptr()).cast_mut();
        let rp = ArenaState::run_at(&mut *vw, ch.ptr).expect("the grant located a run");
        let rank = usize::from(rp.as_ref().rank);
        assert_eq!(rp.as_ref().tier, 3, "this must really be the large tier");
        const _: () =
            assert!(crate::config::TOMBSTONE_LARGE, "the profile does ask for large tombstones");

        assert!(st.release(ch.ptr, ch.len, false, None), "accepted");
        assert_eq!(
            st.parked[rank].map(|p| p.as_ptr()),
            Some(rp.as_ptr()),
            "`[c219]` won: the run is parked"
        );
        assert!(st.quarantined[rank].is_none(), "so `[c220]` never ran for it");
        drain_windows(&mut st);
    }
}

/// [arena_test-release-parks-a-large-wh-1]: once a rank's parked list is at `parked_limit` a release stops growing it and goes back
/// to releasing the run. `release_run_for` returning the pages is what makes this visible, so the test
/// reads `pages_in_use` rather than trusting a list.
#[test]
fn release_releases_instead_of_parking_when_the_rank_is_at_the_limit() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        assert!(st.prepare_window(FIB_UNITS, 0), "need a real window");
        let ch = st.whole(0, 4096);
        let reg = NonNull::new(crate::region::lookup(ch.ptr).cast_mut()).unwrap();
        let vw = window_of(reg.as_ptr()).cast_mut();
        let rp = ArenaState::run_at(&mut *vw, ch.ptr).expect("the grant located a run");
        let rank = usize::from(crate::topology::TOPOLOGY.nodes[usize::from(rp.as_ref().node)].rank);
        st.parked_count[rank] = PARKED_LIMIT as u32;

        assert!(st.release(ch.ptr, ch.len, false, None), "accepted");
        assert!(st.parked[rank].is_none(), "`[c221]` must not have parked it");
        assert_eq!((*vw).pages_in_use, 0, "`[c222]`'s release_run returned the grant's pages");
        drain_windows(&mut st);
    }
}

/// [arena_test-release-releases-instead-1] with `retire` set: a retiring whole grant quarantines at any tombstone tier, including tier 2
/// where no flag asks for it. The `retire` half of [arena_test-release-releases-instead-2] is what fires, and the run must not be parked.
#[test]
fn release_retiring_a_whole_grant_quarantines_it() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        assert!(st.prepare_window(FIB_UNITS, 0), "need a real window");
        let ch = st.whole(1, 8192);
        let reg = NonNull::new(crate::region::lookup(ch.ptr).cast_mut()).unwrap();
        let vw = window_of(reg.as_ptr()).cast_mut();
        let rp = ArenaState::run_at(&mut *vw, ch.ptr).expect("the grant located a run");
        let rank = usize::from(rp.as_ref().rank);
        assert!(st.release(ch.ptr, ch.len, true, None), "retiring free accepted");
        assert_eq!(
            st.quarantined[rank].map(|p| p.as_ptr()),
            Some(rp.as_ptr()),
            "`[c223]`'s `retire` clause fired"
        );
        assert!(st.parked[rank].is_none(), "`[c224]`'s branch was skipped because retire is set");
        drain_windows(&mut st);
    }
}

/// A classed run whose last user goes, with another run already representing the class, is redundant:
/// [arena_test-release-retiring-a-whole-1] release it rather than keep two idle runs for one size. `runs_in_use` falling is the
/// witness - it is `release_run_for`'s own debit - and `listed` going false is `unlink_run`'s.
#[test]
fn release_releases_a_classed_run_that_duplicates_its_class_vacant_entry() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        assert!(st.prepare_window(FIB_UNITS, 0), "need a real window");
        let mut rp = st.new_small(5).expect("class 5 must be grantable");
        let cls = usize::from(rp.as_ref().cls);
        let slots = usize::from(rp.as_ref().slots);
        let winp = rp.as_ref().window.expect("a granted run names its window");
        for i in 0..slots {
            rp.as_mut().live[i].store(1, Ordering::Release);
        }
        rp.as_mut().used = 1;
        rp.as_mut().retired = 0;
        rp.as_mut().vacant_bits = [0, 0];
        // A different run already represents the class, which is what makes this one redundant.
        let mut other = Run::new();
        other.cls = cls as u8;
        let otherp: *mut Run = &raw mut other;
        st.vacant[cls] = Some(NonNull::new(otherp).unwrap());
        let base = rp.as_ref().address;
        let stride = usize::from(rp.as_ref().stride);

        assert!(st.release(base.add(stride), 0, false, None), "accepted");
        assert_eq!(rp.as_ref().used, 0, "`[c225]` debited the last user");
        assert_eq!(rp.as_ref().vacant_bits[0], 1 << 1, "`[c226]` set the freed slot bit");
        assert!(!rp.as_ref().listed, "and `release_run_for` unlinked it");
        assert_eq!(
            (*winp.as_ptr()).runs_in_use,
            0,
            "`[c227]` really returned this run to the tree"
        );
        // Clear the competitor before its stack slot goes away, so no later step can follow a dangling
        // `vacant` entry while the arena tears down.
        st.vacant[cls] = None;
        drain_windows(&mut st);
    }
}

/// [arena_test-release-releases-a-class-1]: an idle run that is the first to represent its class becomes the class's vacant entry
/// stays listed. This is the other side of the previous test - same shape, no competitor, different
/// outcome - so the pair shows the `vacant[cls] != r` disambiguation in [arena_test-release-releases-a-class-2] is doing real work.
#[test]
fn release_makes_an_idle_classed_run_the_vacant_entry_for_its_class() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        assert!(st.prepare_window(FIB_UNITS, 0), "need a real window");
        let mut rp = st.new_small(9).expect("class 9 must be grantable");
        let cls = usize::from(rp.as_ref().cls);
        let slots = usize::from(rp.as_ref().slots);
        for i in 0..slots {
            rp.as_mut().live[i].store(1, Ordering::Release);
        }
        rp.as_mut().used = 1;
        rp.as_mut().retired = 0;
        rp.as_mut().vacant_bits = [0, 0];
        assert!(st.vacant[cls].is_none(), "the class starts unrepresented");
        let base = rp.as_ref().address;
        let stride = usize::from(rp.as_ref().stride);

        assert!(st.release(base.add(stride), 0, false, None), "accepted");
        assert_eq!(rp.as_ref().used, 0, "`[c228]` debited the last user");
        assert_eq!(
            st.vacant[cls].map(|p| p.as_ptr()),
            Some(rp.as_ptr()),
            "`[c229]` recorded this run as its class's vacant entry"
        );
        assert!(rp.as_ref().listed, "`[c230]` left it listed, since it is still usable");
        drain_windows(&mut st);
    }
}

/// [arena_test-release-makes-an-idle-cl-1]: a run that still has live work and is not on any list gets re-listed. Unlisting it first is
/// the only way to reach the branch, and `unlink_run` is the production way to do it.
#[test]
fn release_re_lists_a_classed_run_that_still_has_live_slots() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        assert!(st.prepare_window(FIB_UNITS, 0), "need a real window");
        let mut rp = st.new_small(5).expect("class 5 must be grantable");
        let slots = usize::from(rp.as_ref().slots);
        for i in 0..slots {
            rp.as_mut().live[i].store(1, Ordering::Release);
        }
        // Two users, so one free leaves the run busy and short of its slot count.
        rp.as_mut().used = 2;
        rp.as_mut().retired = 0;
        rp.as_mut().vacant_bits = [0, 0];
        assert!(rp.as_ref().listed, "`new_small` lists the run it returns");
        st.unlink_run(rp.as_mut());
        assert!(!rp.as_ref().listed, "off-list now, which is the `[c231]` precondition");
        let base = rp.as_ref().address;
        let stride = usize::from(rp.as_ref().stride);
        let p1 = base.add(stride);

        assert!(st.release(p1, 0, false, None), "first free accepted");
        assert_eq!(rp.as_ref().used, 1, "`[c232]` debited one user");
        assert!(rp.as_ref().listed, "`[c233]` re-listed it, since it still has work");
        assert_eq!(rp.as_ref().vacant_bits[0], 1 << 1, "and the freed slot is vacant");
        assert!(!st.release(p1, 0, false, None), "the same slot cannot be freed twice");
        assert_eq!(rp.as_ref().used, 1, "and the refusal did not debit again");
        assert_eq!(rp.as_ref().vacant_bits[0], 1 << 1, "nor set a second bit");
        drain_windows(&mut st);
    }
}

/// [arena_test-release-re-lists-a-class-1]: retiring every slot of a classed run marks them dead, counts them, and once the count
/// reaches `slots` the run is quarantined. The loop is the point - one retirement must not quarantine a
/// run that still has live allocations.
#[test]
fn release_retiring_every_slot_of_a_classed_run_quarantines_it() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        assert!(st.prepare_window(FIB_UNITS, 0), "need a real window");
        let mut rp = st.new_small(7).expect("class 7 must be grantable");
        let rank = usize::from(rp.as_ref().rank);
        let slots = usize::from(rp.as_ref().slots);
        for i in 0..slots {
            rp.as_mut().live[i].store(1, Ordering::Release);
        }
        rp.as_mut().used = slots as u16;
        rp.as_mut().retired = 0;
        rp.as_mut().vacant_bits = [0, 0];
        let base = rp.as_ref().address;
        let stride = usize::from(rp.as_ref().stride);

        for i in 0..slots {
            let p = base.add(i * stride);
            assert!(st.release(p, 0, true, None), "slot {i} accepted for retirement");
            assert_eq!(usize::from(rp.as_ref().retired), i + 1, "`[c234]` counted it");
            if i + 1 < slots {
                assert!(
                    st.quarantined[rank].is_none(),
                    "not yet: {}/{} slots retired",
                    i + 1,
                    slots
                );
            }
        }
        assert_eq!(rp.as_ref().used, 0, "and every user was debited");
        assert_eq!(rp.as_ref().dead[0], (1u64 << slots) - 1, "`[c235]` marked all of them dead");
        assert_eq!(
            st.quarantined[rank].map(|p| p.as_ptr()),
            Some(rp.as_ptr()),
            "`[c236]` fired once `retired == slots`"
        );
        drain_windows(&mut st);
    }
}

/// [arena_test-release-retiring-every-s-1]: clearing the slot that empties the window takes the purge branch and returns, so the
/// run is never debited, never parked and never quarantined. `purge` dropping the window is the visible
/// consequence, which is why this test reads `window_count` rather than a list head.
#[test]
fn release_purges_when_clearing_the_slot_empties_the_window() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        assert!(st.prepare_window(FIB_UNITS, 0), "need a real window");
        let mut rp = st.new_small(3).expect("class 3 must be grantable");
        let cls = usize::from(rp.as_ref().cls);
        let rank = usize::from(rp.as_ref().rank);
        let slots = usize::from(rp.as_ref().slots);
        let winp = rp.as_ref().window.expect("a granted run names its window");
        // A window that believes it holds exactly one live object, and a run whose only live slot is the
        // one being freed: `Run::set` then reports the window empty, which is [arena_test-release-purges-when-clea-1]'s trigger.
        for i in 0..slots {
            rp.as_mut().live[i].store(0, Ordering::Release);
        }
        rp.as_mut().live[0].store(1, Ordering::Release);
        rp.as_mut().used = 1;
        rp.as_mut().retired = 0;
        rp.as_mut().trim = true;
        (*winp.as_ptr()).live_objects.store(1, Ordering::Relaxed);
        let base = rp.as_ref().address;
        assert_eq!(st.window_count, 1, "one window before");

        assert!(st.release(base, 0, false, None), "accepted");
        assert_eq!(st.window_count, 0, "`purge` took the window away");
        assert_eq!(
            (*winp.as_ptr()).live_objects.load(Ordering::Relaxed),
            0,
            "and the count drained"
        );
        assert_eq!(rp.as_ref().used, 1, "the `[c237]` return skips the `[c238]` debit entirely");
        assert!(st.parked[rank].is_none(), "and none of the reuse branches ran");
        assert!(st.quarantined[rank].is_none(), "not the quarantine either");
        assert!(st.vacant.get(cls).is_none_or(|v| v.is_none()), "nor the vacant entry");
    }
}

/// [arena_test-release-purges-when-clea-2]: a run flagged temporal drops the memo entry only when that entry names *this* pointer
/// and clears its own flag when it does. Both halves are tested because the outer `if` and the inner one
/// are separate conditions, and collapsing them is the plausible wrong port.
#[test]
fn release_clears_the_temporal_memo_only_for_the_pointer_it_records() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        // Matching memo: key is the class for a classed run ([arena_test-release-clears-the-tempo-1]).
        assert!(st.prepare_window(FIB_UNITS, 0), "need a real window");
        let mut rp = st.new_small(5).expect("class 5 must be grantable");
        let cls = usize::from(rp.as_ref().cls);
        let slots = usize::from(rp.as_ref().slots);
        for i in 0..slots {
            rp.as_mut().live[i].store(1, Ordering::Release);
        }
        rp.as_mut().used = 1;
        rp.as_mut().temporal = true;
        rp.as_mut().vacant_bits = [0, 0];
        let base = rp.as_ref().address;
        let stride = usize::from(rp.as_ref().stride);
        let p1 = base.add(stride);
        st.last_temporal[cls] = Chunk { ptr: p1, len: 1 };

        assert!(st.release(p1, 0, false, None), "accepted");
        assert_eq!(st.last_temporal[cls], Chunk::EMPTY, "`[c239]` cleared the entry");
        assert!(!rp.as_ref().temporal, "`[c240]` cleared the flag with it");

        // Non-matching memo: the pointer is not the recorded one, so neither changes.
        let mut rp2 = st.new_small(6).expect("class 6 must be grantable");
        let cls2 = usize::from(rp2.as_ref().cls);
        let slots2 = usize::from(rp2.as_ref().slots);
        for i in 0..slots2 {
            rp2.as_mut().live[i].store(1, Ordering::Release);
        }
        rp2.as_mut().used = 1;
        rp2.as_mut().temporal = true;
        rp2.as_mut().vacant_bits = [0, 0];
        let base2 = rp2.as_ref().address;
        let stride2 = usize::from(rp2.as_ref().stride);
        let q1 = base2.add(stride2);
        let decoy = 0x9999usize as *mut u8;
        st.last_temporal[cls2] = Chunk { ptr: decoy, len: 1 };

        assert!(st.release(q1, 0, false, None), "accepted");
        assert_eq!(st.last_temporal[cls2].ptr, decoy, "the memo still names the decoy");
        assert!(rp2.as_ref().temporal, "and the flag survives, since `[c241]` did not hold");
        drain_windows(&mut st);
    }
}

/// The `range` argument of deviation 1: a caller that already resolved the region hands it straight in
/// and the function must behave identically. This matters for `__pop_known` ([arena_test-release-clears-the-tempo-2]), whose whole point
/// is not repeating a lookup it just did.
#[test]
fn release_accepts_a_pre_resolved_region_and_skips_the_lookup() {
    let _s = serialise();
    let mut st = ArenaState::new();
    let c = st.dedicated(700_000);
    let reg = NonNull::new(crate::region::lookup(c.ptr).cast_mut()).expect("the grant is findable");
    assert!(st.release(c.ptr, c.len, false, Some(reg)), "the explicit range is accepted");
    assert!(st.direct_cache[19].is_some(), "and took the same cache path as the lookup form");
}

/// `claimed` is the parameter this port keeps even though every free-time wipe is compiled out, and a
/// short claim is otherwise silently dropped. The value itself is invisible in this profile by design,
/// so what is pinned is that accepting a short claim does not change any other observable: the grant is
/// freed exactly as a full one would be.
#[test]
fn release_of_a_short_claim_frees_the_whole_grant_anyway() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let c = st.dedicated(700_000);
        assert!(st.release(c.ptr, 1, false, None), "a one-byte claim is still a free of the grant");
        let d = &*direct_of(crate::region::lookup(c.ptr).cast_mut());
        assert!(
            !d.live.load(Ordering::Acquire),
            "`[c242]` cleared it regardless of the claim length"
        );
        assert!(st.direct_cache[19].is_some(), "and the bin path ran");
    }
}

/// Deviation 2's nullable-owner half: a region that was declared but never owned must read as foreign,
/// because upstream's `range->owner != this` is true for a null owner too. A window on `idle_window`
/// after `discard_window` has had its owner cleared, which is a production way to get there.
#[test]
fn release_refuses_a_region_with_no_owner() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        assert!(st.prepare_window(FIB_UNITS, 0), "need a real window");
        let mut head = st.windows.expect("linked");
        let base = (*head.as_ptr()).region.base;
        // Production teardown: evict forgets references, discard unbacks, which clears the owner.
        st.evict(head.as_mut(), true, 0, 0);
        st.discard_window(head.as_mut(), false);
        assert!(
            !st.release(base, FIB_UNITS * FIB_UNIT, false, None),
            "an unowned region is not ours, whatever the address was"
        );
    }
}

// ---------------------------------------------------------------------------
// U7a: `allocate` ([arena_test-release-refuses-a-region-2]), `boot` ([arena_test-release-refuses-a-region-2]), and `__release_spare`
// ([arena_test-release-refuses-a-region-3]). Every
// expected number below came from a probe run against this tree rather than from reading the C++ by eye; the
// probes are gone from the file but each value names its cause inline.
// ---------------------------------------------------------------------------

#[test]
fn boot_provisions_one_window_and_leaves_the_demand_loop_at_the_end() {
    // Measured: fresh = `provisioned=false wc=0 hint_class=1 hint_filled=0`; after `boot` =
    // `provisioned=true wc=1 hint_class=129 hint_filled=0 mapped_bytes=61440`.
    //
    // `hint_class` landing on `FIB_CLASSES` rather than staying at 1 is the point. The pre-provisioning loop at
    // [arena_test-boot-provisions-one-wind-1] has no other effect on this profile - `CLASS_DEMAND` is all zeros ([arena_test-boot-provisions-one-wind-1]), so the inner
    // `while` never runs and `new_small` is never called - but it still advances the counter. A `boot` that
    // skipped the loop because "it does nothing" would leave `hint_class` at 1, and the first real `push` would
    // then pre-provision classes that are already provisioned. Asserting the end state, not the number of
    // allocations, is what makes that visible; deleting the loop was confirmed to fail this test.
    let _s = serialise();
    let mut a = Arena::new();
    assert!(
        !a.state.provisioned,
        "`[c243]` `provisioned{{}}` default-initialises it false, so boot has work to do"
    );
    assert_eq!(a.state.window_count, 0);
    assert_eq!(a.state.hint_class, 1, "`[c244]` starts the hint at 1, not 0");
    assert_eq!(a.state.hint_filled, 0);

    assert!(a.boot(), "booting an empty arena must succeed");
    assert!(a.state.provisioned, "`[c245]`");
    assert_eq!(a.state.window_count, 1, "`INITIAL_WINDOWS` is 1 (`[c246]`)");
    assert_eq!(a.state.hint_class, FIB_CLASSES as u32, "the `[c247]` loop runs to `__fib_classes`");
    assert_eq!(a.state.hint_filled, 0, "`[c248]` resets it once per class, so the last class is 0");
    assert_eq!(a.state.mapped_bytes.load(Ordering::Relaxed), 61440, "one layout-0 window");

    // [arena_test-boot-provisions-one-wind-2] is a memo on `provisioned` alone, so a second call must return without re-running anything.
    let mapped = a.state.mapped_bytes.load(Ordering::Relaxed);
    assert!(a.boot(), "a second boot is true, not a failure");
    assert_eq!(a.state.window_count, 1, "and it provisions nothing further");
    assert_eq!(a.state.mapped_bytes.load(Ordering::Relaxed), mapped, "no new backing either");
    unsafe { drain_windows(&mut a.state) };
}

#[test]
fn allocate_refuses_zero_and_oversize_before_it_boots() {
    // The order of [arena_test-allocate-refuses-zero-an-1] is load-bearing and this is its only witness. Measured:
    //   `allocate(usize::MAX)`   -> `provisioned=false window_count=0`
    //   `allocate(usize::MAX/2)` -> `provisioned=true  window_count=1`
    // so the constraint at [arena_test-allocate-refuses-zero-an-2] is evaluated *before* the `!provisioned && !boot()` test at [arena_test-allocate-refuses-zero-an-2]: an
    // impossible request cannot make a fresh arena pay for provisioning. Asserting only "returns empty" would
    // pass with the guard deleted, because `dedicated` refuses the size anyway ([arena_test-allocate-refuses-zero-an-3]), which is what
    // the probe showed - the side effect is the only thing that distinguishes the two orderings.
    let _s = serialise();
    for n in [0usize, usize::MAX] {
        let mut a = Arena::new();
        let c = a.allocate(n);
        assert!(
            c.ptr.is_null() && c.len == 0,
            "`[c249]`/`[c250]` must give the empty chunk for n={n}"
        );
        assert!(!a.state.provisioned, "and must not boot the arena for n={n}");
        assert_eq!(a.state.window_count, 0, "nor provision a window for n={n}");
    }
    // The comparison is `>`, not `>=` ([arena_test-allocate-refuses-zero-an-4]), so exactly half the address space gets through the
    // guard and boots the arena before `dedicated` refuses it.
    let mut a = Arena::new();
    let c = a.allocate(usize::MAX >> 1);
    assert!(c.ptr.is_null() && c.len == 0, "`dedicated` still refuses it");
    assert!(a.state.provisioned, "but the guard let it through, so `boot` ran");
    assert_eq!(a.state.window_count, 1);
    unsafe { drain_windows(&mut a.state) };
}

#[test]
fn allocate_tier_boundaries_are_exclusive_then_inclusive() {
    // [arena_test-allocate-tier-boundaries-1] is `< __fib_unit` and [arena_test-allocate-tier-boundaries-1] is `<= __fib_direct_limit - __fib_diagnostic`. Measured lengths:
    //   1 -> 32      (class 0)          32 -> 32
    //   4095 -> 4096 (last `small`)     4096 -> 4096 (first `whole`)
    //   4097 -> 8192 262144 -> 364544 (last `whole`)
    //   262145 -> 278528 (first `dedicated`)  1<<20 -> 1<<20
    // The adjacent pairs straddle each boundary, which is the reason for testing 4095/4096 and 262144/262145
    // rather than three round numbers: an off-by-one moves a chunk to another grant path while still returning
    // non-null, so only the length distinguishes it. At the top boundary the paths really do disagree: `whole`
    // gives 364544 but `dedicated(262144)` gives 262144 exactly (both measured), because the size rounds to the
    // bin step unchanged at [arena_test-allocate-tier-boundaries-2]. That disagreement is what catches `<` where [arena_test-allocate-tier-boundaries-2] has `<=`
    // and it is the reason the pair below is 262144/262145 rather than two round numbers.
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    let expected: &[(usize, usize)] = &[
        (1, 32),
        (32, 32),
        (FIB_UNIT - 1, 4096),
        (FIB_UNIT, 4096),
        (FIB_UNIT + 1, 8192),
        (crate::config::FIB_DIRECT_LIMIT, 364544),
        (crate::config::FIB_DIRECT_LIMIT + 1, 278528),
        (1 << 20, 1 << 20),
    ];
    for &(n, len) in expected {
        let c = a.allocate(n);
        assert!(!c.ptr.is_null(), "a legitimate request must not fail in an idle arena (n={n})");
        assert_eq!(c.len, len, "rounded length for n={n}");
        assert!(c.len >= n, "`[c251]` must never under-provision (n={n})");
    }
    // `FIB_UNIT` needs a witness the other sizes do not: `small(128, 4096)` and `whole(0, 4096)` both return
    // `len == 4096` (measured), so no length distinguishes the two paths at that boundary and flipping [arena_test-allocate-tier-boundaries-3]
    // to `<=` passes every assertion above. The grant *state* does differ, and `mapped_bytes` is the field that
    // does so in *both* magazine profiles: measured on freshly booted arenas, `small` alone maps 319488 and
    // `whole` alone 61440, identically under default and `--all-features`, while `active[cls]` only separates
    // them without batching. So `mapped_bytes` is the differential below and `active` is its default-only aid.
    let cls = usize::from(crate::runs::CLASSES_BY_SIZE[(FIB_UNIT - 1) / 32].cls);
    assert_eq!(cls, 128, "the class `[c252]` would use for n = FIB_UNIT");
    let mut w = Arena::new();
    assert!(w.boot());
    let _ = w.state.small(cls as u8, FIB_UNIT);
    assert_eq!(
        w.state.mapped_bytes.load(Ordering::Relaxed),
        319_488,
        "`small` climbs the growth ladder, which is the witness that holds in either profile"
    );
    #[cfg(not(feature = "run-batch"))]
    assert!(w.state.active[cls].is_some(), "and the default magazine leaves the run listed too");
    let mut x = Arena::new();
    assert!(x.boot());
    let c = x.allocate(FIB_UNIT);
    assert_eq!(c.len, FIB_UNIT, "and it is the same length either way");
    assert_eq!(
        x.state.mapped_bytes.load(Ordering::Relaxed),
        61_440,
        "so `n == FIB_UNIT` must have gone to `whole` (`[c253]` is `<`), not `small`"
    );
    // The same size through the path it must NOT take, to prove the boundary value above is discriminating and
    // not a coincidence of two paths agreeing.
    let mut b = Arena::new();
    assert!(b.boot());
    let d = b.state.dedicated(crate::config::FIB_DIRECT_LIMIT);
    assert!(
        !d.ptr.is_null(),
        "dedicated can serve this size, so a wrong comparison would still return non-null"
    );
    assert_eq!(d.len, crate::config::FIB_DIRECT_LIMIT, "the wrong path's length at the boundary");
    unsafe {
        drain_windows(&mut a.state);
        drain_windows(&mut b.state);
        // `w` and `x` exist only for the [arena_test-allocate-tier-boundaries-4] differential. `w` is the one that matters: `small` had
        // provision a run, so leaving its window mapped would bias a later test's `mapped_bytes` baseline.
        drain_windows(&mut w.state);
        drain_windows(&mut x.state);
    }
}

#[test]
fn cadence_advances_only_while_a_standby_exists() {
    // [arena_test-cadence-advances-only-wh-1] is `standby && !(++cadence & 31)`, so the short-circuit makes `cadence` a count of *requests made
    // while a standby was alive*, not of allocations. Measured: a booted arena with no standby stays at
    // `cadence=0` after an `allocate`; with a standby, `cadence` went 5 -> 75 over 70 `allocate` calls. A port
    // that incremented outside the `standby` test returns identical chunks and nothing else would notice; this is
    // what pins the C++'s short-circuit order. Confirmed by mutation: hoisting the increment fails here.
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    // The chunk is not the subject here, the counter is, so the return value is deliberately discarded.
    let _ = a.allocate(FIB_UNIT);
    assert_eq!(a.state.cadence, 0, "no standby, so no increment (`[c254]` short-circuits)");
    assert!(a.state.standby.is_none(), "and a successful full window closes the seam (`[c255]`)");

    // `prepare_window(8, 0)` is the production way to hold a standby: a partial request returns at [arena_test-cadence-advances-only-wh-2]
    // the window left on `standby` and no counter moved (measured `touched=1`).
    assert!(a.state.prepare_window(8, 0), "partial progress still reports success");
    assert!(a.state.standby.is_some(), "the partial leaves a standby");
    let before = a.state.cadence;
    for _ in 0..3 {
        let _ = a.allocate(FIB_UNIT);
    }
    assert_eq!(a.state.cadence, before + 3, "one increment per request with a standby alive");
    unsafe { drain_windows(&mut a.state) };
}

#[test]
fn cadence_fires_prepare_window_at_the_thirty_two_boundary() {
    // The differential the `& 31` needs. `prepare_window(8, 0)` on a standby at `touched=1` extends it, so the
    // arm's effect is observable without reaching into internals. Measured:
    //   cadence 30 -> 31: `touched` 1 -> 6   (the request's own `whole` pass only)
    //   cadence 31 -> 32: `touched` 1 -> 13 (6 plus 7 from [arena_test-cadence-fires-prepare-wi-1]'s `prepare_window(8)`)
    // The increment is a *pre*increment (`!(++cadence & 31)`), so it is the post-increment value that is masked.
    // Both directions are asserted, because a post-increment port fires one request later and would pass a test
    // that checked only the firing case. Confirmed by mutation: moving the increment after the test fails here.
    let _s = serialise();
    for (start, expect_extended) in [(30u32, false), (31u32, true)] {
        let mut a = Arena::new();
        assert!(a.boot());
        assert!(
            a.state.prepare_window(1, 0),
            "a one-unit standby, so the cadence arm has work to do"
        );
        // SAFETY: the standby `prepare_window` created and has not yet published.
        let before = unsafe { a.state.standby.unwrap().as_mut() }.touched;
        assert_eq!(before, 1, "the standby must start below 8 or the arm has nothing to add");
        a.state.cadence = start;
        let _ = a.allocate(FIB_UNIT);
        // SAFETY: same standby, still unpublished, same owner thread.
        let after = unsafe { a.state.standby.unwrap().as_mut() }.touched;
        assert_eq!(a.state.cadence, start + 1, "pre-incremented to the masked value");
        if expect_extended {
            assert!(
                after > before + 5,
                "cadence {start}->{} must reach `prepare_window(8)`, touched={after}",
                start + 1
            );
        } else {
            assert!(
                after < 8,
                "cadence {start}->{} must NOT reach `prepare_window(8)`, touched={after}",
                start + 1
            );
        }
        unsafe { drain_windows(&mut a.state) };
    }
}

#[test]
fn release_spare_drops_the_retained_mapping() {
    // [arena_test-release-spare-drops-the-1]: take the owner gate, then `drop_spare()`. Measured: after `purge(w, true)` on a full trimmed [arena_test-release-spare-drops-the--1]
    // window, `spare.base` is non-null with `bytes=2093056` (`FIB_UNITS * FIB_UNIT`); after `release_spare`,
    // `spare.base` is null with `bytes=0`.
    //
    // The fill has to come from `purge(w, recycle: true)`, because `discard_window` ([arena_test-release-spare-drops-the-2]) only takes [arena_test-release-spare-drops-the--2]
    // the backing at [arena_test-release-spare-drops-the-3], which demands HOT_ENABLED && recycle && w.trim && !frozen && spare empty [arena_test-release-spare-drops-the--3]
    // && bytes == FIB_UNITS * FIB_UNIT`. Merely a
    // bare `prepare_window(FIB_UNITS, 0)` gives `bytes=258048` with `trim=false` (both measured) - the arm is
    // simply not reachable that way. `trim` is set by hand for the same reason `purge_forwards_recycle_to_the_
    // discard` sets it: the rule that computes `trim` is pinned there, and re-driving nine windows here would test
    // that rule again rather than this wrapper.
    //
    // What this test does NOT establish: that the `owner` acquisition at [arena_test-release-spare-drops-the-4] happens. Single-threaded, an [arena_test-release-spare-drops-the--4]
    // acquire and a no-op leave `is_active()` false once the guard drops and change no field, so no in-process
    // assertion distinguishes them; deleting the `acquire` was confirmed to leave all U7a tests passing. The gate
    // is ported for fidelity with [arena_test-release-spare-drops-the-5] and because it is the serialisation point for the real `Arena::free` [arena_test-release-spare-drops-the--5]
    // callers in U8, where a competing borrower exists to be excluded.
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        assert!(a.state.prepare_window(FIB_UNITS, MAX_RANK), "a full window");
        let mut w = a.state.windows.expect("the window must be linked");
        // SAFETY: head window, live, owner thread.
        let win = w.as_mut();
        assert_eq!(win.region.bytes, FIB_UNITS * FIB_UNIT, "the shape `[c256]` tests for");
        assert!(
            a.state.spare.base.is_null(),
            "the spare must start empty for the arm to be reachable"
        );
        win.trim = true;
        // SAFETY: live window in `a.state.windows`.
        a.state.purge(win, true);
        assert!(
            !a.state.spare.base.is_null() && a.state.spare.base == (*w.as_ptr()).region.base,
            "recycle: true must hand the region to the spare"
        );
        assert_eq!(a.state.spare.bytes, FIB_UNITS * FIB_UNIT, "measured 2093056");
    }
    a.release_spare();
    assert!(a.state.spare.base.is_null(), "`[c257]` via `drop_spare`");
    assert_eq!(a.state.spare.bytes, 0);
    // An empty spare is the normal steady state, so a second call must be a no-op rather than a double unmap.
    a.release_spare();
    assert!(a.state.spare.base.is_null(), "idempotent");
    unsafe { drain_windows(&mut a.state) };
}

// U8a: the public free-entry surface. `pop` ([arena_test-release-spare-drops-the-6]) and `ts_pop` ([arena_test-release-spare-drops-the-6]) are the [arena_test-release-spare-drops-the--6]
// gate-owning wrappers the plan names as "where the token appears" ([arena_test-release-spare-drops-the-7]). Each collapses upstream's [arena_test-release-spare-drops-the--7]
// three overloads into one Rust function (see the deviation notes on the methods), so what can be tested here is
// the wrapper's own behaviour, not `ArenaState::release`'s internals, which U6 already covered.
//
// Deliberately profile-robust: none of these reads a field whose value changes under `run-batch` (batch adoption
// changes how many pages a window claim maps, [arena_test-release-spare-drops-the-8]), so they pass in the default and the [arena_test-release-spare-drops-the--8]
// `--all-features` profiles alike. They assert on the grant `allocate` returns, the booleans `pop`/`ts_pop`
// report, and the gate flag, none of which depend on magazine sizing.

#[test]
fn pop_and_ts_pop_disagree_on_null_in_the_upstream_direction() {
    // [arena_test-pop-and-ts-pop-disagree-1] is `!p || release(...)`: null frees successfully. [arena_test-pop-and-ts-pop-disagree-1] is `p && release(...)`: null is refused. [arena_test-pop-and-ts-pop-disagree--1]
    // The two short-circuit before the release call, so neither may boot a fresh arena. This is the polarity flip
    // the methods' deviation 2 warns against "fixing" into agreement.
    let _s = serialise();
    for n in [0usize, 4096] {
        let mut a = Arena::new();
        assert!(a.pop(core::ptr::null_mut(), n), "`[c258]`/`[c259]` treat null as success (n={n})");
        assert!(!a.state.provisioned, "null pop must not reach `release`, so no boot");
        assert!(
            !a.ts_pop(core::ptr::null_mut(), n),
            "`[c260]`/`[c261]` treat null as failure (n={n})"
        );
        assert!(!a.state.provisioned, "and null ts_pop must not boot either");
        // The wrapper must not leave the owner scope it opened at [arena_test-pop-and-ts-pop-disagree-2]/[arena_test-pop-and-ts-pop-disagree-2] held. [arena_test-pop-and-ts-pop-disagree--2]
        assert!(!a.gate.is_active(), "the owner guard unwinds on both null paths");
    }
}

#[test]
fn pop_returns_an_owned_grant_and_reports_it_back_as_not_ours() {
    // A real small grant, freed through the `pop(byte*)` spelling (`claimed` = 0, [arena_test-pop-returns-an-owned-gra-1]). `release` returns
    // true on acceptance ([arena_test-pop-returns-an-owned-gra-2]) and false once the slot is no longer live, which is the double-free
    // answer U6's `has(slot)` test at [arena_test-pop-returns-an-owned-gra-3] produces. The grant size is the class-0 small result
    // (`allocate(FIB_UNIT - 1)` -> len 4096 per `allocate_tier_boundaries_are_exclusive_then_inclusive`), which
    // does not depend on the profile, so it is safe to witness here.
    let _s = serialise();
    let mut a = Arena::new();
    let c = a.allocate(FIB_UNIT - 1);
    assert!(!c.ptr.is_null(), "the arena must serve a small request");
    assert_eq!(c.len, 4096, "measured class grant for n=4095");
    assert!(a.pop(c.ptr, 0), "`[c262]` accepts a pointer it owns");
    assert!(!a.gate.is_active(), "`[c263]` owner scope closes when `pop` returns");
    assert!(!a.pop(c.ptr, 0), "a second free of the same slot is refused");
    assert!(!a.gate.is_active(), "even on the refusal path the guard unwinds");
    unsafe { drain_windows(&mut a.state) };
}

#[test]
fn ts_pop_retires_an_owned_grant_and_rejects_a_foreign_pointer() {
    // `ts_pop` differs from `pop` only in `retire = true` ([arena_test-ts-pop-retires-an-owned-1]/[arena_test-ts-pop-retires-an-owned-1]), so its own wrapper behaviour is the [arena_test-ts-pop-retires-an-owned--1]
    // same accept/refuse answer plus the null polarity the previous test pins. A heap pointer that is not in any
    // region must come back false from `release`'s ownership check ([arena_test-ts-pop-retires-an-owned-2]), reached through the wrapper. [arena_test-ts-pop-retires-an-owned--2]
    let _s = serialise();
    let mut a = Arena::new();
    let c = a.allocate(FIB_UNIT - 1);
    assert!(!c.ptr.is_null());
    assert!(a.ts_pop(c.ptr, c.len), "`[c264]` accepts a chunk it owns");
    assert!(!a.gate.is_active(), "owner scope closed");

    // A live foreign allocation: not null, not ours. `lookup` may or may not resolve it, but `release`'s owner
    // comparison ([arena_test-ts-pop-retires-an-owned-3]) rejects it either way, so the wrapper reports false. [arena_test-ts-pop-retires-an-owned--3]
    let mut foreign = 0u8;
    let fp = &mut foreign as *mut u8;
    assert!(!a.ts_pop(fp, 0), "a pointer outside every reservation is refused (`[c265]`)");
    assert!(!a.pop(fp, 0), "and `pop` refuses it too, distinct from its null-success arm");
    assert!(!a.gate.is_active(), "no path here leaks the owner scope");
    unsafe { drain_windows(&mut a.state) };
}

// ---------------------------------------------------------------------------
// U8b: the queue entry points - `Arena::push`, `ArenaState::hot_pop`,
// `ArenaState::hint_pop`, `ArenaState::pop_known`, `ArenaState::containing_block`.
//
// Every expected value below was measured against this build, not reasoned out
// from the C++, and three of them contradict what the C++ first suggests: a
// `pop` straight after a successful `hot_pop` returns *false* ([arena_test-ts-pop-retires-an-owned-4] refuses [arena_test-ts-pop-retires-an-owned--4]
// before [arena_test-ts-pop-retires-an-owned-5] clears hot), `allocate` already stamps the hint tag, so [arena_test-ts-pop-retires-an-owned--5]
// `hint_pop` hits a fresh grant without any test-side `remember_hint`, and a
// direct `pop_known` parks the region in `direct_cache` instead of unmapping it.
// ---------------------------------------------------------------------------

#[test]
fn hot_pop_accepts_only_the_outstanding_slot() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let c = a.allocate(64);
        let (_, _, run) = whole_grant(&a.state, &c);
        let slot = usize::try_from((*run).index(c.ptr)).unwrap_or(usize::MAX);
        let cap = usize::try_from((*run).capacity).unwrap_or(0);

        // [arena_test-hot-pop-accepts-only-the-1] - a foreign address is refused and changes nothing.
        let foreign = (c.ptr as usize + 64) as *mut u8;
        assert!(!a.state.hot_pop(foreign), "only hot.ptr is the hot slot");
        assert!(!a.state.hot.available, "a refused pop leaves available alone");
        assert_eq!(a.state.hot.ptr, c.ptr, "a refused pop leaves the address alone");

        // [arena_test-hot-pop-accepts-only-the-2] - `!hot.available` is part of the test, and a grant from
        // `allocate` is *outstanding*, so available is already false here: the
        // pointer matches, so this is the hit, not a refusal.
        assert_eq!(a.state.hot.ptr, c.ptr, "allocate adopted the grant into hot");
        assert!(!a.state.hot.available, "an outstanding grant is not available");
        assert!((*run).has(slot), "the slot is live before the pop");
        assert!(a.state.hot_pop(c.ptr), "the outstanding slot is accepted");
        assert!(a.state.hot.available, "an accepted slot is armed for reuse");
        assert!(!(*run).has(slot), "the free bit moved");
        assert_eq!(
            slot,
            usize::try_from(a.state.hot.slot).unwrap_or(usize::MAX),
            "hot.slot is the run's index"
        );

        // [arena_test-hot-pop-accepts-only-the-3] again - armed means nobody holds it, so a second pop of
        // the same address is refused.
        assert!(!a.state.hot_pop(c.ptr), "an armed slot has no holder");
        assert!(a.state.hot.available, "the refusal changed nothing");

        // [arena_test-hot-pop-accepts-only-the-4] - `r.temporal` is refused ahead of the cls split, so a
        // laundered run never comes back through hot. Reaching that arm needs
        // `available` false again, which is what the reuse arm of `push` does.
        assert_eq!(a.push(cap).ptr, c.ptr, "reuse re-arms the slot as outstanding");
        // U8b has no way to build a temporal run (`launder` is deferred with
        // `sync_remote`), so the flag is set directly and restored. Nothing else
        // reads `temporal` between the two writes and the run is not freed.
        (*run).temporal = true;
        assert!(!a.state.hot_pop(c.ptr), "a temporal run is refused");
        // The reuse arm at [arena_test-hot-pop-accepts-only-the-5] re-marked the slot live, so "refused"
        // means the live bit is still set: the refusal undid nothing.
        assert!((*run).has(slot), "the refusal freed nothing");
        (*run).temporal = false;
        assert!(a.state.hot_pop(c.ptr), "clearing it lets the same pointer pop");
        assert!(a.state.hot.available, "and the pop is the real thing");

        assert!(a.push(cap).ptr == c.ptr);
        assert!(a.pop(c.ptr, c.len), "the re-granted slot releases");
        drain_windows(&mut a.state);
    }
}

#[test]
fn pop_after_hot_pop_is_refused_before_the_hot_clear() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let c = a.allocate(64);
        let (_, _, run) = whole_grant(&a.state, &c);
        let slot = usize::try_from((*run).index(c.ptr)).unwrap_or(usize::MAX);
        let cap = usize::try_from((*run).capacity).unwrap_or(0);
        assert!(a.state.hot_pop(c.ptr), "hot_pop claims the outstanding slot");
        assert!(a.state.hot.available, "the slot is armed");

        // Measured: false. `release` tests the slot at [arena_test-pop-after-hot-pop-is-ref-1]
        // (`i < 0 || !r->has(i)`) and returns *before* the hot clear at [arena_test-pop-after-hot-pop-is-ref-2], so
        // an already-armed hot record survives the refusal. Nothing is freed twice,
        // which is the property worth pinning: `hot_pop` took the only ownership of
        // that slot, so release has to refuse it.
        assert!(!a.pop(c.ptr, c.len), "a slot hot_pop already freed is not freed twice");
        assert_eq!(a.state.hot.ptr, c.ptr, "the refusal left hot armed");
        assert!(a.state.hot.available, "the refusal left hot armed");
        assert!(!(*run).has(slot), "the slot is free exactly once");

        // Re-marking it live is what lets a later release take it, and the way to
        // re-mark is `push`'s reuse arm at [arena_test-pop-after-hot-pop-is-ref-3].
        let back = a.push(cap);
        assert_eq!(back.ptr, c.ptr, "push hands back the armed slot");
        assert!(!a.state.hot.available, "the reuse arm makes it outstanding again");
        assert!((*run).has(slot), "and re-marks the slot live");
        assert!(a.pop(c.ptr, c.len), "now release owns it");
        assert!(a.state.hot.ptr.is_null(), "`[c266]` cleared hot on the release");
        assert!(!a.state.hot.available, "and cleared the whole record");

        drain_windows(&mut a.state);
    }
}

#[test]
fn hint_pop_hits_a_fresh_grant_without_an_explicit_stamp() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let c = a.allocate(64);
        let (_, _, run) = whole_grant(&a.state, &c);
        let page = (c.ptr as usize) / FIB_UNIT;
        let idx = hint_index(page) as usize;
        let slot = usize::try_from((*run).index(c.ptr)).unwrap_or(usize::MAX);

        // Measured, and it is the surprise of this unit: the grant path already
        // calls `remember_hint` on its way out, so the tag is live for a fresh
        // grant and `hint_pop` hits without any test-side stamping.
        assert_eq!(a.state.hints.peek(idx).tag, page + 1, "the grant armed its own hint");
        assert!(a.state.hint_pop(c.ptr), "a fresh grant pops through the hint");
        assert!(!(*run).has(slot), "the hint path freed the slot");
        assert!(!a.state.hot.available, "and it does not touch the hot record");

        // [arena_test-hint-pop-hits-a-fresh-gr-1] - the tag still matches but the run no longer has the
        // slot, so `r.has(slot)` refuses. This is the double-free guard.
        assert_eq!(a.state.hints.peek(idx).tag, page + 1, "a pop does not clear the tag");
        assert!(!a.state.hint_pop(c.ptr), "a slot already free is refused");

        // [arena_test-hint-pop-hits-a-fresh-gr-2] - `r.temporal` is refused ahead of the cls split, with the
        // same set-and-restore argument used in the `hot_pop` test above.
        let c2 = a.allocate(64);
        let (_, _, run2) = whole_grant(&a.state, &c2);
        let s2 = usize::try_from((*run2).index(c2.ptr)).unwrap_or(usize::MAX);
        (*run2).temporal = true;
        assert!(!a.state.hint_pop(c2.ptr), "a temporal hint run is refused");
        assert!((*run2).has(s2), "the refusal freed nothing");
        (*run2).temporal = false;
        assert!(a.state.hint_pop(c2.ptr), "clearing it lets the same pointer pop");
        assert!(!(*run2).has(s2), "and that one freed it");

        // A tag that cannot match is refused without dereferencing anything, which
        // is why `hint_pop` is safe on a pointer we never granted.
        let bogus = 0x1_0000_0000usize as *mut u8;
        assert!(!a.state.hint_pop(bogus), "an unmatched tag is refused, no deref");

        drain_windows(&mut a.state);
    }
}

#[test]
fn hint_pop_routes_a_whole_grant_through_the_address_test() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        // A rank-tier grant gives a run with `cls == 0`, which is the arm at
        // [arena_test-hint-pop-routes-a-whole-1]: `r.address == p && r.used && cache_whole(r)`. [arena_test-hint-pop-routes-a-whole--1]
        let w = a.allocate(FIB_UNIT * 2);
        let (_, _, wr) = whole_grant(&a.state, &w);
        assert_eq!((*wr).cls, 0, "a two-page grant is a whole run");
        assert_ne!((*wr).used, 0, "and it is in use");
        let wrn = NonNull::from(&mut *wr);

        // [arena_test-hint-pop-routes-a-whole-2] - the address test first: a whole run has exactly one [arena_test-hint-pop-routes-a-whole--2]
        // thing to return, so an interior pointer is refused even with its own hint
        // stamped for it.
        let interior = (w.ptr as usize + FIB_UNIT) as *mut u8;
        remember_hint(&mut a.state.hints, interior, wrn);
        assert!(!a.state.hint_pop(interior), "a whole run only pops its address");

        assert!(a.state.hint_pop(w.ptr), "the whole grant pops through the hint");
        assert_eq!((*wr).used, 0, "the run is no longer in use");

        // [arena_test-hint-pop-routes-a-whole-3] - `cache_whole` parked it, which is the witness that this [arena_test-hint-pop-routes-a-whole--3]
        // was a whole-run cache rather than a slot cache.
        let ri = rank_index(2);
        assert!(a.state.parked[ri].is_some(), "cache_whole parked the run");

        // A second pop of the same address: the tag still matches, `r.used` is 0.
        assert!(!a.state.hint_pop(w.ptr), "an unused whole run is refused");

        drain_windows(&mut a.state);
    }
}

#[test]
fn pop_known_reuses_the_known_region_and_refuses_a_second_free() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let c = a.allocate(64);
        let (win, _, run) = whole_grant(&a.state, &c);
        let reg = NonNull::from(&mut (*win).region);
        let slot = usize::try_from((*run).index(c.ptr)).unwrap_or(usize::MAX);
        let idx = hint_index((c.ptr as usize) / FIB_UNIT) as usize;
        let tag = a.state.hints.peek(idx).tag;

        // [arena_test-pop-known-reuses-the-kno-1] - the region is handed in, so no lookup happens on the way
        // down. Classed arm: free the slot, keep the hint, return true.
        assert!(a.state.pop_known(c.ptr, c.len, reg), "the grant is inside the region we named");
        assert!(!(*run).has(slot), "the slot came free");
        assert_eq!(a.state.hints.peek(idx).tag, tag, "the hint was already stamped");

        // [arena_test-pop-known-reuses-the-kno-2] - the same pointer again: `r.has(s)` is false, and the
        // classed arm refuses *outright* rather than falling through to `release`
        // ([arena_test-pop-known-reuses-the-kno-3]). That distinction is the whole point of the branch.
        assert!(!a.state.pop_known(c.ptr, c.len, reg), "a free slot is not freed twice");

        // [arena_test-pop-known-reuses-the-kno-4] - a page inside the region with no run on it is not a
        // grant, so there is no fast path: `release` gets the pointer and refuses it
        // too, because `run_at` misses there as well.
        let mut bare_page = FIB_UNITS;
        for pg in 0..FIB_UNITS {
            if (*win).start[pg].load(Ordering::Relaxed) == 0 {
                bare_page = pg;
                break;
            }
        }
        assert!(bare_page < FIB_UNITS, "the window has an unclaimed page");
        let none = ((*win).region.base as usize + bare_page * FIB_UNIT) as *mut u8;
        assert!(!a.state.pop_known(none, 64, reg), "a page with no run holds no grant");

        // The contract, stated here because the code does not check it: `range` must
        // name the region that contains `p`. Upstream has no owner test on `range`
        // either ([arena_test-pop-known-reuses-the-kno-5]) and its `run_at` is a bare index into `w.runs`, so a
        // foreign region is an out-of-bounds read there. Our `run_at` debug-asserts
        // the span instead ([arena_test-pop-known-reuses-the-kno-6]), which makes the same contract audible
        // in a debug build; every real caller resolves `range` from `p` first.
        drain_windows(&mut a.state);
    }
}

#[test]
fn pop_known_on_a_direct_grant_lands_in_direct_cache() {
    let _s = serialise();
    let mut a = Arena::new();
    let d = a.allocate(700_000);
    unsafe {
        let reg = NonNull::new(crate::region::lookup(d.ptr).cast_mut()).unwrap();
        assert!((*reg.as_ptr()).direct, "a 700 kB grant is direct");
        assert_eq!((*reg.as_ptr()).base, d.ptr, "and base and address coincide");
        assert!(!(*reg.as_ptr()).frozen.load(Ordering::Relaxed));

        // Measured, and it corrected the plan: a direct `pop_known` does not unmap.
        // [arena_test-pop-known-on-a-direct-gr-1] skips the fast path for `direct`, so [arena_test-pop-known-on-a-direct-gr-1] hands the
        // pointer to `release`, whose direct arm caches the descriptor in
        // `direct_cache` ([arena_test-pop-known-on-a-direct-gr-2]). `mapped_bytes` does not move, so
        // the cache entry is the witness, not a counter.
        let live_before = a.state.direct_cache.iter().filter(|x| x.is_some()).count();
        let mapped_before = a.state.mapped_bytes.load(Ordering::Relaxed);
        assert!(a.state.pop_known(d.ptr, d.len, reg), "the direct grant is released");
        let live_after = a.state.direct_cache.iter().filter(|x| x.is_some()).count();
        assert_eq!(live_after, live_before + 1, "release parked the direct region");
        assert_eq!(
            a.state.mapped_bytes.load(Ordering::Relaxed),
            mapped_before,
            "a cached direct region stays mapped"
        );

        // [arena_test-pop-known-on-a-direct-gr-3] - `p != d.base || !d.live` refuses the second free. This
        // is the guard that stops a double free from corrupting the cache.
        assert!(
            !a.state.pop_known(d.ptr, d.len, reg),
            "a dead direct region refuses a second release"
        );

        drain_windows(&mut a.state);
    }
}

#[test]
fn containing_block_maps_a_slot_to_its_grant_base() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        // [arena_test-containing-block-maps-a-1] - no region, no answer. [arena_test-containing-block-maps-a--1]
        assert!(ArenaState::containing_block(None, core::ptr::null_mut()).is_null());
        let bogus = 0x1_0000_0000usize as *mut u8;
        assert!(ArenaState::containing_block(None, bogus).is_null());

        let c = a.allocate(64);
        let (win, _, run) = whole_grant(&a.state, &c);
        let reg = NonNull::from(&mut (*win).region);

        // [arena_test-containing-block-maps-a-2] - the base maps to itself. [arena_test-containing-block-maps-a--2]
        assert_eq!(ArenaState::containing_block(Some(reg), c.ptr), c.ptr);

        // [arena_test-containing-block-maps-a-3] - every interior offset below the stride maps back, which [arena_test-containing-block-maps-a--3]
        // is the entire purpose of the function: free by interior pointer.
        let stride = usize::from((*run).stride);
        assert_eq!(stride, 64, "a 64-byte class has a 64-byte stride");
        for off in [1usize, 16, 31, 32, 63] {
            let interior = (c.ptr as usize + off) as *mut u8;
            assert_eq!(
                ArenaState::containing_block(Some(reg), interior),
                c.ptr,
                "offset {off} inside a {stride}-byte slot must map to the grant"
            );
        }

        // [arena_test-containing-block-maps-a-4] - past the run's slot array there is no containing block: [arena_test-containing-block-maps-a--4]
        // the bound is `stride * slots`, not the window.
        let slots = usize::from((*run).slots);
        let beyond = (c.ptr as usize + stride * slots) as *mut u8;
        assert!(
            ArenaState::containing_block(Some(reg), beyond).is_null(),
            "beyond the run's slots there is nothing to map"
        );

        assert!(a.pop(c.ptr, c.len));
        drain_windows(&mut a.state);
    }
}

#[test]
fn containing_block_maps_only_allocated_slots() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let c = a.allocate(64);
        let (win, _, run) = whole_grant(&a.state, &c);
        let reg = NonNull::from(&mut (*win).region);
        let stride = usize::from((*run).stride);
        let slots = usize::from((*run).slots);

        // [arena_test-containing-block-maps-on-1] - the tail test is `d < capacity && r->has(slot)`. A free
        // slot has no owner, so an interior pointer into one is not a block.
        let mut hits = 0;
        for s in 0..slots {
            let p = (c.ptr as usize + s * stride) as *mut u8;
            let got = ArenaState::containing_block(Some(reg), p);
            if (*run).has(s) {
                assert_eq!(got, c.ptr, "allocated slot {s} resolves to its grant");
                hits += 1;
            } else {
                assert!(got.is_null(), "free slot {s} must not resolve to a block");
            }
        }
        assert_eq!(hits, 1, "exactly the granted slot is allocated");

        // And an unclassed run: `r->cls` is 0, so the slot split is skipped and the
        // only bound is the capacity. That contrasts with the null the classed run
        // gave one stride past its array above.
        let w = a.allocate(FIB_UNIT * 2);
        let (wwin, _, wrun) = whole_grant(&a.state, &w);
        assert_eq!((*wrun).cls, 0, "a rank grant is unclassed");
        let wreg = NonNull::from(&mut (*wwin).region);
        let cap = usize::try_from((*wrun).capacity).unwrap_or(0);
        assert_eq!(ArenaState::containing_block(Some(wreg), w.ptr), w.ptr);
        assert_eq!(
            ArenaState::containing_block(Some(wreg), (w.ptr as usize + cap - 1) as *mut u8),
            w.ptr,
            "the last byte of the capacity maps to the base"
        );
        assert!(
            ArenaState::containing_block(Some(wreg), (w.ptr as usize + cap) as *mut u8).is_null(),
            "one past the capacity does not"
        );

        assert!(a.pop(w.ptr, w.len));
        assert!(a.pop(c.ptr, c.len));
        drain_windows(&mut a.state);
    }
}

#[test]
fn containing_block_on_a_direct_region_tracks_live() {
    let _s = serialise();
    let mut a = Arena::new();
    let d = a.allocate(700_000);
    unsafe {
        let reg = NonNull::new(crate::region::lookup(d.ptr).cast_mut()).unwrap();

        // [arena_test-containing-block-on-a-di-1] - the direct arm is an acquire load of `live` answering
        // with the region's base, not with the pointer handed in.
        assert!((*reg.as_ptr()).direct);
        assert_eq!(
            ArenaState::containing_block(Some(reg), d.ptr),
            (*reg.as_ptr()).base,
            "a live direct region answers with its base"
        );
        assert_eq!(ArenaState::containing_block(Some(reg), d.ptr), d.ptr);

        // [arena_test-containing-block-on-a-di-2] - no run_at, no slot arithmetic, so an interior offset
        // still answers with the base: only one object lives in the region.
        let interior = (d.ptr as usize + 4096) as *mut u8;
        assert_eq!(ArenaState::containing_block(Some(reg), interior), d.ptr);

        // [arena_test-containing-block-on-a-di-3] - once the region is dead the answer is null, and that is
        // the store `release` makes at [arena_test-containing-block-on-a-di-4].
        assert!(a.state.pop_known(d.ptr, d.len, reg));
        assert!(
            ArenaState::containing_block(Some(reg), d.ptr).is_null(),
            "a released direct region is not live"
        );
        assert!(ArenaState::containing_block(Some(reg), interior).is_null());

        drain_windows(&mut a.state);
    }
}

#[test]
fn push_spills_a_too_big_hot_block_before_serving_a_cached_slot() {
    // Witness for the batch round's `spill on the too-big request dropped` edit at the *unit* battery.
    //
    // The naive fall-through does not prove this line: when a too-big request skips the hot arm it reaches
    // `allocate`, and `take_slot`/`whole` each carry their own `if hot.available { spill_hot() }` flush, so
    // deleting push's call is masked by that redundant flush. Measured: the whole 425-test unit battery
    // passes with the call deleted, which is exactly the blind spot this test closes. The one route that
    // returns without touching `take_slot` is the cached-slot arm, so the request is served from a
    // pre-cached block (d) while the available hot slot is a *different* capacity (c). Only push's own
    // [arena-push-8] call parks c in its magazine on that path; the mutant loses c.
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        // d: a 256-byte block, parked into its own magazine by a DIRECT spill_hot so its capacity's
        // magazine is non-empty without ever routing a request through push's hot arm.
        let d = a.allocate(256);
        let (_, _, drun) = whole_grant(&a.state, &d);
        let dcap = usize::try_from((*drun).capacity).unwrap_or(0);
        assert!(a.state.hot_pop(d.ptr), "arm d available");
        a.state.spill_hot();
        let md = usize::from(crate::runs::CLASSES_BY_SIZE[(dcap - 1) / 32].magazine);
        assert!(!a.state.recent[md].empty(), "d is cached in its capacity's magazine");

        // c: a 64-byte block, armed as the outstanding-then-available hot slot the request will displace.
        let c = a.allocate(64);
        let (_, _, crun) = whole_grant(&a.state, &c);
        let ccap = usize::try_from((*crun).capacity).unwrap_or(0);
        assert!(a.state.hot_pop(c.ptr), "arm c available");
        let mc = usize::from(crate::runs::CLASSES_BY_SIZE[(ccap - 1) / 32].magazine);

        // push(dcap): c cannot reuse for a dcap request, so [arena-push-8] must spill c; then the cached
        // route at [arena-push-11] hands back d *without* calling take_slot, so no other flush runs.
        let back = a.push(dcap);
        assert_eq!(back.ptr, d.ptr, "the cached block is served without run selection");
        assert!(
            !a.state.recent[mc].empty(),
            "push's [arena-push-8] spill parked c in its magazine"
        );
        assert_eq!(a.state.hot.ptr, back.ptr, "the served block became the new hot slot");
        assert!(!a.state.hot.available, "adopted means outstanding, not available");

        assert!(a.pop(back.ptr, back.len), "the served block releases");
        drain_windows(&mut a.state);
    }
}

#[test]
fn push_reuses_the_hot_slot_then_spills_to_the_magazine() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let c = a.allocate(64);
        let (_, _, run) = whole_grant(&a.state, &c);
        let cap = usize::try_from((*run).capacity).unwrap_or(0);
        assert_eq!(cap, 64, "a 64-byte grant has a 64-byte capacity");
        assert!(a.state.hot_pop(c.ptr), "arm the slot");

        // [arena_test-push-reuses-the-hot-slot-1] - the reuse arm. `n == capacity` is the boundary case
        // deliberately chosen: upstream's test is `capacity - n <= n / 2 + 31`
        // ([arena_test-push-reuses-the-hot-slot-2]), which for `n == capacity` reads `0 <= 63` and passes.
        let r = a.push(cap);
        assert_eq!(r.ptr, c.ptr, "push hands back the outstanding hot slot");
        assert_eq!(r.len, cap, "and reports the run's capacity, not the request");
        assert!(!a.state.hot.available, "the reuse arm clears available (`[c267]`)");
        assert!((*run).has(0), "the slot is live again");

        // [arena_test-push-reuses-the-hot-slot-3] - a request the block cannot satisfy spills instead: the
        // hot block goes to its magazine and the caller gets something else.
        assert!(a.state.hot_pop(c.ptr), "arm it again");
        let big = a.push(cap * 4);
        assert!(!big.ptr.is_null(), "a spill still satisfies the request");
        assert_ne!(big.ptr, c.ptr, "a spill cannot return the block it spilled");
        assert_eq!(a.state.hot.ptr, big.ptr, "the new grant became hot");
        assert!(!a.state.hot.available, "and it is outstanding");

        // The magazine is the hand-off: `spill_hot` parked `c`, so a later push of
        // the same size takes it back through [arena_test-push-reuses-the-hot-slot-4] rather than selecting
        // a run, and adopts it as the new hot slot with `available` false, which is
        // what [arena_test-push-reuses-the-hot-slot-5] writes.
        let back = a.push(cap);
        assert_eq!(back.ptr, c.ptr, "the spilled slot came back from the magazine");
        assert_eq!(back.len, cap, "with the run's capacity");
        assert_eq!(a.state.hot.ptr, c.ptr, "push adopts the cached entry as hot");
        assert!(!a.state.hot.available, "adopted means outstanding, not available");

        assert!(a.pop(big.ptr, big.len), "the spill's grant releases");
        assert!(a.pop(c.ptr, c.len), "and so does the reused one");
        drain_windows(&mut a.state);
    }
}

#[test]
fn push_takes_a_parked_whole_run_for_a_rank_request() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        // Make a whole run and park it the way a free does: hot_pop on a `cls == 0`
        // grant takes the [arena_test-push-takes-a-parked-whol-1] arm, which nulls hot.ptr and calls
        // `cache_whole`. Measured: `parked` gains the run and hot loses its pointer.
        let w = a.allocate(FIB_UNIT * 2);
        let (_, _, wr) = whole_grant(&a.state, &w);
        assert_eq!((*wr).cls, 0, "a two-page grant is a whole run");
        assert!(a.state.hot_pop(w.ptr), "the whole grant pops through hot");
        assert!(a.state.hot.ptr.is_null(), "the whole arm drops the pointer");
        assert!(!a.state.hot.available, "and does not arm a slot for it");
        let ri = rank_index(2);
        assert!(a.state.parked[ri].is_some(), "cache_whole parked it");

        // [arena_test-push-takes-a-parked-whol-2] - the rank arm finds it. Upstream's
        // `if ( auto *r = parked[rank] ) return take_parked(*r, rank);` at [arena_test-push-takes-a-parked-whol-3] is
        // the whole of this branch, so a hit is expected, not a fall-through.
        let got = a.push(FIB_UNIT * 2);
        assert_eq!(got.ptr, w.ptr, "push took the parked run");
        assert_eq!(got.len, usize::try_from((*wr).capacity).unwrap_or(0), "the whole capacity");
        assert!(a.state.parked[ri].is_none(), "take_parked removed it");

        // Freeing it parks it again, which is the loop the queue exists for.
        assert!(a.pop(got.ptr, got.len), "the whole run releases");
        assert!(a.state.parked[ri].is_some(), "and re-parks");

        drain_windows(&mut a.state);
    }
}

#[test]
fn push_refuses_zero_and_falls_through_on_a_queue_miss() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        // [arena_test-push-refuses-zero-and-fa-1] - the arm is `n != 0 && n < FIB_UNIT`, so 0 skips the
        // queue entirely and lands in `allocate`, which also refuses 0.
        assert!(a.push(0).ptr.is_null(), "a zero request is not served");
        assert!(a.state.hot.ptr.is_null(), "and nothing was adopted into hot");

        // A rank request with nothing parked is a miss, not a refusal: upstream's
        // `if ( auto *r = parked[rank] )` at [arena_test-push-refuses-zero-and-fa-2] just falls through to [arena_test-push-refuses-zero-and-fa-2], so
        // the caller still gets a block, from `allocate`.
        let q = a.push(FIB_UNIT * 2);
        assert!(!q.ptr.is_null(), "a queue miss still satisfies the request");
        assert_eq!(q.len, FIB_UNIT * 2, "the whole two pages");
        assert!(a.pop(q.ptr, q.len));

        // Past the direct tier there is no queue arm at all, since the bound is
        // `(FIB_UNIT..=FIB_DIRECT_LIMIT).contains(&n)` at [arena_test-push-refuses-zero-and-fa-3].
        let over = crate::config::FIB_DIRECT_LIMIT + FIB_UNIT;
        let big = a.push(over);
        assert!(!big.ptr.is_null(), "the fallback serves an oversize request");
        assert!(big.len >= crate::config::FIB_DIRECT_LIMIT, "and grants the size asked");
        assert!(a.pop(big.ptr, big.len), "which releases back through the same door");

        drain_windows(&mut a.state);
    }
}

#[test]
fn push_reenters_the_gate_it_narrowed() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        // Deviation 2 is the gate. `push` takes an owner scope for the queue arms
        // and releases it before calling `allocate`, which takes its own owner
        // ([arena_test-push-reenters-the-gate-i-1]). Upstream keeps one scope across both ([arena_test-push-reenters-the-gate-i-1]). A miss
        // on every queue arm is therefore a *re-entry* here, so this test is the
        // proof that narrowing the scope did not turn a fall-through into a
        // deadlock: it returns, and it returns a grant.
        let q = a.push(FIB_UNIT * 2);
        assert!(!q.ptr.is_null(), "a queue miss re-acquires the gate for allocate");
        // And the small tier, which reaches the same tail through the magazine and
        // active-run arms before it falls through.
        let s = a.push(48);
        assert!(!s.ptr.is_null(), "the small tier falls through the same way");
        assert!(a.pop(q.ptr, q.len));
        assert!(a.pop(s.ptr, s.len));
        drain_windows(&mut a.state);
    }
}

/// The `parked` index for a whole grant of `pages` units: the same table lookup
/// `push` performs at [arena_test-push-reenters-the-gate-i-2], clamped so a test can name the slot.
fn rank_index(pages: usize) -> usize {
    let ri = usize::from(crate::topology::RANKS[pages]);
    if ri < RANK_COUNT { ri } else { RANK_COUNT - 1 }
}

// ---------------------------------------------------------------------------
// U9: the const-query block - `size_of_alloc`, `shared_size_of_alloc`,
// `present`, `is_valid_block`, `has_provenance`, `total_usage`,
// `total_usage_of_class`, `available_buffer` ([arena_test-rank-index-1]).
//
// These are the four functions upstream marks `const noexcept` and a foreign
// thread is allowed to run, which is why they take `&self` and compare region
// identity through `const_owner` rather than `owner_token`. The witness that
// matters most here is the two-arena one: owner identity is the only thing that
// separates `p` being this arena's from `p` being somebody else's, and if the
// address stored by `back` did not round-trip against `const_owner` then every
// pointer would report "not mine" and nothing below would notice.
// ---------------------------------------------------------------------------

#[test]
fn size_of_alloc_reports_the_grant_this_arena_made() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    unsafe {
        let c = a.allocate(FIB_UNIT);
        assert!(!c.ptr.is_null(), "allocate must succeed on a booted arena");
        // [arena_test-size-of-alloc-reports-th-1]. A live grant of this arena reports its length, which is the extent, not the
        // request: a rank-1 whole grant is two units however many bytes were asked for.
        let got = a.state.size_of_alloc(c.ptr);
        assert!(got != 0, "our own pointer must not read as 0");
        let (w, _, run) = whole_grant(&a.state, &c);
        assert_eq!(
            got,
            (*run).capacity as usize,
            "`size_of_alloc` is `extent`, which returns the run capacity for a classed slot"
        );
        assert_eq!(a.state.shared_size_of_alloc(c.ptr), got, "`[c268]` is a forwarding wrapper");
        assert!(a.state.present(c.ptr), "`present` is `!= 0`");
        assert!(a.state.is_valid_block(c.ptr), "`[c269]` forwards to `present`");
        assert!(a.state.has_provenance(c.ptr), "and provenance holds wherever `present` does");
        let _ = w;
    }
    unsafe { drain_windows(&mut a.state) };
}

#[test]
fn size_of_alloc_refuses_a_pointer_that_is_not_this_arena_s() {
    // The whole point of the owner test. Two arenas both boot inside the one process-wide reservation, so
    // `lookup` resolves *both* of their pointers to a live region; only `owner` distinguishes them. A port
    // that compared `region.owner != None`, or that derived its token from a different address than `back`
    // stored, passes the positive test above and fails this one.
    let _s = serialise();
    let mut a = Arena::new();
    let mut b = Arena::new();
    assert!(a.boot());
    assert!(b.boot());
    {
        let ca = a.allocate(FIB_UNIT);
        assert!(!ca.ptr.is_null());
        // [arena_test-size-of-alloc-refuses-a-1] against the *other* arena: the region resolves, the owner does not match. [arena_test-size-of-alloc-refuses-a--1]
        assert_eq!(
            b.state.size_of_alloc(ca.ptr),
            0,
            "`b` must not report a length for `a`'s block"
        );
        assert!(!b.state.present(ca.ptr));
        assert!(!b.state.is_valid_block(ca.ptr));
        assert!(
            !b.state.has_provenance(ca.ptr),
            "`has_provenance` stops at the owner test, so it too must refuse"
        );
        // And the owner does match its own arena, which rules out "lookup never resolves".
        assert!(a.state.has_provenance(ca.ptr));
    }
    unsafe {
        drain_windows(&mut a.state);
        drain_windows(&mut b.state);
    }
}

#[test]
fn the_const_queries_read_a_null_and_an_unmapped_pointer_as_not_ours() {
    // Null must be ordinary, not a fault: `lookup(null)` gives no region and the guards return 0/false.
    // An address far outside the reservation must also fail closed, which is what the wrapping subtraction
    // in `region::lookup` exists to guarantee ([arena_test-the-const-queries-read-a-1]).
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    {
        assert_eq!(a.state.size_of_alloc(core::ptr::null()), 0);
        assert!(!a.state.present(core::ptr::null()));
        assert!(!a.state.is_valid_block(core::ptr::null()));
        assert!(!a.state.has_provenance(core::ptr::null()));
        let far = (usize::MAX / 2) as *const u8;
        assert_eq!(a.state.size_of_alloc(far), 0, "an address outside the reservation is nobody's");
        assert!(!a.state.has_provenance(far));
    }
    unsafe { drain_windows(&mut a.state) };
}

#[test]
fn total_usage_reads_the_mapped_bytes_of_this_arena() {
    // [arena_test-total-usage-reads-the-ma-1]. The acquire is the counterpart to `account()`'s release store ([arena_test-total-usage-reads-the-ma-1]), and the value
    // must move when the arena provisions: a flat 0 would also be produced by a function that loaded the
    // wrong counter, so the before/after pair is the actual witness.
    let _s = serialise();
    let mut a = Arena::new();
    assert_eq!(a.state.total_usage(), 0, "nothing is mapped before boot");
    assert!(a.boot());
    let mapped = a.state.mapped_bytes.load(Ordering::Relaxed);
    // in `mutate_rounds_usage`: an implementation returning the window list's
    // region count (`1` after boot) instead of bytes fails here, not only in the scenario file.
    assert_ne!(mapped, 0, "boot provisions a window");
    assert_eq!(mapped % FIB_UNIT, 0, "the footprint is a whole number of units");
    assert_ne!(mapped, 1, "bytes, not a page count");
    assert_eq!(a.state.total_usage(), mapped, "`total_usage` is exactly `mapped_bytes`");
    assert_eq!(a.state.total_usage(), mapped, "and stable across reads");
    unsafe { drain_windows(&mut a.state) };
}

#[test]
fn available_buffer_is_free_pages_scaled_to_bytes() {
    // [arena_test-available-buffer-is-free-1]: `free_pages * __fib_unit`. Scaling is the deliverable, so assert the identity rather than a
    // magnitude that could coincidentally match a page count.
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    let pages = a.state.free_pages.load(Ordering::Relaxed);
    // Not a tautology: `free_pages` is a page count and `available_buffer` a byte count, and the
    // scenario's measured 57,344 after a one-page grant is the same identity evaluated live. Asserting
    // `f * FIB_UNIT` against the method alone would pass with the multiply replaced by any function of
    // `f` that matched at one value; the page count here is boot's, neither 0, 1, nor 3.
    assert_ne!(pages, 0, "a booted arena has buffer in hand");
    assert_ne!(pages, 3, "the synthetic store below is a different point on the scaling");
    assert_ne!(a.state.available_buffer(), pages, "the query answers in bytes, not pages");
    assert_eq!(a.state.available_buffer(), pages * FIB_UNIT);
    // Drain before the synthetic store. Reversed order panics under debug: `discard_window` calls
    // `untrack_window` ([arena_test-available-buffer-is-free-2]), which subtracts `units - pages_in_use` from `free_pages`, and on
    // a booted arena that difference exceeds 3, so a debug checked subtraction overflows once the store
    // has already lowered the count. Release wraps instead of panicking, so this only shows up under
    // `cargo test` in debug. With the window list empty the multiply is what the assertion observes.
    unsafe { drain_windows(&mut a.state) };
    a.state.free_pages.store(3, Ordering::Relaxed);
    assert_eq!(a.state.available_buffer(), 3 * FIB_UNIT);
}

#[test]
fn total_usage_of_class_matches_the_position_in_upstream_s_table() {
    // [arena_test-total-usage-of-class-mat-1]. The table is `{precise, small, medium, large, huge}` and the tier slot is chosen by
    // the matched *position*, which is not what `runs::tier` computes from the same size. Filling the five
    // atomics with distinct values makes a positional-vs-tier confusion visible; asserting 0 for an absent
    // class pins the fall-through, which is the only arm that can distinguish "searched" from "returned
    // tier_bytes[0] unconditionally".
    let _s = serialise();
    let st = ArenaState::new();
    for (i, v) in [11usize, 22, 33, 44, 55].into_iter().enumerate() {
        st.tier_bytes[i].store(v, Ordering::Relaxed);
    }
    assert_eq!(st.total_usage_of_class(CLASS_PRECISE), 11, "precise -> slot 0");
    assert_eq!(st.total_usage_of_class(CLASS_SMALL), 22);
    assert_eq!(st.total_usage_of_class(CLASS_MEDIUM), 33);
    assert_eq!(st.total_usage_of_class(CLASS_LARGE), 44);
    assert_eq!(st.total_usage_of_class(CLASS_HUGE), 55);
    assert_eq!(st.total_usage_of_class(1 << 19), 0, "an unlisted class falls through to 0");
    assert_eq!(st.total_usage_of_class(0), 0);
    // The divergence is real but not where it first looks. Measured against `runs::tier`: `CLASS_MEDIUM`
    // (4096) is table position 2 and `tier(4096)` is 2, so those two agree; `CLASS_SMALL` (512) is position
    // 1 but `tier(512)` is 0 because the first arm is `<=`, and `CLASS_HUGE` is position 4 while
    // `tier(262144)` is 3. So a caller who charges a 512-byte run through `tier` and then queries
    // `total_usage_of_class(CLASS_SMALL)` reads a different slot than the one the run was debited to.
    // Upstream has the same split (its table is positional, its `__fib_tier` is the alternating one), so
    // this reproduces upstream rather than fixing it - which is exactly why the trap is asserted, not
    // assumed: an earlier draft here claimed `medium` diverged and `tier(4096) == 1`, and the test failed.
    assert_eq!(crate::runs::tier(CLASS_MEDIUM) as usize, 2, "medium agrees by position");
    assert_eq!(crate::runs::tier(CLASS_SMALL) as usize, 0, "small does not: position 1, tier 0");
    assert_eq!(st.total_usage_of_class(CLASS_SMALL), 22, "the positional slot, not the tier slot");
}

// ---------------------------------------------------------------------------
// U10 breadth: the plan §9.7 resize matrix.
//
// Upstream's comment at [arena_test-total-usage-of-class-mat-2] records why this shape of test exists at all: a real
// bug dated 2026-05-22, where an over-reported size let a growing block write past its own end and trample an
// adjacent live block. That defect class is invisible to the U10 unit tests, which resize one block in an
// otherwise empty arena, so every test below keeps neighbours alive and re-verifies all of them afterwards.
//
// The seven return paths of [arena_test-total-usage-of-class-mat-3] are covered as: `p == null` (`resize_null_..`), `n == 0`
// (`resize_to_zero_..`), foreign/dead `p` (`resize_foreign_..`), `n <= old` in place (`resize_shrink_..`,
// both `keep` arms), `push` failure (not reachable honestly, see `resize_keep_zero_..`'s note), and the copy
// arm (`resize_grow_..`). One §9.7 axis is deliberately absent: with/without redzone. `REDZONE` is
// `pub const false` ([arena_test-total-usage-of-class-mat-4]) and compile-time asserted ([arena_test-total-usage-of-class-mat-4]), so the frozen/redzone
// conjunct at [arena_test-total-usage-of-class-mat-5] folds away for every input and the arm at [arena_test-total-usage-of-class-mat-5] is `unreachable!` in this
// port. A test cannot reach a branch the type system has deleted; enabling it needs the `harden` lane and a
// real `runs::Lengths` first, which [arena_test-total-usage-of-class-mat-6] documents.
// ---------------------------------------------------------------------------

/// Whether `n` is a Fibonacci number, tested by generating the sequence rather than by a perfect-square
/// identity, because the claim being made here is about the sequence the allocator uses, not about arithmetic.
fn is_fibonacci(n: usize) -> bool {
    if n < 2 {
        return n == 1 || n == 0;
    }
    let (mut a, mut b) = (1usize, 1usize);
    while a < n {
        let next = a + b;
        a = b;
        b = next;
    }
    a == n
}

/// Per-block content: block tagged `tag` holds `tag + offset` at offset `k`. A byte copied from another block
/// is wrong by construction, and so is a byte copied to the wrong offset, which is what pins the
/// `min(keep, old, n)` bound rather than merely checking "some bytes survived".
const fn field_byte(tag: u8, offset: usize) -> u8 {
    tag.wrapping_add(offset as u8)
}

unsafe fn field_fill(p: *mut u8, len: usize, tag: u8) {
    for k in 0..len {
        // SAFETY: every caller passes a live grant of at least `len` bytes from this arena.
        unsafe { *p.add(k) = field_byte(tag, k) };
    }
}

unsafe fn field_check(p: *const u8, len: usize, tag: u8, what: &str) {
    for k in 0..len {
        // SAFETY: as `field_fill`.
        let got = unsafe { *p.add(k) };
        assert_eq!(got, field_byte(tag, k), "{what}: byte {k} of a {len}-byte block tagged {tag}");
    }
}

/// `!p` at [arena_test-field-check-1]: resizing null is a plain allocation, not an error. This is the arm [arena_test-field-check-1]'s
/// `realloc(NULL, n)` shape relies on, so it has to work without the caller proving anything.
#[test]
fn resize_null_is_a_plain_allocation_that_boots_the_arena() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let r = a.resize(core::ptr::null_mut(), FIB_UNIT, usize::MAX);
        assert!(!r.is_null(), "`[c270]` serves a null `p` through `push`");
        assert_eq!(
            a.state.size_of_alloc(r),
            FIB_UNIT,
            "and the grant is a real block of the requested size"
        );
        assert!(a.state.present(r));
        assert!(a.pop(r, FIB_UNIT), "which is released through the normal door");
        drain_windows(&mut a.state);
    }
}

/// `!p && n == 0` still goes through `push(0)`, which is the empty chunk. So the null-plus-zero case returns
/// null *because allocation refuses zero*, not because of a special case: worth pinning, because the two
/// readings differ if `push`'s guard is ever moved.
#[test]
fn resize_null_with_zero_size_returns_null_without_booting() {
    let _s = serialise();
    let mut a = Arena::new();
    let r = a.resize(core::ptr::null_mut(), 0, usize::MAX);
    assert!(r.is_null(), "`push(0)` is the empty chunk, so `[c271]` hands back null");
    assert!(!a.state.provisioned, "and nothing was allocated, so the arena never booted");
    assert_eq!(a.state.window_count, 0, "nor was a window published");
}

/// `!old` at [arena_test-resize-null-with-zero-si-1] for a pointer owned by a *different* arena: refused, and the pointer left completely
/// alone. A probe first read this as [arena_test-resize-null-with-zero-si-2]-style "free the original, return a new block" (which is what
/// `libc`-style `realloc` would do); the landed body has no such arm, and the measurement agrees with the
/// body, not with the guess. So the guarantee this pins is the caller's: a resize can fail while leaving the
/// old block live, and a caller that treats null as "your block is gone" loses it.
#[test]
fn resize_foreign_pointer_is_refused_and_its_owner_is_untouched() {
    let _s = serialise();
    let mut a = Arena::new();
    let mut b = Arena::new();
    unsafe {
        let foreign = b.push(FIB_UNIT);
        field_fill(foreign.ptr, FIB_UNIT, 31);
        assert_eq!(
            a.state.size_of_alloc(foreign.ptr),
            0,
            "`[c272]` reports 0 for a block that is not ours"
        );
        assert!(a.resize(foreign.ptr, 2 * FIB_UNIT, usize::MAX).is_null(), "so `[c273]` refuses");
        assert_eq!(
            a.state.size_of_alloc(foreign.ptr),
            0,
            "the refusal does not adopt it into this arena's ledger"
        );
        assert_eq!(
            b.state.size_of_alloc(foreign.ptr),
            FIB_UNIT,
            "and its owner still reports it live"
        );
        field_check(foreign.ptr, FIB_UNIT, 31, "refused resize");
        assert!(b.pop(foreign.ptr, FIB_UNIT), "which releases normally, having never left");
        drain_windows(&mut a.state);
        drain_windows(&mut b.state);
    }
}

/// `!old` for a pointer inside this arena's reservation that was never a grant. Same arm, different reason:
/// the arena owns the region, the address is not a block. This is the case a stray interior pointer produces,
/// and it must be refused rather than freed.
#[test]
fn resize_interior_pointer_is_refused_rather_than_freed() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let o = a.push(FIB_UNIT);
        field_fill(o.ptr, FIB_UNIT, 41);
        let interior = o.ptr.add(FIB_UNIT / 2);
        assert_eq!(a.state.size_of_alloc(interior), 0, "an interior address is not a block");
        assert!(a.resize(interior, FIB_UNIT, usize::MAX).is_null(), "and cannot be resized");
        assert_eq!(a.state.size_of_alloc(o.ptr), FIB_UNIT, "the real block is untouched");
        field_check(o.ptr, FIB_UNIT, 41, "resize through an interior pointer");
        assert!(a.pop(o.ptr, FIB_UNIT));
        drain_windows(&mut a.state);
    }
}

/// `n == 0` at [arena_test-resize-interior-pointer-1], with the *upstream* semantics made visible: this frees the block and returns [arena_test-resize-interior-pointer--1]
/// null. The contract question (is `realloc(p, 0)` a free or a leak?) is decided by [arena_test-resize-interior-pointer-2]'s `pop`, so a [arena_test-resize-interior-pointer--2]
/// caller holding on to `p` afterwards is using a freed pointer. Asserting the free, not the leak: a probe
/// here first read `size_of_alloc == 0` and `present == false` after the call, which is only consistent with
/// the block having been released.
#[test]
fn resize_to_zero_frees_the_block_and_reports_null() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let o = a.push(FIB_UNIT);
        field_fill(o.ptr, FIB_UNIT, 7);
        let r = a.resize(o.ptr, 0, usize::MAX);
        assert!(r.is_null(), "`[c274]` returns null");
        assert_eq!(a.state.size_of_alloc(o.ptr), 0, "and the block is gone from the ledger");
        assert!(!a.state.present(o.ptr), "`present` follows the same test, so it is false too");
        assert!(
            !a.pop(o.ptr, FIB_UNIT),
            "a second release of the same pointer must be refused, which is the proof it was freed once"
        );
        drain_windows(&mut a.state);
    }
}

/// `n <= old` at [arena_test-resize-to-zero-frees-the-1], the in-place arm, with `keep` smaller than both: the only bytes upstream promises
/// are `min(keep, old, n)`, and [arena_test-resize-to-zero-frees-the-2] returns `p` itself. Also visible here, and asserted: the reported
/// size does *not* shrink, because the arm that records a shortened length ([arena_test-resize-to-zero-frees-the-3]) is the dead
/// redzone arm. A caller that trusts `size_of_alloc` after a shrink therefore still sees the original
/// extent. That is upstream's behaviour on a redzone-off build, not a port defect, and this is its witness.
#[test]
fn resize_shrink_is_in_place_and_leaves_the_reported_extent_alone() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let o = a.push(FIB_UNIT);
        field_fill(o.ptr, FIB_UNIT, 11);
        let n = FIB_UNIT / 2;
        let keep = n / 3;
        let r = a.resize(o.ptr, n, keep);
        assert_eq!(r, o.ptr, "`[c275]` hands back the same pointer");
        assert_eq!(
            a.state.size_of_alloc(r),
            FIB_UNIT,
            "the extent is not re-recorded on this profile"
        );
        field_check(r, keep, 11, "shrunk block: the contract region");
        // Stronger than the contract, and true because the in-place arm writes nothing at all: the whole old
        // prefix survives, not just `keep`. Pinned deliberately, since a future implementation that zeroes or
        // poisons the freed tail would still satisfy `min(keep, old, n)` and must be caught as a divergence.
        field_check(r, FIB_UNIT, 11, "shrunk block: untouched tail");
        assert!(a.pop(r, FIB_UNIT), "release uses the reported extent, not the requested one");
        drain_windows(&mut a.state);
    }
}

/// The same arm reached through the *default* `keep` (`usize::MAX` at [arena_test-resize-shrink-is-in-plac-1]), where `min(keep, old, n) == n`
/// and the whole survivor is promised. Same source statement, different guarantee at the call site: only this
/// pair with the test above separates the two, which is why §9.7 asks for both arms.
#[test]
fn resize_shrink_with_default_keep_promises_the_whole_survivor() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let o = a.push(FIB_UNIT);
        field_fill(o.ptr, FIB_UNIT, 13);
        let n = FIB_UNIT / 4;
        let r = a.resize(o.ptr, n, usize::MAX);
        assert_eq!(r, o.ptr);
        // The tag is offset-relative to the *original* fill, so the promise is stated against tag 13.
        field_check(r, n, 13, "default-keep shrink");
        assert!(a.pop(r, FIB_UNIT));
        drain_windows(&mut a.state);
    }
}

/// `n > old` with a bounded `keep`: the copy arm ([arena_test-resize-shrink-with-defau-1]). The grown block moves, its kept prefix
/// survives, and every neighbour's every byte survives - the C++ regression. The old pointer must also be
/// dead, because [arena_test-resize-shrink-with-defau-2] releases it; a caller that reads back through `p` after a successful grow is reading
/// freed memory, and that is the trap this arm is most likely to create.
#[test]
fn resize_grow_copies_the_kept_prefix_and_leaves_no_neighbour_touched() {
    let _s = serialise();
    let mut a = Arena::new();
    const N: usize = 12;
    const SMALL: usize = FIB_UNIT;
    const BIG: usize = 20 * FIB_UNIT;
    unsafe {
        let mut field: [*mut u8; N] = [core::ptr::null_mut(); N];
        for (i, s) in field.iter_mut().enumerate() {
            let c = a.push(SMALL);
            assert!(!c.ptr.is_null(), "neighbour {i} allocates");
            field_fill(c.ptr, SMALL, (i as u8) * 3 + 1);
            *s = c.ptr;
        }
        let victim = N / 2;
        let old = field[victim];
        let r = a.resize(old, BIG, SMALL);
        assert!(!r.is_null(), "the grow is served");
        assert_ne!(r, old, "and it moved: `old` is the window grant, `BIG` is past it");
        let granted = a.state.size_of_alloc(r);
        assert!(granted >= BIG, "the reported extent covers the request, got {granted}");
        field_check(r, SMALL, (victim as u8) * 3 + 1, "grown block keeps its own prefix");
        assert_eq!(a.state.size_of_alloc(old), 0, "`[c276]` released the original");
        assert!(!a.state.present(old), "so the old address is no longer a live block");
        for (i, p) in field.iter().enumerate() {
            if i == victim {
                continue;
            }
            field_check(*p, SMALL, (i as u8) * 3 + 1, "neighbour after a grow");
        }
        assert!(a.pop(r, granted), "the grown block releases at its reported extent");
        for (i, p) in field.iter().enumerate() {
            if i == victim {
                continue;
            }
            assert!(a.pop(*p, SMALL), "neighbour {i} releases at its original size");
        }
        assert!(!a.pop(old, SMALL), "and the released original cannot be released a second time");
        drain_windows(&mut a.state);
    }
}

/// The copy bound itself: with `keep` strictly less than both `old` and `n`, only `keep` bytes are promised,
/// so the test asserts the *boundary* holds in the direction that a wrong `min` would expose. A port that
/// copied `old` bytes into an `n`-sized grant, or `n` bytes from an `old`-sized source, is memory-unsafe in
/// exactly the way the 2026-05-22 bug was, and this is the case that catches it.
#[test]
fn resize_grow_copies_exactly_min_keep_old_n_and_no_more() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let o = a.push(FIB_UNIT);
        field_fill(o.ptr, FIB_UNIT, 61);
        let n = 8 * FIB_UNIT;
        let keep = FIB_UNIT / 2;
        let r = a.resize(o.ptr, n, keep);
        assert!(!r.is_null());
        field_check(r, keep, 61, "the kept prefix");
        let granted = a.state.size_of_alloc(r);
        assert!(granted >= n);
        // Nothing past `keep` may be asserted about content: the grant is uninitialised, `ZERO_ON_ALLOC` is
        // const-false (`config.rs` assert at [arena_test-resize-grow-copies-exact-1]'s neighbourhood), so "did not copy" has no observable
        // witness here. What *is* observable and load-bearing is that the copy stayed inside the grant:
        // reading `granted` bytes back must not fault and must not have trampled the arena's own metadata,
        // which the release below re-checks by succeeding at the reported extent.
        assert!(granted >= keep, "the promise cannot exceed the grant");
        assert!(a.pop(r, granted));
        drain_windows(&mut a.state);
    }
}

/// Growing past `FIB_DIRECT_LIMIT` lands in the dedicated tier, and that tier reports a *different* kind of
/// size than the window tier does. Measured here: a request of `FIB_DIRECT_LIMIT + 3 * FIB_UNIT` = 274432
/// comes back with extent 278528 = 68 pages, and 68 is not a Fibonacci number. This is the executable half of
/// the README's claim that window grants round up to Fibonacci while dedicated grants round by bin step, and
/// it is what a blanket "requests round up to Fibonacci numbers" sentence would get wrong.
#[test]
fn resize_grow_past_the_direct_limit_reports_a_bin_rounded_not_fibonacci_extent() {
    let _s = serialise();
    let mut a = Arena::new();
    const N: usize = 6;
    unsafe {
        let mut field: [*mut u8; N] = [core::ptr::null_mut(); N];
        for (i, s) in field.iter_mut().enumerate() {
            let c = a.push(FIB_UNIT);
            field_fill(c.ptr, FIB_UNIT, (i as u8) * 5 + 2);
            *s = c.ptr;
        }
        let request = crate::config::FIB_DIRECT_LIMIT + 3 * FIB_UNIT;
        let r = a.resize(field[2], request, FIB_UNIT);
        assert!(!r.is_null(), "the oversize grow is served");
        let granted = a.state.size_of_alloc(r);
        assert!(granted >= request, "the extent must at least cover the request, got {granted}");
        assert_eq!(granted, 278528, "measured dedicated-tier extent for this request");
        assert_eq!(granted / FIB_UNIT, 68, "68 pages");
        assert!(
            !is_fibonacci(granted / FIB_UNIT),
            "{} pages is not a Fibonacci number, so the dedicated tier does not round to Fibonacci",
            granted / FIB_UNIT
        );
        field_check(r, FIB_UNIT, 12, "oversize grow preserves the kept prefix");
        for (i, p) in field.iter().enumerate() {
            if i == 2 {
                continue;
            }
            field_check(*p, FIB_UNIT, (i as u8) * 5 + 2, "neighbour of an oversize grow");
        }
        assert!(a.pop(r, granted));
        for (i, p) in field.iter().enumerate() {
            if i == 2 {
                continue;
            }
            assert!(a.pop(*p, FIB_UNIT));
        }
        drain_windows(&mut a.state);
    }
}

/// `keep == 0` on a grow: `min(0, old, n) == 0`, so [arena_test-resize-grow-past-the-dir-1] copies nothing and the move is a pure
/// release-and-reallocate. The content of the new grant is uninitialised and therefore unassertable, so what
/// this pins is the *lifecycle*: the old block is released, the new one is live, and the whole field survives.
/// A `keep` that ignored its first argument would show up as old content appearing in the new block, which is
/// not observable, so the honest claim is the accounting, and it is stated as such rather than padded out.
#[test]
fn resize_grow_with_keep_zero_copies_nothing_but_still_moves_and_accounts() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let o = a.push(FIB_UNIT);
        field_fill(o.ptr, FIB_UNIT, 91);
        let before = a.state.total_usage();
        let r = a.resize(o.ptr, 8 * FIB_UNIT, 0);
        assert!(!r.is_null(), "the grow is served even when nothing is kept");
        assert_eq!(a.state.size_of_alloc(o.ptr), 0, "the original was released");
        assert!(a.state.present(r), "the new block is live");
        let after = a.state.total_usage();
        assert!(
            after >= before,
            "mapped bytes do not fall when a block grows with `keep == 0`: {before} -> {after}"
        );
        assert!(a.pop(r, a.state.size_of_alloc(r)), "and it releases at its reported extent");
        drain_windows(&mut a.state);
    }
}

/// The `keep > old` grow, which is the input every other case here omits. With `keep` at its default the bound
/// `min(keep, old, n)` reduces to `old`, so the whole survivor is promised; drop either clamp and the copy
/// length becomes `keep` itself, which is a `usize::MAX`-byte copy and cannot be survived silently. This is the
/// killing input the RESIZE round's `copy: bound is keep alone` mutant needed, and it is recorded as a GAP in
/// `fibmalloc-sam-tools/src/mutate_rounds_resize.rs` until this test exists.
#[test]
fn resize_grow_with_default_keep_clamps_the_copy_to_old_not_to_keep() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let o = a.push(FIB_UNIT);
        field_fill(o.ptr, FIB_UNIT, 91);
        let old = a.state.size_of_alloc(o.ptr);
        assert_eq!(old, FIB_UNIT, "the window grant is the requested size here");
        let n = 6 * FIB_UNIT;
        assert!(n > old, "the grow arm is the whole point of this case, got n {n} vs old {old}");
        // `keep` deliberately larger than both `old` and `n`: only the clamps make this safe.
        let r = a.resize(o.ptr, n, usize::MAX);
        assert!(!r.is_null(), "the grow is served");
        assert_ne!(r, o.ptr, "and it moved");
        // `min(keep, old, n) == old`, so the promise is the entire original block, not `keep` and not `n`.
        field_check(r, old, 91, "a default-keep grow keeps the whole original");
        let granted = a.state.size_of_alloc(r);
        assert!(granted >= n, "the grant covers the request, got {granted} for {n}");
        assert_eq!(a.state.size_of_alloc(o.ptr), 0, "the original was released");
        assert!(a.pop(r, granted));
        drain_windows(&mut a.state);
    }
}

/// `resize` at exactly `n == old`, the boundary that separates `n <= old` from `n < old`. The in-place arm runs,
/// so the pointer must not move and the extent must not be re-recorded; tighten the comparison to `<` and this
/// call diverts to the grow path, which moves the block and releases the original, so both assertions below
/// fail. The RESIZE round's `shrink: n < old` mutant survives only because no case in the matrix passes an
/// exact `old`, and mouse's `probe_resize_at_exact_old` covers that shape in `scripts/crust-probe-2c-sam.rs`,
/// which is a probe file the sweep does not run.
#[test]
fn resize_at_exact_old_takes_the_in_place_arm_and_does_not_move() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let o = a.push(4 * FIB_UNIT);
        let old = a.state.size_of_alloc(o.ptr);
        // Not asserted equal to the request: the window tier rounds a grant up, so `push(4 * FIB_UNIT)` reports
        // 5 units here. Everything below is stated against the *reported* extent, which is what [arena_test-resize-at-exact-old-take-1]'s
        // `size_of_alloc` gives the function itself.
        assert!(old >= 4 * FIB_UNIT, "the grant covers the request, got {old}");
        field_fill(o.ptr, old, 97);
        let r = a.resize(o.ptr, old, usize::MAX);
        assert_eq!(r, o.ptr, "`n == old` satisfies `[c277]`'s `n <= old`, so the arm is in place");
        assert_eq!(
            a.state.size_of_alloc(r),
            old,
            "an in-place resize leaves the recorded extent alone"
        );
        field_check(r, old, 97, "the whole block survives an exact-length resize");
        assert!(a.state.present(o.ptr), "and the original was not released");
        assert!(a.pop(r, old));
        drain_windows(&mut a.state);
    }
}

/// A grow whose request is above the harden ceiling ([arena_test-resize-at-exact-old-take-2], the port of [arena_test-resize-at-exact-old-take-2]): `push`
/// refuses, `fresh.ptr` is null, and [arena_test-resize-at-exact-old-take-3] must report the refusal without touching `p`. This is
/// the input the RESIZE round's `grow: null fresh unchecked` mutant lacked. Measured, not argued: the grant
/// stays live (`size_of_alloc` still reports it, `present` still answers true), so dropping the null check
/// would let [arena_test-resize-at-exact-old-take-4] copy from `p` *to null* and take the `return fresh.ptr` path as if the grow were served.
/// The mutant dies in BOTH profiles and never on an assertion in this test, so it reads KILLED-RUNTIME in
/// each: dev aborts at `debug_assert!(fresh.len >= n)` ([arena_test-resize-at-exact-old-take-5]), release SIGSEGVs (exit 139) at the copy
/// because with the guard dropped `resize` is undefined before it returns. A `usize::MAX` request needs no
/// exhaustion and no boot: `allocate` returns `Chunk::EMPTY` first, so "never entered" was simply false.
#[test]
fn resize_grow_past_the_harden_ceiling_reports_null_and_leaves_the_grant() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let o = a.push(FIB_UNIT);
        let old = a.state.size_of_alloc(o.ptr);
        assert_eq!(old, FIB_UNIT, "fixture grant, measured in the geometry probe");
        field_fill(o.ptr, old, 83);
        // `keep` is whatever it likes: the refusal happens at [arena_test-resize-grow-past-the-har-1] before any copy bound is consulted.
        let r = a.resize(o.ptr, usize::MAX, usize::MAX);
        assert!(r.is_null(), "a request above `usize::MAX >> 1` is refused by the harden check");
        assert_eq!(
            a.state.size_of_alloc(o.ptr),
            old,
            "the refusal leaves `p` owned by the caller ([c278])"
        );
        assert!(a.state.present(o.ptr), "and the block is still outstanding, not parked or freed");
        assert!(!a.gate.is_active(), "the refused grow returns with every scope it took released");
        field_check(o.ptr, old, 83, "a refused grow must not scribble on the kept prefix");
        assert!(a.pop(o.ptr, old), "the still-live grant is returned normally");
        drain_windows(&mut a.state);
    }
}

/// A grow by exactly one byte past a full-grant request. `push(FIB_UNIT)` reports the requested size
/// (`resize_grow_with_default_keep_...` pins that at [arena_test-resize-grow-past-the-har-2]), so `n = FIB_UNIT + 1` straddles a grant
/// boundary: `push(n)` rounds to `2 * FIB_UNIT` while `push(n - 1)` would return the smaller exact grant,
/// which is *shorter than the request*. The `grow: off-by-one request` mutant trips the copy-bound
/// contract at [arena_test-resize-grow-past-the-har-3] (`4096 >= 4097` is false). It is NOT profile-bound, which corrects an earlier draft
/// here: measured in dev it dies on that `debug_assert!`, and in release on the `assert_eq!` below, because
/// that one pins the exact grant. Had it read `granted >= n` the mutant would pass in release, since a
/// 4096-byte block for a 4097-byte request is a case only an equality excludes. Pin the size, not the
/// sufficiency, when the bug under test is an off-by-one.
#[test]
fn resize_grow_by_one_past_a_full_grant_rounds_up_not_down() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let o = a.push(FIB_UNIT);
        let old = a.state.size_of_alloc(o.ptr);
        assert_eq!(old, FIB_UNIT, "the window grant is the requested size here");
        field_fill(o.ptr, old, 87);
        let n = FIB_UNIT + 1;
        let r = a.resize(o.ptr, n, usize::MAX);
        assert!(!r.is_null(), "one byte over a page is a serviceable request");
        let granted = a.state.size_of_alloc(r);
        assert_eq!(granted, 2 * FIB_UNIT, "measured rounding for a first-boundary overhang");
        field_check(r, old, 87, "the whole original survives the one-byte grow");
        assert_eq!(a.state.size_of_alloc(o.ptr), 0, "the original was released");
        assert!(a.pop(r, granted));
        drain_windows(&mut a.state);
    }
}

/// wolf's review asked for a native test that borrows, resizes
/// mid-window, and observes `p` live. The literal shape does not compile, and that is the measured answer:
/// `Owner` holds `&'g Gate` ([arena_test-resize-grow-by-one-past-1]), so a test that acquires through `a.gate` and then calls [arena_test-resize-grow-by-one-past--1]
/// `a.resize(..)` gets E0502, `cannot borrow a as mutable because it is also borrowed as immutable` (hit
/// verbatim when this file first carried that shape). The type system is why [arena_test-resize-grow-by-one-past-2]'s `drop` exists, and the [arena_test-resize-grow-by-one-past--2]
/// harness's `outer: guard held across push` compile-kill (E0499) is the same constraint inside the body. What
/// *is* pinnable from outside is that every arm releases every scope it took and the public surface re-enters
/// cleanly back-to-back, which is what this runs: null arm, grow, in-place shrink, zero free, one arena.
#[test]
fn resize_leaves_no_owner_on_any_arm_and_reenters_cleanly() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        assert!(!a.gate.is_active(), "fixture: no owner before the first call");
        // The null arm is [arena_test-resize-leaves-no-owner-o-1]'s plain allocation, which runs through push's own scope.
        let q = a.resize(core::ptr::null_mut(), FIB_UNIT, 0);
        assert!(!q.is_null(), "resize(null, n) allocates");
        assert!(!a.gate.is_active(), "the null arm returns with push's scope unwound");
        let n1 = a.state.size_of_alloc(q);
        field_fill(q, n1, 71);
        // A grow moves the block, and its tail `pop` at [arena_test-resize-leaves-no-owner-o-2] must have taken and dropped its own token.
        let g = a.resize(q, 3 * FIB_UNIT, usize::MAX);
        assert!(!g.is_null() && g != q, "the grow served and moved");
        assert!(!a.gate.is_active(), "the grow arm's tail release left no owner");
        assert_eq!(a.state.size_of_alloc(q), 0, "and released the original");
        field_check(g, n1, 71, "the prefix survived the consecutive resize");
        // In place at a smaller size: the [arena_test-resize-leaves-no-owner-o-3] arm keeps the token from [arena_test-resize-leaves-no-owner-o-3] to its own return.
        let s = a.resize(g, n1, usize::MAX);
        assert_eq!(s, g, "the shrink is in place");
        assert!(!a.gate.is_active(), "the in-place arm unwinds the token it took at `[c279]`");
        // The zero arm takes a token and a `release`, then reports null ([arena_test-resize-leaves-no-owner-o-4]).
        let f = a.resize(s, 0, 0);
        assert!(f.is_null(), "resize to zero frees");
        assert_eq!(a.state.size_of_alloc(g), 0, "and the block is gone");
        assert!(!a.gate.is_active(), "the zero arm returns with every scope released");
        drain_windows(&mut a.state);
    }
}

// ---------------------------------------------------------------------------
// FREE row-2 breadth: killing witnesses for the gap survivors of the first live
// sweep. Each test below names the mutant it exists to kill, and the kill is
// behavioural (a wrong return value, a wrong bookkeeping slot, or a dev-profile
// panic that only the unguarded mutant reaches), not a tautology. The four
// survivors that turned out to be provable equivalences (`scrub value dropped`,
// `size source flipped`, `ts_pop null guard dropped`, `huge tombstone dropped`)
// are recorded in `mutate_rounds_free.rs`, not here: no input separates them,
// so a test would only restate the source.
// ---------------------------------------------------------------------------

/// Kills `slot index sign dropped` ([arena_test-resize-leaves-no-owner-o-5]). `index` returns -1 for an address that is inside a
/// run's page span but not on a slot boundary; the `i < 0` conjunct is what stops that sentinel from
/// becoming `usize::MAX` and indexing `has` past `live`. The unguarded mutant reaches `self.live[usize::MAX]`,
/// which aborts on Rust's array bounds check. That check is **not** a `debug_assert!`: it is emitted in every
/// profile unless `-C bounds-checks=off` is set, and this tree sets it nowhere, so the kill is not a dev-only
/// fact. Measured rather than argued: the FREE round re-swept with `FIBMALLOC_MUTATE_PROFILE=release` kills
/// this mutant identically and names this test. The witness stays that the real code *refuses* an interior
/// offset instead of freeing it or crashing.
#[test]
fn release_refuses_an_interior_offset_within_a_classed_run() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        assert!(st.prepare_window(FIB_UNITS, 0), "need a real window");
        let mut rp = st.new_small(9).expect("class 9 must be grantable");
        rp.as_mut().live[0].store(1, Ordering::Release);
        rp.as_mut().used = 1;
        let base = rp.as_ref().address;
        // `base + 1` is inside the run's first slot's page but one byte off the grant address, so `index`
        // computes slot 0 and then fails `0 * stride == 1` and returns -1.
        let interior = base.add(1);
        assert!(
            !st.release(interior, 0, false, None),
            "an off-boundary offset is not a live slot, so the free is refused"
        );
        drain_windows(&mut st);
    }
}

/// Kills `retire arm ignores frozen` ([arena_test-release-refuses-an-inter-2]). A retiring direct is parked in the single
/// `retired_direct` slot only when it is *not* frozen; the `!d.region.frozen` conjunct is what makes a frozen
/// retiring direct fall through to the [arena_test-release-refuses-an-inter-3] drop instead. The mutant drops that conjunct, so a frozen
/// retiring direct is parked when it should be released. `retired_direct` staying null is the witness.
#[test]
fn release_drops_a_frozen_retiring_direct_rather_than_parking_it() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let c = st.dedicated(900_000);
        let dp = direct_of(crate::region::lookup(c.ptr).cast_mut()).cast_mut();
        (*dp).region.frozen.store(true, Ordering::Relaxed);
        let before = st.mapped_bytes.load(Ordering::Relaxed);
        assert!(st.release(c.ptr, c.len, true, None), "a retiring frozen direct is still accepted");
        assert!(
            st.retired_direct.is_none(),
            "`[c280]`'s `!frozen` conjunct must keep a frozen direct out of the retired slot"
        );
        assert!(
            st.mapped_bytes.load(Ordering::Relaxed) < before,
            "and it went back through `drop_direct` instead"
        );
    }
}

/// Kills `cap bound dropped` ([arena_test-release-drops-a-frozen-r-1]). A direct larger than 128 MiB is released to the tree rather
/// than cached, even though its `cache_bin` (27 for this size) is a perfectly valid bin: the `size > (128<<20)`
/// disjunct is the only thing that fires. The mutant keeps just the frozen test, so an over-cap non-frozen
/// direct would be left in `direct_cache`. Asserting the cache stays empty and the mapping was released pins
/// the disjunct. This is a >128 MiB mapping but the reservation is lazily committed, so the test costs address
/// space only.
#[test]
fn release_drops_an_over_cap_direct_instead_of_caching_it() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        let over = (128usize << 20) + 1_048_576; // 129 MiB, above the `[c281]` cap, bin 27 < DIRECT_CACHE_BINS
        let c = st.dedicated(over);
        assert!(!c.ptr.is_null(), "a direct of this size must be granted");
        let d = &mut *direct_of(crate::region::lookup(c.ptr).cast_mut()).cast_mut();
        assert!(
            !d.region.frozen.load(Ordering::Relaxed),
            "setup: an ordinary direct is not frozen"
        );
        assert!(d.capacity > (128 << 20), "setup: capacity is above the cap");
        assert!(
            d.cache_bin < DIRECT_CACHE_BINS,
            "setup: its bin is cacheable, so the cap is the only bar"
        );
        let before = st.mapped_bytes.load(Ordering::Relaxed);
        assert!(st.release(c.ptr, c.len, false, None), "the free is accepted");
        assert!(
            st.direct_cache.iter().all(|x| x.is_none()),
            "`[c282]`'s size cap dropped it rather than caching a 129 MiB direct"
        );
        assert!(
            st.mapped_bytes.load(Ordering::Relaxed) < before,
            "and the mapping went back to the tree"
        );
    }
}

/// Kills `temporal key always class` ([arena_test-release-drops-an-over-ca-1]). For a classed run the temporal memo is keyed by class;
/// for an unclassed whole-grant run it is keyed by `FIB_CLASSES + node.rank`. The mutant collapses the key to
/// `cls`, which is 0 for a whole grant, so it looks in (and would clear) the wrong bucket. Storing the memo in
/// the rank band and a decoy in bucket 0, then requiring the rank-band entry to clear, separates the two: the
/// real code clears the rank band and leaves bucket 0; the mutant clears neither.
#[test]
fn release_clears_an_unclassed_temporal_memo_by_its_rank_key() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        assert!(st.prepare_window(FIB_UNITS, 0), "need a real window");
        let ch = st.whole(3, 20_000);
        let reg = NonNull::new(crate::region::lookup(ch.ptr).cast_mut()).unwrap();
        let vw = window_of(reg.as_ptr()).cast_mut();
        let mut rp = ArenaState::run_at(&mut *vw, ch.ptr).expect("the grant located a run");
        let node = crate::topology::TOPOLOGY.nodes[usize::from(rp.as_ref().node)];
        assert_eq!(rp.as_ref().cls, 0, "setup: a whole grant is unclassed");
        rp.as_mut().temporal = true;
        let key = FIB_CLASSES + usize::from(node.rank);
        st.last_temporal[key] = Chunk { ptr: ch.ptr, len: ch.len };
        st.last_temporal[0] = Chunk { ptr: 0x1234 as *mut u8, len: 7 }; // decoy the mutant would wrongly target

        assert!(st.release(ch.ptr, ch.len, false, None), "accepted");
        assert_eq!(
            st.last_temporal[key],
            Chunk::EMPTY,
            "`[c283]` keyed the unclassed run's memo by rank, and cleared it"
        );
        assert_ne!(
            st.last_temporal[0],
            Chunk::EMPTY,
            "bucket 0 (the mutant's wrong key) was not ours to clear and stayed untouched"
        );
        drain_windows(&mut st);
    }
}

/// Kills `quarantine frozen gate dropped` ([arena_test-release-clears-an-unclas-1]). The tombstone quarantine only runs for an
/// unfrozen window: `if quarantine && !frozen`. A frozen whole grant that asks to retire must therefore go
/// straight back to the tree, not into `quarantined`. The mutant drops `!frozen`, so the run would be
/// quarantined anyway. `quarantined[rank]` staying empty is the witness, and `retired_direct`/`parked` are
/// checked too so the test is not satisfied by the grant simply never being accepted.
#[test]
fn release_does_not_quarantine_a_frozen_retiring_whole_grant() {
    let _s = serialise();
    let mut st = ArenaState::new();
    unsafe {
        assert!(st.prepare_window(FIB_UNITS, 0), "need a real window");
        let ch = st.whole(4, 40_000);
        let reg = NonNull::new(crate::region::lookup(ch.ptr).cast_mut()).unwrap();
        let vw = window_of(reg.as_ptr()).cast_mut();
        let rp = ArenaState::run_at(&mut *vw, ch.ptr).expect("the grant located a run");
        let rank = usize::from(rp.as_ref().rank);
        // A real freeze untracks first (`discard_window` at [arena_test-release-does-not-quarant-1] calls `untrack_window`
        // before `frozen` is the steady state), which is what keeps `release_run`'s `tracked == !frozen`
        // debug_assert honest. Freezing a still-tracked window is not a reachable state.
        st.untrack_window(&mut *vw);
        (*vw).region.frozen.store(true, Ordering::Relaxed);

        assert!(
            st.release(ch.ptr, ch.len, true, None),
            "a frozen retiring whole grant is accepted"
        );
        assert!(
            st.quarantined[rank].is_none(),
            "`[c284]`'s `!frozen` conjunct must keep a frozen run out of quarantine"
        );
        assert!(st.parked[rank].is_none(), "`[c285]`'s `!frozen` conjunct skipped parking too");
        drain_windows(&mut st);
    }
}

/// Kills `pop retire flag flipped` ([arena_test-release-does-not-quarant-2]). `pop` calls `release(..., retire = false, ...)`, so an
/// ordinary whole grant is *parked* for reuse ([arena_test-release-does-not-quarant-3]), not quarantined. The mutant flips `pop` to retire, which
/// would divert the grant to `quarantined` ([arena_test-release-does-not-quarant-4]). Reaching the fork needs a whole grant: `allocate` only
/// returns one for `FIB_UNIT <= n <= FIB_DIRECT_LIMIT`, so this uses `Arena::allocate(8192)` and checks the
/// park-or-quarantine split from the public wrapper.
#[test]
fn pop_parks_a_whole_grant_rather_than_quarantining_it() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let c = a.allocate(8192);
        assert!(!c.ptr.is_null(), "the arena serves an 8 KiB whole request");
        let reg = NonNull::new(crate::region::lookup(c.ptr).cast_mut()).unwrap();
        let vw = window_of(reg.as_ptr()).cast_mut();
        let rp = ArenaState::run_at(&mut *vw, c.ptr).expect("the grant located a run");
        let rank = usize::from(rp.as_ref().rank);
        assert_eq!(rp.as_ref().cls, 0, "setup: 8 KiB routes to a whole grant");

        assert!(a.pop(c.ptr, c.len), "`pop` accepts its own grant");
        assert!(
            a.state.parked[rank].is_some(),
            "`pop`'s `retire = false` must take the `[c286]` park branch"
        );
        assert!(
            a.state.quarantined[rank].is_none(),
            "a flipped retire flag would have quarantined it instead"
        );
        drain_windows(&mut a.state);
    }
}

/// Kills `ts_pop retire flag flipped` ([arena_test-pop-parks-a-whole-grant-1]), the mirror of the previous test. `ts_pop` calls [arena_test-pop-parks-a-whole-grant--1]
/// `release(..., retire = true, ...)`, so the same whole grant must be *quarantined* ([arena_test-pop-parks-a-whole-grant-2]), not parked. The [arena_test-pop-parks-a-whole-grant--2]
/// mutant drops the flag, which would park it. Asserting `quarantined[rank]` is set and `parked[rank]` is empty
/// from the public wrapper separates the two spellings.
#[test]
fn ts_pop_quarantines_a_whole_grant_rather_than_parking_it() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let c = a.allocate(8192);
        assert!(!c.ptr.is_null(), "the arena serves an 8 KiB whole request");
        let reg = NonNull::new(crate::region::lookup(c.ptr).cast_mut()).unwrap();
        let vw = window_of(reg.as_ptr()).cast_mut();
        let rp = ArenaState::run_at(&mut *vw, c.ptr).expect("the grant located a run");
        let rank = usize::from(rp.as_ref().rank);

        assert!(a.ts_pop(c.ptr, c.len), "`ts_pop` accepts its own grant");
        assert!(
            a.state.quarantined[rank].is_some(),
            "`ts_pop`'s `retire = true` must take the `[c287]` quarantine branch"
        );
        assert!(
            a.state.parked[rank].is_none(),
            "a dropped retire flag would have parked it instead"
        );
        drain_windows(&mut a.state);
    }
}

/// Row 5 witness for [`Arena::push_zeroed`]: it commits the *whole grant*, not just
/// the request. Upstream zeroes the granted length rather than the requested size, and
/// the block's full capacity comes back because `push` reports the run's capacity rather
/// than the shortened request ([arena-push-7]).
///
/// A port that zeroed only the requested length would pass a fresh-page test by accident -
/// `mmap` hands out zeros - and be wrong the first time a block is reused. So the case is
/// built to be a reuse: dirty a block, release it into the hot slot, then ask for less than
/// its capacity. The tail past the request comes back inside the grant, and it has to be
/// clean. A prefix-only mutant leaves `0xA5` there and fails on the last assertion.
#[test]
fn push_zeroed_commits_the_whole_grant_not_just_the_request() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        // The claim under test, from upstream's `salloc`: `bzero(mem.ptr, mem.len)` at
        // [arena_test-push-zeroed-commits-the-grant-1] uses the granted length, not the caller's request.
        let c = a.allocate(64);
        assert!(!c.ptr.is_null(), "setup: a 64-byte request is served");
        assert_eq!(c.len, 64, "setup: measured capacity for a 64-byte grant");
        // Fill the entire block, including the half no request is going to name.
        core::ptr::write_bytes(c.ptr, 0xA5, c.len);

        assert!(a.state.hot_pop(c.ptr), "arm the hot slot");
        // 64 - 48 = 16 <= 48 / 2 + 31, so [arena-push-6] takes the reuse arm and
        // [arena-push-7] hands back the capacity, not the request.
        let g = a.push_zeroed(48);
        assert_eq!(g.ptr, c.ptr, "the reuse arm returns the same block");
        assert_eq!(g.len, 64, "and the grant is the whole capacity, not 48");

        let whole = core::slice::from_raw_parts(g.ptr, g.len);
        assert!(
            whole.iter().all(|&b| b == 0),
            "the 16 bytes past the request kept their filler: {:?}",
            &whole[48..]
        );

        // [arena-push-zeroed-3]: a zero request is not served, and answers as the
        // empty chunk rather than writing anything.
        let none = a.push_zeroed(0);
        assert!(none.ptr.is_null() && none.len == 0, "0 stays unserved");

        assert!(a.pop(g.ptr, g.len), "the zeroed grant releases back");
        drain_windows(&mut a.state);
    }
}

// ------------------------------------------------------------------------------------ U12 guard, row 10
//
// `Arena::teardown` refuses to run on an inbox holding a foreign block, because upstream's `~__arena` opens
// with `while ( __remote_drain() ) {}` and that drain is not ported. Two tests, not one, because the guard
// was broken in the interesting way for a while: it asserted on `pending`, which `push` never writes, so it
// was a guard that could not fire. A test that only shows the panic today would not have caught that, and a
// test that only shows `pending` stays 0 would not show the panic either. Together they pin both halves of
// the claim: the counter the guard reads moves on a push, and the counter it used to read does not.

#[test]
fn an_inbox_push_moves_the_queue_counters_but_not_pending() {
    let _s = serialise();
    let mut a = Arena::new();
    // A null grant, because `push` moves addresses and stores a null `ptr` without complaint
    // ([mpsc-maybe-nonempty-2]) and nothing here dereferences or frees it: no mapping is needed, so the test
    // exercises the queue counters without touching the allocator's hot paths at all.
    assert!(a.state.inbox.push(core::ptr::null_mut(), 0), "an empty inbox accepts");
    assert_eq!(
        a.state.inbox.reserved(),
        1,
        "a push reserves a slot - this is the counter the new guard reads"
    );
    assert_eq!(
        a.state.pending.load(Ordering::Relaxed),
        0,
        "`pending` is bumped by `__remote_push`, which is unported; an inbox push leaves it at 0, which is \
         exactly why a guard on `pending` alone cannot see a queued block"
    );
    // SAFETY: single-threaded owner, so this is the one consumer the queue's contract allows.
    while unsafe { a.state.inbox.pop() }.is_some() {}
    assert_eq!(
        // SAFETY: same consumer role as the `pop` loop just above.
        unsafe { a.state.inbox.consumed() },
        a.state.inbox.reserved(),
        "a complete drain leaves the guard's equality holding, so the arena can drop"
    );
    a.teardown();
}

#[test]
#[cfg(debug_assertions)]
fn teardown_refuses_an_undrained_inbox() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.state.inbox.push(core::ptr::null_mut(), 0), "an empty inbox accepts");
    // `catch_unwind` rather than `should_panic` on purpose: the panic is raised inside teardown, and a
    // `should_panic` that lets the value drop afterwards would run `Drop::drop` -> `teardown` again with the
    // block still queued. A second panic while unwinding from the first is an abort, not a test failure, so
    // the harness would report a crash instead of the guard working. Draining afterwards makes the drop clean.
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| a.teardown()));
    let err = caught.expect_err("teardown on a non-empty inbox must not be silent");
    let msg = err
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| err.downcast_ref::<&str>().map(|s| (*s).to_string()))
        .unwrap_or_default();
    assert!(msg.contains("undrained foreign free"), "guard fired with the wrong message: {msg}");
    // SAFETY: owner thread, sole consumer, as above.
    while unsafe { a.state.inbox.pop() }.is_some() {}
}

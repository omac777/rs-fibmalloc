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
use crate::config::RUN_BATCH;
use crate::runs::{BatchMagazine, CLASS_MAGAZINES, StackMagazine};
use crate::topology::RANK_COUNT;

/// A `NonNull<Run>` that is never dereferenced. Every use in this file either stores it or compares it, which
/// is inside [`remember_hint`]'s contract: its `r` clause bites only when a hint is later *followed*
/// (`__hint_pop` dereferences at `:1016`), and nothing here follows one.
fn run_sentinel() -> NonNull<Run> {
    NonNull::<Run>::dangling()
}

/// The pages in one window: `__sheet_align / __fib_unit`, i.e. 2 MiB / 4 KiB = 512.
const PAGES_PER_WINDOW: usize = SHEET_ALIGN / FIB_UNIT;

/// The low byte of the golden-ratio multiplier in `:68`. Derived here from the literal rather than typed as a
/// magic number, so a change to the hash is visible as a change in this constant instead of a silent failure.
const WINDOW_SLOT_STRIDE: usize = (0x9e37_79b9usize) & 0xff;

#[test]
fn measured_layout() {
    // The four `#[repr(C)]` types U1 owns, and the two derived tables. Values are the ones the const guards at
    // the foot of arena.rs pin; restated as runtime asserts so a failure names the type instead of only the
    // line, and so `--nocapture` runs leave a record of this profile's sizes.
    assert_eq!(size_of::<RunHint>(), 16, "run_hint: uintptr tag + run pointer (arena.hpp:55-58)");
    assert_eq!(align_of::<RunHint>(), 8, "the alignas(64) is on the array, not the element");
    assert_eq!(size_of::<HintTable>(), 4096, "256 * 16, arena.hpp:61");
    assert_eq!(align_of::<HintTable>(), 64, "alignas(64) on the declarator");
    assert_eq!(size_of::<HotSlot>(), 24, "last_slot: 8 + 8 + 4 + 1 padded to 8 (arena.hpp:48-53)");
    assert_eq!(align_of::<HotSlot>(), 8);
    assert_eq!(size_of::<Chunk>(), 16, "__chunk<byte>: ptr + len (kmemory.hpp:22)");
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
    // Measured with an independent re-implementation of arena.hpp:63-69, not by evaluating hint_index against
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

    // The same slots from the byte addresses a caller would actually pass, i.e. the division at `:74` folded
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
    // The C++ comment at `:66` states the purpose of the multiply: "provisioned runs often start at the same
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
    // `:74`-`:75`: `hints[hint_index(page)] = { page + 1, r }`. The tag is the *allocation's* page plus one -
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
    assert_eq!(got.tag, page + 1, "tag is page + 1 (`:75`)");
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

    // Distinctness of the `+ 1`: an empty entry is tag 0 (`:56`), so a page-0 allocation must not look empty.
    assert_eq!(RunHint::EMPTY.tag, 0);
    assert_ne!(null_tag, RunHint::EMPTY.tag, "page 0 is distinguishable from empty");
}

#[test]
fn remember_hint_overwrites_and_clears_in_place() {
    // `release_run` clears by assigning `{}` to the bound reference (`:412`-`:413`), so the table must allow an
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

    // Every slot starts empty: `hints[hint_count]{}` (`:61`).
    let fresh = HintTable::new();
    for i in 0..HINT_COUNT {
        assert_eq!(fresh.peek(i), RunHint::EMPTY, "slot {i}");
    }
}

#[test]
fn fresh_state_matches_the_cpp_initialisers() {
    // `:26`-`:87`, field by field. Three of these are non-zero and the whole point of the test is that they
    // stay non-zero: a later "tidy up" of the initialisers would otherwise pass every other U1 test.
    let s = ArenaState::new();
    assert!(s.windows.is_none());
    assert!(s.standby.is_none(), "`*standby{{}}` (`:26`) - the half-prepared window starts unset");
    assert!(s.ranks.iter().all(Option::is_none));
    assert!(s.inventory.iter().all(|&n| n == 0));
    assert_eq!(s.rank_mask, 0);
    assert_eq!(s.next_layout, NEXT_LAYOUT_INITIAL, "`__fib_provisioned ? 3u : 0u` (`:30`)");
    // And this profile takes the 0 arm. Compile-time, because the opposite would make the first window 32x too
    // big and nothing at runtime would notice. An earlier note in this lane claimed the 3 arm was live.
    const {
        assert!(
            !PROVISIONED,
            "BYTES_PER_WORKER = 0 and CLASS_DEMAND all-zero, so `:30` takes the 0 arm"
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
    assert_eq!(s.free_pages.load(core::sync::atomic::Ordering::Relaxed), 0);
    assert_eq!(s.mapped_bytes.load(core::sync::atomic::Ordering::Relaxed), 0);
    for t in &s.tier_bytes {
        assert_eq!(t.load(core::sync::atomic::Ordering::Relaxed), 0);
    }
    assert_eq!(s.retained_bytes, 0);
    assert!(!s.provisioned, "`provisioned{{}}` (`:42`) - boot() sets it at `:950`");
    assert!(
        s.populate_write,
        "`populate_write{{ true }}` (`:42`) - the one true initialiser on that line"
    );
    assert!(!s.temporal_used);
    assert_eq!(s.hint_class, 1, "`hint_class{{ 1 }}` (`:43`) - boot skips class 0 (`:942`)");
    assert_eq!(s.hint_filled, 0);
    assert_eq!(s.cadence, 0);
    assert_eq!(s.remote_polls, 1, "`remote_polls{{ 1 }}` (`:46`) - a countdown, see `:1489`");
    assert_eq!(s.hot, HotSlot::default(), "all four members `{{}}` (`:49`-`:52`)");
    assert!(!s.hot.available);
    assert!(s.hot.ptr.is_null());
    assert!(s.hints.peek(0) == RunHint::EMPTY && s.hints.peek(HINT_COUNT - 1) == RunHint::EMPTY);
    assert!(s.recent.iter().all(|m| m.empty()));
    // `pop` is `unsafe` (mpsc.rs:317) because the consumer role is a caller obligation, so emptiness is
    // checked through the queue's own monotone push counter instead - safe, and the right question for a
    // freshly constructed arena, which has had no producer at all.
    assert_eq!(s.inbox.reserved(), 0, "empty inbox: nothing has been pushed");
    assert_eq!(s.pending.load(core::sync::atomic::Ordering::Relaxed), 0);
    assert!(s.overflow_head.is_none());
    assert!(s.overflow_tail.is_none());

    // The gate is uncontended on a fresh arena: `__fib_gate __gate;` (`:859`) is default-constructed.
    // `is_active` (gate.rs:188) is the same flag an owner scope sets, i.e. the port of the field the C++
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
    // (`:33`), two indexed by class and two by rank. If those counts were equal, swapping them would compile
    // and pass. They are not equal, so assert the inequality as well as the values.
    assert_eq!(FIB_CLASSES, 129);
    assert_eq!(RANK_COUNT, 13);
    assert_ne!(FIB_CLASSES, RANK_COUNT);
    assert_eq!(CLASS_MAGAZINES, 25, "`__fib_classes_by_size.count`, NOT FIB_CLASSES");
    assert_ne!(CLASS_MAGAZINES, FIB_CLASSES, "the recent[] trap: 25 vs 129 entries");
    assert_eq!(LAST_TEMPORAL_LEN, 143, "`__fib_classes + __fib_rank_count + 1` (`:37`)");
    assert_eq!(LAST_TEMPORAL_LEN, FIB_CLASSES + RANK_COUNT + 1);
    // Index 142 is the spare slot `:757` writes; index 141 is the highest a rank can reach (`129 + 12`).
    assert_eq!(FIB_CLASSES + RANK_COUNT, 142);
    assert_eq!(FIB_CLASSES + (RANK_COUNT - 1), 141);
    assert_eq!(DIRECT_CACHE_BINS, 64, "`sizeof(usize) * 8` (`:34`)");
    assert_eq!(
        size_of::<[Option<NonNull<Direct>>; DIRECT_CACHE_BINS]>()
            / size_of::<Option<NonNull<Direct>>>(),
        DIRECT_CACHE_BINS
    );

    // Five slots because the class bounds are strictly increasing in exactly one order
    // (`fib_runs.hpp:317`, five arms). A const fact, so checked at build time.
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
    // the same value *only because* `RETAIN_BUDGET` is 0 here; `prepare_window` (`:149`) writes the expression
    // while `:83` names the constant, so the equality is pinned or U2 cannot use the short form.
    //
    // Nothing here asserts `!RUN_BATCH`. `arena.hpp:78` is `__fib_magazine<__fib_run_batch> recent[...]`, so the
    // batch form is a supported profile and the gate builds it (`run-gates-sam.sh:232`, `--all-features`); a
    // `const { assert!(!RUN_BATCH) }` made that stage fail to *compile*, which the coordinator's default-feature
    // measurements could not have surfaced. What this module actually depends on is the alias resolution, which
    // is checked against the concrete types below rather than against the same `cfg!` the alias used.
    const {
        assert!(HOT_ENABLED, "else the retain term and the whole hot path is dead");
        assert!(!SUBTREE_RECLAIM, "the subtree arm of several arena bodies is dead here");
        assert!(!PERSISTENT_MODE, "config.rs:260; gates PER_CLASS_FREE_CACHE");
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
            w.live_objects.load(core::sync::atomic::Ordering::Relaxed),
            usize::from(w.trim) + usize::from(w.retained)
        ),
        (0, 0, 0, 0, 0, 0, 0, 0, 0),
        "every scalar field of Window::new() is zero, which is what a fresh anonymous mapping already reads as"
    );
    assert!(!w.region.direct && !w.region.outside);
    assert!(w.region.owner.is_none() && w.next.is_none() && w.prev.is_none());
    assert!(w.next_rank.iter().all(Option::is_none) && w.prev_rank.iter().all(Option::is_none));
    assert!(
        w.runs
            .iter()
            .all(|r| r.live.iter().all(|l| l.load(core::sync::atomic::Ordering::Relaxed) == 0))
    );
    // If any of these ever become non-zero, the value-init assertion can move onto Window itself and
    // `Probe` can be deleted; that is the reason this test exists rather than being a restatement of `new()`.
}

// ----------------------------------------------------------------------------------- sync_ranks (:113-:133)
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
        assert_eq!(st.rank_mask, 0, "the bit clears only when the head goes null (:130)");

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

// ------------------------------------------------------------------------------------------ account (:107-:110)

#[test]
fn account_stores_the_value_it_is_given() {
    // The distinction worth pinning is store-vs-fetch_add. Upstream passes an already-computed sum
    // (`account(free_pages, free_pages + units)`, `:199`), so the helper must not add again. A test written as
    // "call it once and check the result" would pass against a `fetch_add`, which is the vacuous-green failure
    // this lane keeps being told about; the second call below is what makes it fail instead.
    let c = AtomicUsize::new(10);
    ArenaState::account(&c, 10 + 5);
    assert_eq!(c.load(core::sync::atomic::Ordering::Acquire), 15);
    // A second call overwrites rather than accumulates: a `fetch_add` would leave 15 + 16 = 31 here.
    ArenaState::account(&c, c.load(core::sync::atomic::Ordering::Acquire) + 1);
    assert_eq!(
        c.load(core::sync::atomic::Ordering::Acquire),
        16,
        "account is a store, not a read-modify-write"
    );
    // Zero must be representable, which a CAS-loop or a sentinel-based implementation might not allow.
    ArenaState::account(&c, 0);
    assert_eq!(c.load(core::sync::atomic::Ordering::Acquire), 0);
}

// There is deliberately **no** test for `account`'s release ordering, and that absence is measured rather than
// overlooked. `probes-sam/account-ordering-sam.rs` runs a store-buffer shape on this riscv64 board, 200 000
// rounds per ordering, and gets zero violations for release, relaxed *and* seq_cst alike: the instrument cannot
// tell them apart, so a unit test built on it would stay green against a downgraded store. The ordering itself
// is justified by reading `:107`-`:110` and the surrounding cross-thread loads (`:1181`, `:1376`), and it stays;
// what does not get pretended is a check that cannot fail. A version with power needs sustained two-sided
// hammering with no thread spawn in the loop, which is phase 7 concurrency-harness work.

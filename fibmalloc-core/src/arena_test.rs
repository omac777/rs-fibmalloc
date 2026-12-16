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
    // The C++ comment at `:64` states the purpose of the multiply: "provisioned runs often start at the same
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

#[test]
fn metadata_is_declared_not_implemented() {
    // The stub must not look like a successful allocation. Its behaviour differs by profile: in a debug build
    // the `debug_assert` fires, in release it returns `None`. Testing only one arm would make the test fail on
    // the other, and `cargo test` here runs under both mittest's debug and release check paths.
    let r = std::panic::catch_unwind(metadata::<Window>);
    if cfg!(debug_assertions) {
        assert!(r.is_err(), "a debug build must fail loudly rather than report a mapping failure");
    } else {
        // Release: the stub cannot allocate, so the honest answer is None, which is what every call site in the
        // header already treats as an allocation failure (`:146`, `:643`).
        assert!(r.unwrap().is_none(), "a release build must not claim a mapping it never made");
    }
}

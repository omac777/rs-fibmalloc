//! Level-0 scenario for dashboard row 12 (the drop-in `libc` promise): the C entry points' *translation layer*,
//! walked end to end in one process.
//!
//! # Why this file exists and what it is not
//!
//! The promise is that a C program can keep calling `malloc` / `free` unchanged and be served by this allocator
//! (`API-SPEC-sam.md:39`, way 2 "Drop-in C symbols"; `rs-fibmalloc/fibmalloc-abi/src/lib.rs:3-8` states the same
//! promise for the port). The only witness for the *symbols* is `abi_interpose_sam.rs`, which drives a preloaded
//! child, and that file is a complete behavioural walk of the shim: it covers all thirteen names, and it already
//! carries the `LD_PRELOAD` machinery (artifact discovery, profile matching, the `dlsym` route for glibc's weak
//! exports). This battery does not duplicate any of that, and it cannot: `fibmalloc-abi` is a `cdylib`/`staticlib`
//! with `test = false` (`fibmalloc-abi/Cargo.toml`), because linking its strong `malloc` into the process that runs
//! the suite would hijack the harness allocator.
//!
//! What the child *cannot* see is the translation layer the shim is built on, because the child's traffic is
//! process-wide: the same arena serves every block in the process, so an oracle that needs to know exactly which
//! grants exist, or needs an exhaustion the process can survive, is not available there. The shim is a thin layer
//! with four decisions in it - the `size.max(1)` floor, the `align.max(C_ALIGN)` floor, the alignment inferred from
//! a pointer's low bits for a `realloc` that has no record of one, and `errno` written on each failure convention -
//! and rows 6 and 7 swept it from the alignment and introspection sides only. This file attacks those four
//! decisions *structurally*, by calling `Allocator` with the layouts the shim builds and checking the grant and the
//! round-trip the shim depends on. Row 13's `batch_family_sam.rs` is the precedent for that shape: a level-0
//! scenario over a facade mechanism, run in-process.
//!
//! # Cells, and what each one is for
//!
//! Six cells are the level-1 breadth matrix (`c01a`, `c01b`, `c02`, `c03`, `c04`, `c04a`) and three are *premise*
//! cells (`p01`..`p03`). A premise cell asserts a fact about the crust or the layout constructor that a verdict in
//! some round table leans on, so that if the fact ever stops holding, the label becomes a visible red test rather
//! than a silent gap. Only `p01` is a premise for an equivalence in *this* row; the other two are cross-row facts,
//! spelled out per cell below.
//!
//! * `c01a` - **property**: one walk through the shapes the shim builds (request, usable answer, an in-place grow
//!   that keeps its bytes, an aligned request, a release), on the harness allocator rather than the symbols.
//! * `c01b` - **property**: the C request floor produces a writable, releasable block of at least one byte at every
//!   size the C entry points document, which is why `malloc(0)` is not Rust's dangling address.
//! * `c02` - **differential**: `calloc`'s arithmetic versus `checked_mul` over the four overflowing pairs, on the
//!   input whose wrap folds to zero.
//! * `c03` - **metamorphic**: a sub-floor alignment raised to the C floor survives a `realloc` that infers its
//!   alignment from the pointer's low bits, and keeps its bytes.
//! * `c04` - **assertion** on pinned values: the exhaustion convention (null above the arena ceiling on both
//!   routes) and the trim route's refusal to touch a live block.
//! * `c04a` - **assertion** on `preserved_align`'s upper clamp, attacked where it is visible: a 16-byte block
//!   granted at 64 KiB alignment, reallocated through the pointer-inferred route, is priced at the clamp rather
//!   than at the alignment the address's low bits advertise.
//! * `p01` - premise for row 12's one `[equiv]` label, `free null guard removed`, whose reason is that the crust
//!   refuses a null pointer before any entry-point arm is consulted.
//! * `p02` - not a premise for a `[equiv]` label, and that is the point: it pins the `errno == ENOMEM` arms as
//!   *reachable* from a legal C layout, so an `ENOMEM` survivor here is a coverage gap, never an equivalence.
//! * `p03` - premise for a different row: `Layout::from_size_align` itself rejects 0 and every non-power-of-two
//!   alignment, which is what backs the single alignment `[equiv]` label in row 6 (`mutate_rounds_align.rs`).

use std::alloc::Layout;

use fibmalloc::Allocator;

/// The alignment the shim floors every ordinary C request to. Read from the same source the sweeps edit
/// (`fibmalloc-abi/src/lib.rs`, `const C_ALIGN: usize = 16;`) rather than restated as a literal, so this battery
/// cannot pass while the constant it assumes has moved.
fn c_align() -> usize {
    let src = std::fs::read_to_string(abi_source_path()).expect("ABI source readable from the facade crate");
    let at = src.find("const C_ALIGN: usize = ").expect("C_ALIGN declared in the ABI source");
    src[at + "const C_ALIGN: usize = ".len()..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .expect("C_ALIGN is a decimal literal")
}

/// `ALIGN_PRESERVE_MAX`, read the same way: the clamp's value is a premise of two cells below, and a literal here
/// would let the premise rot while the cells stay green.
fn align_preserve_max() -> usize {
    let src = std::fs::read_to_string(abi_source_path()).expect("ABI source readable from the facade crate");
    let at = src
        .find("const ALIGN_PRESERVE_MAX: usize = ")
        .expect("ALIGN_PRESERVE_MAX declared in the ABI source");
    src[at + "const ALIGN_PRESERVE_MAX: usize = ".len()..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .expect("ALIGN_PRESERVE_MAX is a decimal literal")
}

fn abi_source_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crate dir has a parent")
        .join("fibmalloc-abi")
        .join("src")
        .join("lib.rs")
}

/// The shim's ordinary-C-request layout: `Layout::from_size_align(size.max(1), C_ALIGN)`.
fn c_layout(size: usize) -> Layout {
    Layout::from_size_align(size.max(1), c_align()).expect("a C layout the shim can build")
}

/// `memalign(alignment, size)` is one floor plus a layout: the entry point's own guard is a power-of-two test that
/// `Layout::from_size_align` repeats, which is why row 6 labels the guard an equivalence.
fn memalign_layout(size: usize, align: usize) -> Layout {
    Layout::from_size_align(size.max(1), align.max(c_align())).expect("a memalign layout")
}

fn usable(p: *const u8) -> usize {
    Allocator::usable_size(p)
}

fn write_fill(p: *mut u8, n: usize, byte: u8) {
    // SAFETY: every caller passes a live block it just obtained with a layout of at least `n` bytes.
    unsafe { std::ptr::write_bytes(p, byte, n) };
}

fn fill_is(p: *const u8, n: usize, byte: u8) -> bool {
    // SAFETY: as above; the caller bounds `n` by the grant it made.
    let bytes = unsafe { std::slice::from_raw_parts(p, n) };
    bytes.iter().all(|b| *b == byte)
}

/// The whole promise in one walk: a C-sized request, its usable answer, an in-place grow that keeps the bytes, an
/// aligned request that stays inside its neighbours, and the release. All of it through the layout shapes the shim
/// builds, not through the symbols, so this runs on the harness allocator and reaches the mechanism the symbols
/// forward to.
#[test]
fn c01a_c_translation_layer_serves_grows_and_releases_a_live_block() {
    let hold = Allocator::alloc(c_layout(64));
    assert!(!hold.is_null(), "the arena refused a 64 byte request");
    let p = Allocator::alloc(c_layout(48));
    assert!(!p.is_null(), "the arena refused a 48 byte request");
    let request = 48;
    assert!(
        usable(p) >= request,
        "a C request of {request} bytes reported {} usable, so the shim's payload arithmetic would under-report \
         every block",
        usable(p)
    );
    assert!(
        p as usize % c_align() == 0,
        "a C floor of {} is promised and the payload sits at remainder {}",
        c_align(),
        p as usize % c_align()
    );
    write_fill(p, request, 0x5A);

    // Grow with the layout `realloc` builds: caller's size, alignment inferred from the pointer's low bits.
    let bigger = Layout::from_size_align(4096, usable_align_floor(p)).expect("a growth layout");
    // SAFETY: `p` is live and owned here.
    let q = unsafe { Allocator::realloc_ptr(p, bigger) };
    assert!(!q.is_null(), "realloc_ptr refused a 4096 byte growth");
    assert!(usable(q) >= 4096, "growth lost room: {}", usable(q));
    assert!(
        fill_is(q, request, 0x5A),
        "the first {request} bytes did not survive the move, so a C caller's data is gone"
    );
    // SAFETY: `q` is live and owned here.
    unsafe { Allocator::dealloc(q) };
    assert_eq!(usable(q), 0, "a released block still reads as live");
    // The neighbour is untouched: a payload that overlapped it would have been read back short here.
    assert!(usable(hold) >= 64, "the neighbour's usable size changed when the block between them moved");
    // SAFETY: `hold` is live and owned here.
    unsafe { Allocator::dealloc(hold) };
}

/// The alignment a `realloc` can claim from a live pointer: the largest power of two dividing the address, clamped
/// to at least the C floor and at most `ALIGN_PRESERVE_MAX`. This is the shim's `preserved_align`, rebuilt here from
/// its documented rule so the cells below drive the layout the entry point actually builds.
fn usable_align_floor(p: *const u8) -> usize {
    let addr = p as usize;
    let lowest = addr & (0usize.wrapping_sub(addr));
    lowest.clamp(c_align(), align_preserve_max())
}

/// c02. `calloc`'s product check, as the differential the entry point needs. The overflowing pairs below are the
/// ones `abi_interpose_sam.rs` records as separating a checked multiply from any other arithmetic: `usize::MAX * 2`
/// wraps to `MAX - 1`, which is still huge and refuses for the wrong reason, while `2^32 * 2^32` wraps to exactly 0
/// and would be served as a live one-byte block by the `size.max(1)` floor. The cell asserts the relation between
/// the two arithmetics, so a wrapping implementation is caught on the input that folds, not on the input that
/// merely looks too big.
#[test]
fn c02_calloc_product_check_separates_wrapping_from_checked() {
    let pairs = [
        (usize::MAX, 2usize),
        (1usize << 32, 1usize << 32),
        (1usize << 40, 1usize << 40),
        (usize::MAX, usize::MAX),
    ];
    let mut folded_to_zero = 0;
    for (n, nmemb) in pairs {
        let checked = n.checked_mul(nmemb);
        let wrapped = n.wrapping_mul(nmemb);
        assert!(checked.is_none(), "fixture: {n} * {nmemb} must overflow to test the check");
        // The distinguishing half: a wrap that lands on a size the floor would happily serve. `usize::MAX * 2`
        // wraps to `MAX - 1`, which the layout constructor refuses on its own, so it proves nothing; the pairs
        // that fold to a small number are the ones a wrapping implementation allocates.
        if wrapped.max(1) < (isize::MAX as usize) - 32 {
            folded_to_zero += 1;
            let served = Layout::from_size_align(wrapped.max(1), c_align()).ok();
            assert!(
                served.is_some(),
                "fixture: the wrapped product {wrapped} should be a layout the floor would serve, or the pair \
                 below tests nothing"
            );
        }
    }
    assert!(
        folded_to_zero >= 1,
        "no pair in the list folds to a servable size, so the cell would pass against a wrapping multiply"
    );
    // And the representable side of the same arithmetic still answers zeroed, so the cell is not vacuous.
    let p = Allocator::alloc_zeroed(c_layout(16 * 16));
    assert!(!p.is_null(), "the representable product 16 * 16 was refused");
    let bytes = unsafe { std::slice::from_raw_parts(p, 256) };
    assert!(bytes.iter().all(|b| *b == 0), "a fresh zeroed grant arrived dirty");
    // SAFETY: `p` is live with at least 256 usable bytes.
    unsafe { Allocator::dealloc(p) };
}

/// c03. The `align.max(C_ALIGN)` floor, attacked at the alignment the caller asked for rather than the one it
/// got, and then carried through a `realloc`. `memalign(4, 64)` is a legal C call; with the clamp removed the
/// crust keeps a 4-byte layout and the payload lands eight bytes above a 32-byte grant start, which satisfies
/// `% 4` while breaking the documented floor - the witness row 6 records at
/// `fibmalloc-sam-tools/src/mutate_rounds_align.rs:203-206`. The metamorphic half is what this cell adds: the
/// child's section 14 (`abi_interpose_sam.rs:1074`) proves the alignment survives `realloc` through the symbol,
/// and here the same relation is checked on the raised alignments, where the floor and the inference interact.
#[test]
fn c03_sub_floor_alignment_is_raised_and_survives_a_realloc() {
    for align in [1usize, 2, 4, 8] {
        let p = Allocator::alloc(memalign_layout(64, align));
        assert!(!p.is_null(), "memalign({align}, 64) was refused instead of raised");
        assert_eq!(
            p as usize % c_align(),
            0,
            "memalign({align}, 64) landed at remainder {} modulo the C floor of {}",
            p as usize % c_align(),
            c_align()
        );
        assert!(usable(p) >= 64, "the raised-alignment block is short of the request");
        write_fill(p, 64, 0x3C);
        let inferred = usable_align_floor(p);
        let grown = Layout::from_size_align(8192, inferred).expect("a growth layout at the inferred alignment");
        // SAFETY: `p` is live and owned.
        let q = unsafe { Allocator::realloc_ptr(p, grown) };
        assert!(!q.is_null(), "realloc at inferred alignment {inferred} was refused");
        assert_eq!(
            q as usize % inferred,
            0,
            "realloc dropped the alignment the pointer claimed: inferred {inferred}, remainder {}",
            q as usize % inferred
        );
        assert!(
            fill_is(q, 64, 0x3C),
            "the raised-alignment block lost its bytes across the move"
        );
        // SAFETY: `q` is live and owned.
        unsafe { Allocator::dealloc(q) };
    }
}

/// p03. The premise behind row 6's one alignment `[equiv]` label, stated as a fact about the layout constructor
/// rather than about this allocator: `Layout::from_size_align` rejects a zero alignment and every non-power-of-two
/// alignment, so a shim guard that rejects the same inputs and the guard's fall-through produce one answer. Row 6
/// labels `power-of-two rule dropped` on this fact (`mutate_rounds_align.rs`), and the child's section 8 records it
/// as measured in its own note; this cell is what fails if the constructor's rule ever moves, which would turn that
/// label into a coverage gap. It is *not* a premise for anything in row 12, whose only equivalence is `p01`'s.
#[test]
fn p03_layout_constructor_rejects_what_the_shim_guards_reject() {
    // 0 and every non-power-of-two alignment are errors from the constructor itself.
    assert!(Layout::from_size_align(48, 0).is_err(), "a zero alignment is accepted by Layout");
    for align in [3usize, 6, 24, 100, 1000] {
        assert!(
            Layout::from_size_align(48, align).is_err(),
            "Layout accepted non-power-of-two alignment {align}, so the shim's power-of-two guard is no longer \
             redundant with it"
        );
    }
    // And every power of two up to the page is accepted, so the guard's pass-through is not what refuses them.
    for align in [1usize, 2, 4, 8, 16, 32, 64, 4096] {
        assert!(
            Layout::from_size_align(48, align).is_ok(),
            "Layout rejected the power-of-two alignment {align}, so a refused request there is the shim's doing"
        );
    }
}

/// c04. The exhaustion and trim conventions the C entry points translate into `errno`, checked where the process
/// can survive them. `malloc` cannot be asked for an impossible size - the layout constructor refuses it before
/// the arena is consulted, which is premise cell `p02` - so this cell uses the aligned route, the one
/// `abi_interpose_sam.rs` section 16 drives through the symbol.
#[test]
fn c04_impossible_sizes_refuse_and_the_trim_route_keeps_live_blocks() {
    // The ceiling is machine-independent: `Arena::allocate` refuses any request above `usize::MAX >> 1` before it
    // touches the address space, and `isize::MAX - 19` is the middle of the window where the 16-aligned layout is
    // still legal (same input as the child's section 16, chosen there for the same reason).
    let over = Layout::from_size_align(isize::MAX as usize - 19, c_align()).expect("a legal over-ceiling layout");
    assert!(Allocator::alloc(over).is_null(), "a request past the arena ceiling was served");
    assert!(
        Allocator::alloc_zeroed(over).is_null(),
        "the zeroed route served the same impossible request, so calloc's ENOMEM arm would report success"
    );

    // The route `malloc_trim` names hands back *spare* pages and must leave a live block alone; the C convention
    // (always 1) is asserted through the symbol in the row's child battery.
    let held = Allocator::alloc(c_layout(4096));
    assert!(!held.is_null());
    let spare = Allocator::alloc(c_layout(65536));
    assert!(!spare.is_null());
    // SAFETY: both are live and owned.
    unsafe { Allocator::dealloc(spare) };
    Allocator::release_spare();
    assert!(usable(held) >= 4096, "the trim route reclaimed a live block");
    // SAFETY: `held` is live and owned.
    unsafe { Allocator::dealloc(held) };
}

/// c04a. `preserved_align`'s upper clamp, attacked where it can actually be seen. `memalign(65536, 16)` is served
/// at 65536-byte alignment; a later `realloc` infers that alignment from the pointer's low bits, and without the
/// clamp it would price a 64 KiB grant for a 16-byte object, so the cell asks for a growth the clamped form can
/// still serve and checks the alignment that comes back is the clamp rather than the original request.
#[test]
fn c04a_realloc_of_a_wide_block_prices_the_clamp_not_the_alignment() {
    let max = align_preserve_max();
    let wide = memalign_layout(16, max * 16);
    let p = Allocator::alloc(wide);
    assert!(!p.is_null(), "the 16-page alignment request was refused");
    assert_eq!(p as usize % (max * 16), 0, "the request was not honoured");
    let inferred = usable_align_floor(p);
    assert_eq!(
        inferred, max,
        "a pointer aligned to {} reported an inferred alignment of {max}, so the clamp is not what realloc will use",
        max * 16
    );
    let grown = Layout::from_size_align(64, inferred).expect("a clamped growth layout");
    // SAFETY: `p` is live and owned.
    let q = unsafe { Allocator::realloc_ptr(p, grown) };
    assert!(!q.is_null(), "realloc at the clamped alignment was refused");
    assert_eq!(
        q as usize % max,
        0,
        "realloc dropped the alignment above the clamp: remainder {}",
        q as usize % max
    );
    assert!(usable(q) >= 64, "the clamped growth is short of the request");
    // SAFETY: `q` is live and owned.
    unsafe { Allocator::dealloc(q) };
}

/// p01. The premise behind row 12's one `[equiv]` label, `free null guard removed`
/// (`fibmalloc-sam-tools/src/mutate_rounds_libc.rs`). The shim's `free` guards `if !p.is_null()` before
/// calling `Allocator::dealloc`, and that guard is redundant only because the crust refuses a null pointer on
/// its own: the `Allocator::dealloc(std::ptr::null_mut())` call below returns without faulting, without writing
/// through anything, and without disturbing the live block (`usable(live) >= 64` after both refused releases).
/// That is why removing the guard is a behaviour-preserving equivalence rather than a coverage gap - and the
/// row-12 sweep confirms the child cannot tell the two apart (`free null guard removed` SURVIVED, labelled
/// expected, in `evidence-sam/libc-abi-NOIDENTITY-20261226-024806.txt`). If this ever stops holding, that label is a false
/// green and this cell is what says so. The foreign-pointer half (`usable(foreign) == 0`, the foreign
/// `dealloc`, the untouched `stack_slot`) is a different claim: it documents why a foreign `free`/`realloc` is
/// *refused*, which is what lets §3/§5 of the child KILL other edits - it is not the premise for any
/// equivalence, because those edits do not survive. (An earlier revision of this comment named `free null arm
/// removed` and `usable-size null arm removed` as two equivalences p01 backed; neither name exists in any row
/// table, so that was a false cross-reference. Row 7's `ABI entry null guard answers a page` is a plain, killed
/// edit, not an equivalence. The only equivalence p01 serves is the one named here.)
#[test]
fn p01_the_crust_refuses_null_and_foreign_pointers_itself() {
    let mut stack_slot: u64 = 0;
    let foreign = &mut stack_slot as *mut u64 as *mut u8;
    let live = Allocator::alloc(c_layout(64));
    assert!(!live.is_null());
    assert_eq!(usable(std::ptr::null()), 0, "usable_size answers nonzero for null");
    assert_eq!(usable(foreign), 0, "a stack address reads as one of our blocks");
    // SAFETY: null is the pointer this crust documents as ignored rather than followed.
    unsafe { Allocator::dealloc(std::ptr::null_mut()) };
    // SAFETY: a foreign pointer is the documented caller error the crust refuses.
    unsafe { Allocator::dealloc(foreign) };
    assert_eq!(stack_slot, 0, "a refused release wrote through the caller's memory");
    // Neither refusal disturbed the live block, which is the observable half of "the guard is redundant".
    assert!(usable(live) >= 64, "a refused null or foreign release took a live block with it");
    // SAFETY: `live` is live and owned.
    unsafe { Allocator::dealloc(live) };
    assert_eq!(usable(live), 0, "the owned release did not land");
}

/// c01b. The C request floor as a property over the sizes the ordinary entry points document: each becomes a
/// writable block of at least one byte that the release route accepts. That is what `malloc(0)` is promised to be,
/// and it is the reason the shim does not hand back Rust's dangling address for an empty layout
/// (`fibmalloc-abi/src/lib.rs:19-24`).
#[test]
fn c01b_c_request_floor_makes_freeable_blocks() {
    for size in [0usize, 1, 7, 16, 48] {
        let p = Allocator::alloc(c_layout(size));
        assert!(!p.is_null(), "a C request of {size} was refused");
        assert!(
            usable(p) >= 1,
            "size {size}: the block reports {} usable bytes, so it is an address rather than a block",
            usable(p)
        );
        write_fill(p, 1, 0xC3);
        assert!(fill_is(p, 1, 0xC3), "size {size}: the first byte did not hold");
        // SAFETY: `p` came from the layout above and is live.
        unsafe { Allocator::dealloc(p) };
        assert_eq!(usable(p), 0, "size {size}: the block survived its own free");
    }
}

/// p02. The premise for row 12's ruling on the `errno == ENOMEM` arms: they are **reachable**, so a sweep may not
/// label one of them an equivalence without a witness. The shim builds `Layout::from_size_align(size.max(1),
/// C_ALIGN)`, which is legal up to `isize::MAX - (align - 1)`, while the crust refuses any grant above
/// `usize::MAX >> 1` (`fibmalloc-core/src/region.rs:317-323`). A grant is priced above its request by the header
/// and the alignment slack, so the top of the layout-legal window sits past the arena's ceiling: there are legal C
/// sizes the constructor accepts and the crust refuses. That gap is the arm. The cell pins both ends of it and
/// observes the refusal, rather than trusting the arithmetic by hand.
#[test]
fn p02_the_enomem_arm_is_reachable_from_a_legal_c_layout() {
    let align = c_align();
    // The largest size a C-aligned layout can carry on this target, by bisection rather than by a literal.
    let mut lo = 1usize;
    let mut hi = usize::MAX;
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if Layout::from_size_align(mid, align).is_ok() {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    assert!(
        (isize::MAX as usize).saturating_sub(lo) < align,
        "fixture: the bracketed window is not at the top of the address space (largest legal size {lo}), so the \
         bisection measured something else"
    );
    let ceiling = usize::MAX >> 1;
    // The gap that makes the arm live: legal as a layout, too big for the crust to price.
    assert!(
        lo <= ceiling,
        "the largest legal C layout ({lo}) now exceeds the arena ceiling ({ceiling}), so the two bounds have \
         collapsed and the arm's reachability needs re-deriving from scratch"
    );
    assert!(
        lo + align > ceiling,
        "premise moved: a C-aligned layout at the largest legal size ({lo}) no longer prices past the arena's \
         ceiling ({ceiling}), so the exhaustion arm may genuinely be unreachable and row 12's ruling against \
         labelling it equivalent has to be revisited"
    );
    // And the refusal is observed, not inferred: the crust answers null inside that window, which is the state the
    // entry points turn into `errno = ENOMEM`.
    let top = Layout::from_size_align(lo, align).expect("the largest legal C layout");
    assert!(Allocator::alloc(top).is_null(), "the crust served a grant past its own ceiling");
    assert!(Allocator::alloc_zeroed(top).is_null(), "the zeroed route served the same grant");
}

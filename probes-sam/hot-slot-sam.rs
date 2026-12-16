// Rust-side layout probe for the arena lane. Companion to probes-sam/layout-claims-sam.cpp: that one
// measures the C++ transcription, this one measures the Rust shapes, so the two can be compared
// instead of assumed equal.
//
// TRANSCRIPTION RISK, the same caveat as the C++ probe. Everything here is a copy of something, so a
// number proves what the copy implies and not more. The copies are graded, because they are not equally
// trustworthy:
//
//   A. `HotSlot` mirrors upstream's `last_slot` (fibmalloc-upstream-sam/src/arena.hpp:48-53), four
//      fields read off the header. There is no way to avoid transcribing this one: arena.rs does not
//      exist yet, so the crate has no type to link. It is small enough to check by eye, which is the
//      whole point of the probe existing.
//   B. The shipped sizes come from the REAL crate types, not copies: `fibmalloc_core::runs::{Lengths,
//      Claims, Deferred, Run, Direct, Window}`. No drift is possible in this section, and section C is
//      only as good as its agreement with it.
//   C. The widened forms must be mirrored, because `Lengths` and `Claims` are unit structs and an
//      outside probe cannot give them fields. So `RunMirror` restates the field list of `runs.rs:292`.
//      That mirror is CHECKED rather than trusted: its shipped form must equal the real `size_of::<Run>()`
//      below, and if it ever stops equaling 280 the mirror has drifted and the deltas it produces are
//      void. Fix this file, not `runs_test.rs`.
//
// Build and run, from the repo root, linking the built rlib so section B uses the real types:
//   cargo build --offline
//   rustc -O --edition 2021 --extern fibmalloc_core=target/debug/deps/libfibmalloc_core.rlib \
//         -L target/debug/deps -o /tmp/hot-slot-sam probes-sam/hot-slot-sam.rs && /tmp/hot-slot-sam
// Exits nonzero if any figure below disagrees with what docs-sam/fibmalloc-arena-config-sam.md records.

#![allow(dead_code)]

use core::mem::{align_of, size_of};
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU16, AtomicU8};
use fibmalloc_core::runs::{Claims, Deferred, Direct, Lengths, Run, Window};

struct RunOpaque;
struct WindowOpaque;

// ---------------------------------------------------------------------------
// A. arena.hpp:48-53  byte *ptr; __fib_run *run; unsigned slot; bool available;
// The arena lane's reported shape verbatim, then the variants needed to show the conclusion does not
// depend on which spelling is chosen.
// ---------------------------------------------------------------------------
#[repr(C)]
struct HotSlot {
    ptr: *mut u8,
    run: Option<NonNull<RunOpaque>>,
    slot: u32,
    available: bool,
}

// `run` as a bare pointer, which is literally what upstream has. Option<NonNull<T>> is supposed to be
// the size-preserving niche form; if the two disagreed that would be the interesting finding.
#[repr(C)]
struct HotSlotRawPtr {
    ptr: *mut u8,
    run: *mut RunOpaque,
    slot: u32,
    available: bool,
}

// Same fields, the two small ones swapped: repr(C) still yields the same size, because `available`
// moves into the hole after `slot` rather than creating a new one.
#[repr(C)]
struct HotSlotSwapped {
    ptr: *mut u8,
    run: *mut RunOpaque,
    available: bool,
    slot: u32,
}

// Same fields with NO repr attribute. The size agrees but for a reason that is not guaranteed, so this
// variant is here to be compared against, not to be relied on.
struct HotSlotUnlaid {
    ptr: *mut u8,
    run: *mut RunOpaque,
    slot: u32,
    available: bool,
}

// ---------------------------------------------------------------------------
// C. the widened forms. Field-for-field copies of runs.rs:292-371 with the erased members replaced by
// the arrays the enabled instantiation would carry: u16 requested[128] (fib_runs.hpp:116) and
// usize sizes[128] (fib_runs.hpp:77). AtomicU16 rather than u16 because upstream reaches for
// atom::store/atom::load around `requested` (:121, :127) and has no such call around `sizes`.
// ---------------------------------------------------------------------------
// No repr attribute: the natural alignment is the point, since upstream's `u16 requested[128]` has
// alignment 2 and `usize sizes[128]` has alignment 8, and a repr(align) here would silently change the
// delta being measured.
struct LengthsOn {
    requested: [AtomicU16; 128],
}
struct ClaimsOn {
    sizes: [usize; 128],
}

macro_rules! mirror {
    ($name:ident, $deferred:ty, $lengths:ty) => {
        struct $name {
            window: Option<NonNull<WindowOpaque>>,
            next: Option<NonNull<RunOpaque>>,
            prev: Option<NonNull<RunOpaque>>,
            live: [AtomicU8; 128],
            dead: [u64; 2],
            vacant_bits: [u64; 2],
            address: *mut u8,
            capacity: u32,
            reciprocal: u32,
            node: u16,
            stride: u16,
            slots: u16,
            used: u16,
            retired: u16,
            cls: u8,
            tier: u8,
            magazine: u8,
            listed: bool,
            parked: bool,
            temporal: bool,
            trim: bool,
            rank: u8,
            deferred: $deferred,
            lengths: $lengths,
        }
    };
}

// The shipped mirror, which must agree with the real `Run` or nothing below this line is worth much.
// The claims array belongs INSIDE Deferred (fib_runs.hpp:97), not on the run, so the scrub variants
// swap the deferred member's type rather than the deferred member itself.
mirror!(RunMirrorShipped, Deferred, Lengths);
mirror!(RunMirrorRedzone, Deferred, LengthsOn);
mirror!(RunMirrorScrub, DeferredMirrorScrub, Lengths);
mirror!(RunMirrorBoth, DeferredMirrorScrub, LengthsOn);

struct DeferredMirrorScrub {
    next: Option<NonNull<Deferred>>,
    base: *mut u8,
    ready: [u64; 2],
    retire: [u64; 2],
    stride: u16,
    claimed: ClaimsOn,
}

// hints: upstream declares the array `alignas(64)` at arena.hpp:61. Rust has no aligned field, so the
// effect needs a wrapper type, which is the pattern mpsc.rs:151-162 already uses for the same problem.
#[repr(C)]
struct RunHint {
    tag: usize,
    run: *mut RunOpaque,
}
struct HintsBare {
    hints: [RunHint; 256],
}
#[repr(align(64))]
struct HintsAligned {
    hints: [RunHint; 256],
}
#[repr(align(64))]
struct HintsAlignedTail {
    hints: [RunHint; 256],
    after: u32,
}
#[repr(C)]
struct HintsBareTail {
    hints: [RunHint; 256],
    after: u32,
}
#[repr(align(64))]
struct OneHint {
    one: RunHint,
}

static mut FAILURES: u32 = 0;

fn check(what: &str, got: usize, want: usize) {
    let ok = got == want;
    println!("  {:52} {:7} {}", what, got, if ok { "ok" } else { "MISMATCH" });
    if !ok {
        println!("      expected {}", want);
        // Single-threaded probe; the counter exists so a wrong figure fails the run rather than only
        // printing something a reader has to notice.
        unsafe { FAILURES += 1 };
    }
}

fn main() {
    println!("== A. arena.hpp:48-53 last_slot, in every Rust spelling ==");
    check("HotSlot (repr C, as reported)", size_of::<HotSlot>(), 24);
    check("  alignof", align_of::<HotSlot>(), 8);
    check("HotSlot with bare *mut run", size_of::<HotSlotRawPtr>(), 24);
    check("HotSlot with the small fields swapped", size_of::<HotSlotSwapped>(), 24);
    check("HotSlot without repr(C): size agrees too", size_of::<HotSlotUnlaid>(), 24);
    println!("  offsets, repr(C): ptr=0 run=8 slot=16 available=20 (field sizes 8,8,4,1; sum 21)");
    println!("  21 rounds up to a multiple of alignof 8, which is 24. There is no fourth pad byte, so");
    println!("  the reported 32 has 8 bytes nothing accounts for. The bare-pointer and Option<NonNull>");
    println!("  forms agree, which is the niche optimisation doing its job, and the no-repr form agrees");
    println!("  in SIZE only: without repr(C) the field order is the compiler's, so offset 16 for slot");
    println!("  is not promised and any offset-sensitive use would silently read the wrong bytes.");

    println!("\n== B. the real crate types (runs.rs), no transcription ==");
    check("Lengths (runs.rs:217)", size_of::<Lengths>(), 0);
    check("Claims  (runs.rs:255)", size_of::<Claims>(), 0);
    check("Deferred (runs.rs:236)", size_of::<Deferred>(), 56);
    check("  alignof", align_of::<Deferred>(), 8);
    check("Run (runs.rs:292)", size_of::<Run>(), 280);
    check("  alignof", align_of::<Run>(), 8);
    check("Direct (runs.rs:533)", size_of::<Direct>(), 136);
    // Window's size is PRINTED, not pinned. runs_test.rs deliberately only bounds it
    // (`window_footprint_is_in_the_expected_order_of_magnitude`, runs_test.rs:654-665) and says so:
    // exact byte parity with C++ would need a compiler probe. This probe is that probe, so the figure
    // belongs here as an observation and a regression tripwire, not as an assertion of truth.
    println!("  Window (runs.rs:460) = {} (printed, not asserted)", size_of::<Window>());
    println!("  C++ probe figures for the same shapes: Deferred 56, Run 280, Direct 128, Window 149560");
    println!("  Direct is Rust 8 larger, Window is Rust 8 smaller: they do NOT share one cause, so the");
    println!("  doc records them as two observations rather than one explanation.");

    println!("\n== C. the widened forms, mirrored and cross-checked ==");
    check("LengthsOn  = [AtomicU16; 128]", size_of::<LengthsOn>(), 256);
    check("ClaimsOn   = [usize; 128]", size_of::<ClaimsOn>(), 1024);
    check("DeferredMirrorScrub", size_of::<DeferredMirrorScrub>(), 1080);
    // The gate on the rest of this section: if the shipped mirror no longer equals the real type, the
    // mirror has drifted and the deltas below measure the drift, not the layout.
    let mirror_base = size_of::<RunMirrorShipped>();
    check("mirror agrees with the real Run", mirror_base, size_of::<Run>());
    println!(
        "  per-switch delta: lengths=+{} claims=+{} both=+{}",
        size_of::<RunMirrorRedzone>() - mirror_base,
        size_of::<RunMirrorScrub>() - mirror_base,
        size_of::<RunMirrorBoth>() - mirror_base
    );
    check("  lengths delta matches C++", size_of::<RunMirrorRedzone>() - mirror_base, 256);
    check("  claims delta matches C++", size_of::<RunMirrorScrub>() - mirror_base, 1024);
    check("  both delta matches C++", size_of::<RunMirrorBoth>() - mirror_base, 1280);
    println!(
        "  window x511: lengths +{}, claims +{}, both +{} (C++: +130816, +523264, +654080)",
        511 * (size_of::<RunMirrorRedzone>() - mirror_base),
        511 * (size_of::<RunMirrorScrub>() - mirror_base),
        511 * (size_of::<RunMirrorBoth>() - mirror_base)
    );

    println!("\n== arena.hpp:61 hints[256], in Rust ==");
    check("element size", size_of::<RunHint>(), 16);
    check("bare array", size_of::<HintsBare>(), 4096);
    check("  alignof bare", align_of::<HintsBare>(), 8);
    check("repr(align(64)) wrapper", size_of::<HintsAligned>(), 4096);
    check("  alignof wrapper", align_of::<HintsAligned>(), 64);
    check("repr(C) bare + trailing u32", size_of::<HintsBareTail>(), 4104);
    check("aligned + trailing u32", size_of::<HintsAlignedTail>(), 4160);
    check("lone aligned element pads to 64", size_of::<OneHint>(), 64);
    println!("  alignas costs nothing when the array is the whole object (4096 either way) and 56 bytes");
    println!("  of trailing pad once a u32 follows it (4104 bare -> 4160 aligned). Elements stay packed");
    println!("  at 16, four to a cache line; only a lone element is padded out to 64.");

    let failures = unsafe { FAILURES };
    println!(
        "\n{}",
        if failures == 0 { "probe: all Rust layout expectations hold" } else { "probe: MISMATCH - update the doc" }
    );
    if failures != 0 {
        std::process::exit(1);
    }
}

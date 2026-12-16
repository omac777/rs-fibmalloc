//! Compile-time riscv64 configuration profile.
//!
//! Upstream fibmalloc selects a profile in `src/config.hpp`: an explicit `ABCMALLOC_CONFIG_HEADER`,
//! else `__ABC_AMD64`, else `__ABC_EMBED`, else `config_amd64.hpp`. The `#else` arm means
//! `config_amd64.hpp` is the *generic default*, not an x86-specific one: it is the same file arm64
//! picks up, and it contains no x86-only constants. So this module is a riscv64 profile written for
//! RV, carrying over only the tuning values that are genuinely portable.
//!
//! The one place the architecture does show up is memory ordering, and that is a correctness
//! difference rather than a tuning one. See the module comment in [`crate::topology`] and the RVWMA
//! note in `docs-sam/fibmalloc-rust-port-design-sam.md`.

/// OS page size on the Milk-V Titan (UltraRISC UR-DP1000), measured on the board.
///
/// Upstream derives this from `sysconf(_SC_PAGESIZE)` (`__system_pagesize`). Fixing it as a `const`
/// is deliberate: `__fib_units` and every array size downstream depend on it, and the whole tree
/// topology is built at compile time from it. A runtime query would push all of that to lazy init.
/// Revisit if this port ever targets a board with 16 KiB or 64 KiB pages.
pub const PAGE_SIZE: usize = 4096;

/// Fibonacci allocation unit, in bytes (`fib_tree.hpp:15`). Equal to the page size on this profile.
pub const FIB_UNIT: usize = PAGE_SIZE;

/// Log2 of the window alignment, `config_fib.hpp:11-13`: 21 for a 64-bit target, 16 for 32-bit.
pub const SHEET_ALIGN_LOG2: u32 = if cfg!(target_pointer_width = "64") { 21 } else { 16 };

/// Window size in bytes, `config_fib.hpp:17`. 2 MiB on 64-bit, 64 KiB on 32-bit.
pub const SHEET_ALIGN: usize = 1usize << SHEET_ALIGN_LOG2;

/// Guard page inserted per window, `config_fib.hpp:40`.
///
/// Upstream gates this on `FIBMALLOC_GUARD_PAGES`, which defaults to
/// `__default_insert_guard_pages` (`config_amd64.hpp:177-180`, true unless overridden). Kept on: it is
/// what turns an out-of-bounds write into a fault instead of corruption of a neighbouring window.
pub const FIB_GUARD: usize = if GUARD_PAGES { PAGE_SIZE } else { 0 };

/// Whether windows are separated by an unmapped guard page.
pub const GUARD_PAGES: bool = true;

/// Units usable per window, `fib_tree.hpp:17`.
///
/// `(SHEET_ALIGN - FIB_GUARD) / FIB_UNIT` = `(2097152 - 4096) / 4096` = **511**. The 4096 bytes
/// surrendered to the guard is what keeps this below the 512 stated at `fib_tree.hpp:19`, and that
/// 512 bound is load-bearing twice over: it keeps `count <= 1023` inside a `u16` node id, and it keeps
/// no run above 128 slots, which is what sizes the per-run `live` array.
pub const FIB_UNITS: usize = (SHEET_ALIGN - FIB_GUARD) / FIB_UNIT;

/// Node id capacity: indices `0..=1022`, where 0 is the reserved nil sentinel.
///
/// The array must stay this long even though only `2*FIB_UNITS - root_count` = 1017 ids are ever
/// assigned. `fib_tree.hpp:271` reads `state[node.sibling]`, and `sibling` can be nil, so index 0 must
/// exist and read as "empty"; and `release` indexes up to 1022. Shrinking this to the live node count
/// turns a working sentinel into an out-of-bounds access.
pub const NODE_COUNT: usize = 2 * FIB_UNITS + 1;

/// Nil/sentinel node id, `fib_tree.hpp:18`. Every real id is in `1..=count`.
pub const FIB_NIL: u16 = 0;

/// Upper bound on rank, asserted at `fib_tree.hpp:63` and reached by the default topology.
pub const MAX_RANK_LIMIT: u8 = 12;

/// Request byte sizes for the four window shapes, `fib_tree.hpp:116`.
pub const LAYOUT_REQUEST_BYTES: [usize; 4] = [65536, 262144, 1048576, SHEET_ALIGN];

/// Virtual-address reservation handed to the window directory, `__va_reservation_size`
/// (`config_fib.hpp:29` <- `MICRON_ABC_VA_RESERVE_SIZE`, `:23` for 64-bit).
///
/// 256 GiB of *reserved* address space, not committed memory: the whole point of the reservation is that it is
/// `PROT_NONE` until a window carves a piece of it. Sized so `VA_FREE_GRANULES` comes out to a round 131072
/// sheet slots (`config_fib.hpp:34`), which is the length of the direct-mapped region directory.
pub const VA_RESERVATION_SIZE: usize = 256 << 30;

/// `__sheet_align_mask` (`config_fib.hpp:18`), the rounding mask for sheet-granule arithmetic.
pub const SHEET_ALIGN_MASK: usize = SHEET_ALIGN - 1;

/// `__va_free_granules` (`config_fib.hpp:34`): one directory slot per reservable sheet.
pub const VA_FREE_GRANULES: usize = VA_RESERVATION_SIZE / SHEET_ALIGN;

/// `__va_free_cap` (`config_fib.hpp:35`): the ceiling on simultaneously tracked free runs.
///
/// Upstream clamps this to 1024 only on 32-bit, where 1024 slots of run bookkeeping is a meaningful fraction
/// of the address space a process can hold; on 64-bit the cap is simply one run per granule. Releases beyond
/// the cap are dropped, which leaks address space back to the bump pointer rather than reusing it.
pub const VA_FREE_CAP: usize =
    if size_of::<usize>() == 4 && VA_FREE_GRANULES > 1024 { 1024 } else { VA_FREE_GRANULES };

/// Largest allocation the class system recognises, `__class_huge` (`config_amd64.hpp:54`, shift `:47`).
/// Shared by all three config profiles (amd64, embed, enterprise all use shift 18).
pub const CLASS_HUGE: usize = 1 << 18;

/// Header offset ahead of the user pointer, `__hdr_offset` (`metadata.hpp:53`).
///
/// Upstream derives this as `sizeof(micron::simd::i256)`, which is a type that cannot exist on riscv64 (the
/// build dies at `simd/types.hpp:14`, "no SIMD type backend matched"). The value 32 is nevertheless settled
/// rather than guessed: the upstream `static_assert` passes for x86_64 (`__m256i`) and aarch64
/// (`int32x4x2_t`), both 32 bytes. See docs-sam/fibmalloc-micron-dependency-sam.md section 6.
pub const HDR_OFFSET: usize = 32;

/// Redzone width when redzones are enabled, `__default_redzone_size` (`config_amd64.hpp:236`).
/// Off by default, so `HEAD` collapses to `DIAGNOSTIC` in the shipped profile.
pub const REDZONE_SIZE: usize = 16;

/// `__fib_max_run` (`fib_runs.hpp:14`): the largest block a single window can serve, in bytes.
///
/// Written as a literal rather than `TOPOLOGY.sizes[TOPOLOGY.max_rank] * FIB_UNIT`, because `config` sits below
/// `topology` in the dependency order and cannot name its tables. The equality is checked in the other direction
/// instead: `sizes_is_the_shifted_fibonacci_sequence` in `topology_test` asserts
/// `FIB_MAX_RUN == sizes[max_rank] * FIB_UNIT`, so if the Fibonacci table ever stops agreeing with this literal,
/// that test fails rather than the two silently disagreeing.
pub const FIB_MAX_RUN: usize = 377 * FIB_UNIT;

/// `__fib_direct_limit` (`fib_runs.hpp:15`): allocations at or above this bypass the buddy tree and get their
/// own window. `min(FIB_MAX_RUN, CLASS_HUGE)`, which on this profile resolves to `CLASS_HUGE`: the tree could
/// in principle serve up to 1.5 MiB, but nothing that large reaches it through the class system.
pub const FIB_DIRECT_LIMIT: usize = if FIB_MAX_RUN < CLASS_HUGE { FIB_MAX_RUN } else { CLASS_HUGE };

/// `__fib_diagnostic` (`fib_runs.hpp:16`): header space reserved for the doctor. Doctor is off by default
/// (`config_fib.hpp:108-112`), so this is 0 in the shipped profile.
pub const FIB_DIAGNOSTIC: usize = if DOCTOR { HDR_OFFSET } else { 0 };

/// `__fib_rz` (`fib_runs.hpp:17`): redzone, off by default (`config_amd64.hpp:228-232`).
pub const FIB_RZ: usize = if REDZONE { REDZONE_SIZE } else { 0 };

/// `__fib_head` (`fib_runs.hpp:18`): bytes of header preceding the user pointer on every run.
pub const FIB_HEAD: usize = FIB_DIAGNOSTIC + FIB_RZ;

/// Doctor build switch, `__fib_doctor` (`config_fib.hpp:108-112`): on only with `ABCMALLOC_DOCTOR_HELP`.
pub const DOCTOR: bool = false;

/// Redzone build switch, `__default_redzone` (`config_amd64.hpp:228-232`): on only with `MICRON_ABC_REDZONE`.
pub const REDZONE: bool = false;

/// Batched run magazines, `__fib_run_batch` (`config_fib.hpp:84` from `FIBMALLOC_RUN_BATCH`, defaulting to 0 at
/// `:56-58`). Off selects `__fib_magazine<false>`, a 48-deep LIFO stack of cached slots; on selects the
/// single-word batch form. Upstream's switch is a preprocessor define, so the Rust equivalent is a cargo feature
/// rather than a runtime option, and this constant simply reads it. See `runs::Magazine`.
pub const RUN_BATCH: bool = cfg!(feature = "run-batch");

/// Thread safety, `__default_multithread_safe` (`config_amd64.hpp:83-89`). The upstream switch is false only when
/// the build is freestanding *and* `MICRON_ABC_MT` is undefined, and `config_amd64.hpp:24` defines `MICRON_ABC_MT`
/// unconditionally, so the arm cannot fire in a hosted build. `fibmalloc-core` is a `no_std` *library* but it
/// targets a hosted Linux process and links libc for mmap, so this is true. It is not a cargo feature the way
/// `RUN_BATCH` is: `RUN_BATCH` changes struct layouts, whereas this only gates whether the spin loops and fences
/// in `__fib_gate` are compiled at all, and turning it off would hand out unsynchronised arenas to a process that
/// can have several threads. A const assertion below pins the consequence that matters.
pub const MULTITHREAD_SAFE: bool = true;

/// Small/medium/large/huge class boundaries, `__class_small` .. `__class_huge` (`config_amd64.hpp:44-54`).
/// All three upstream profiles use the same shifts (9/12/15/18), so these carry over to riscv64 unchanged.
/// `__fib_tier` (`fib_runs.hpp:317`) is the only consumer that reads all four.
pub const CLASS_SMALL: usize = 1 << 9;
/// Second boundary; see [`CLASS_SMALL`].
pub const CLASS_MEDIUM: usize = 1 << 12;
/// Third boundary; see [`CLASS_SMALL`].
pub const CLASS_LARGE: usize = 1 << 15;

/// `__fib_classes` (`config_fib.hpp:86`): the number of size classes, one per 32-byte step up to a page.
pub const FIB_CLASSES: usize = 129;

/// Slot count in a run's liveness array. Upstream writes the literal `128` at four places in
/// `fib_runs.hpp` (`:77`, `:116`, `:134`, and `slots` clamping in `arena.hpp:447`) rather than naming
/// `__fib_classes`; the two agree at 128 and this port names the constant once so the coupling is visible.
pub const RUN_SLOTS: usize = 128;

/// Entries in the size-to-class table, `fib_runs.hpp:24`. The table is indexed by `(n - 1) / 32` for requests
/// below one page, so 128 buckets cover 1..=4096 bytes exactly; `FIB_CLASSES` is 129 because class 0 is the
/// unused sentinel, which is why the two numbers differ by one rather than being equal.
pub const CLASS_TABLE_ENTRIES: usize = 128;

/// Cached-slot depth for the non-batching magazine, `__fib_magazine<false>::depth` (`fib_runs.hpp:188`).
pub const MAGAZINE_DEPTH: usize = 48;

// Upstream's static_asserts on the reservation, config_fib.hpp:30-32, as compile-time checks. These are facts
// about constants, so a const block is both cheaper and stronger than a test: a profile that breaks them does
// not build.
const _: () =
    assert!(VA_RESERVATION_SIZE >= SHEET_ALIGN, "reservation must be at least one sheet granule");
const _: () = assert!(
    VA_RESERVATION_SIZE & SHEET_ALIGN_MASK == 0,
    "reservation must be a whole multiple of the granule"
);
// The head layout collapses only because both diagnostic switches are off; flipping either must change FIB_HEAD
// rather than be quietly ignored, and these asserts document which profile is actually shipped.
const _: () = assert!(!DOCTOR, "doctor is off in the shipped riscv64 profile");
const _: () = assert!(!REDZONE, "redzones are off in the shipped riscv64 profile");
// Why FIB_DIRECT_LIMIT is a min() at all: the tree's own maximum run is larger than the class cap, so the
// class system is what decides, and the limit must still leave room for a whole window above it.
const _: () =
    assert!(FIB_MAX_RUN > CLASS_HUGE, "max run exceeds the class cap, so min() picks the cap");
const _: () =
    assert!(FIB_DIRECT_LIMIT < SHEET_ALIGN, "a direct run is smaller than a whole window");

const _: () =
    assert!(FIB_UNITS <= 512, "fib_tree.hpp:19: 512 bounds node ids and per-run slot arrays");
const _: () =
    assert!(SHEET_ALIGN > FIB_GUARD, "fib_tree.hpp:19: the guard must not consume the window");
const _: () =
    assert!(PAGE_SIZE == 4096, "the topology was derived for 4 KiB pages; re-derive if not");
// `expedited` in `__fib_gate` is `__default_multithread_safe && membarrier(...) == 0`, so with threading off the
// gate degenerates to nothing and every fence in it would be dead code. Asserting the pairing keeps the gate's
// implementation honest about which arm it is writing for.
const _: () =
    assert!(MULTITHREAD_SAFE, "arena hands out per-thread state; threading cannot be off");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_count_is_511_on_this_profile() {
        // Pinned because every table size downstream is expressed in terms of FIB_UNITS. If a page
        // size or guard change moves this, the topology assertions in `topology` will not catch it
        // early enough to be diagnosable.
        assert_eq!(FIB_UNITS, 511, "measured against upstream default 64-bit profile");
        assert_eq!(NODE_COUNT, 1023);
        assert_eq!(SHEET_ALIGN, 2 * 1024 * 1024);
    }

    #[test]
    fn va_reservation_granules_are_the_directory_length() {
        // __va_free_granules is the length of the direct-mapped region directory, so it is a size that later
        // code will index arrays with. 131072 x 8 bytes = 1 MiB of directory, which is the reason the
        // reservation is 256 GiB rather than some larger round number.
        assert_eq!(VA_RESERVATION_SIZE, 256 << 30);
        assert_eq!(VA_FREE_GRANULES, 131_072);
        // config_fib.hpp:31-32 static_asserts both of these; the const forms below reproduce them.
        // The two upstream static_asserts (config_fib.hpp:30/31) are const blocks below, not runtime asserts,
        // because they are facts about constants and belong where a build cannot violate them.
        assert_eq!(
            VA_RESERVATION_SIZE & SHEET_ALIGN_MASK,
            0,
            "reservation must be a whole number of granules"
        );
        assert_eq!(VA_RESERVATION_SIZE / SHEET_ALIGN * SHEET_ALIGN, VA_RESERVATION_SIZE);
    }

    #[test]
    fn head_is_zero_in_the_shipped_profile() {
        // Doctor and redzones are both off by default, so the header offset upstream reserves ahead of the user
        // pointer collapses to nothing here. The switches are pinned rather than trusted: if either is flipped,
        // every run's user address moves and the ABI layer has to know about it.
        // DOCTOR/REDZONE are false by profile choice, asserted in const blocks below so a build that flips a
        // switch fails to compile rather than failing a test.
        assert_eq!(FIB_DIAGNOSTIC, 0);
        assert_eq!(FIB_RZ, 0);
        assert_eq!(FIB_HEAD, 0);
        // But the gated values must still be the widths upstream uses, so turning a switch on does nothing
        // except change that one constant.
        assert_eq!(HDR_OFFSET, 32);
        assert_eq!(REDZONE_SIZE, 16);
    }

    #[test]
    fn direct_limit_is_the_smaller_of_max_run_and_class_huge() {
        // __fib_direct_limit = min(__fib_max_run, __class_huge) (fib_runs.hpp:15). The class cap wins here:
        // the largest buddy block (377 pages, 1.5 MiB) is six times bigger than __class_huge, so the ceiling
        // that actually routes an allocation to a dedicated window is 256 KiB, not the tree's own maximum.
        assert_eq!(CLASS_HUGE, 262_144);
        assert_eq!(FIB_MAX_RUN, 377 * 4096, "largest buddy block, 377 pages");
        assert_eq!(FIB_DIRECT_LIMIT, 262_144, "min(377 pages, 256 KiB) picks the class cap");
        assert_eq!(FIB_DIRECT_LIMIT, FIB_MAX_RUN.min(CLASS_HUGE));
    }

    #[test]
    fn guard_page_cost_is_one_page() {
        assert_eq!(FIB_GUARD, PAGE_SIZE);
        // 511 usable, not 512: the difference is the guard, and it is the reason nil can be 0.
        assert_eq!(SHEET_ALIGN / FIB_UNIT, FIB_UNITS + 1);
    }
}

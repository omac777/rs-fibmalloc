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
//! note in `docs/fibmalloc-rust-port-design-sam.md` in the parent workspace.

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

const _: () =
    assert!(FIB_UNITS <= 512, "fib_tree.hpp:19: 512 bounds node ids and per-run slot arrays");
const _: () =
    assert!(SHEET_ALIGN > FIB_GUARD, "fib_tree.hpp:19: the guard must not consume the window");
const _: () =
    assert!(PAGE_SIZE == 4096, "the topology was derived for 4 KiB pages; re-derive if not");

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
    fn guard_page_cost_is_one_page() {
        assert_eq!(FIB_GUARD, PAGE_SIZE);
        // 511 usable, not 512: the difference is the guard, and it is the reason nil can be 0.
        assert_eq!(SHEET_ALIGN / FIB_UNIT, FIB_UNITS + 1);
    }
}

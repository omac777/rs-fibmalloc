//! The compile-time Fibonacci topology: shapes, yields, rank lookup, and window layouts.
//!
//! Port of [topology-top-1]. This module is entirely `const` and contains no `unsafe`, by design:
//! everything downstream indexes into fixed-size arrays using values derived from these tables, so the
//! tables are where the bounds facts get established once, at compile time. The C++ `static_assert`s at
//! [topology-top-2], [topology-top-2], [topology-top-2] and [topology-top-2] become the `const` blocks near the end of this file
//! so a violation is a compile error rather than a runtime check on a hot path.
//!
//! # Why the construction is iterative rather than recursive
//!
//! `build` ([topology-top-3]) is recursive in the C++. It flattens here because node ids are assigned
//! in pre-order: a parent always gets a lower id than its children ([topology-top-4]), and a rank-`r` subtree holds
//! `2*sizes[r] - 1` nodes. So a child's id is pure arithmetic from its parent's:
//!
//! - left child of `id` is `id + 1`, rank `r - 1`
//! - right child of `id` is `id + 2*sizes[r-1]`, rank `r == 1 ? 0 : r - 2`
//!
//! which is the same identity the C++ itself depends on for `__fib_right` ([topology-top-5]). Walking ids in
//! ascending order therefore visits every node after its parent, with no recursion limit. The subtree size
//! identity and the `child == id + 1` consequence are both asserted below rather than assumed, since the
//! whole flattening rests on them.
//!
//! # Why the tables are `static` and the builders take no shape argument
//!
//! A `const` item is inlined at every use site, so a `const TOPOLOGY: FibShape` would emit another
//! 10 KiB of read-only data for each reference, which is worse for a real allocator's cache footprint
//! than a single `static` copy. Only `static` is usable at use sites. But `const` evaluation cannot read a
//! `static`, so the builders and the assertions below recompute the shape through `build_shape()` rather
//! than reading [`TOPOLOGY`]. That is a compile-time cost paid once per table, and it keeps a single
//! runtime copy.

use crate::config::{
    FIB_GUARD, FIB_NIL, FIB_UNIT, FIB_UNITS, LAYOUT_REQUEST_BYTES, MAX_RANK_LIMIT, NODE_COUNT,
    PAGE_SIZE, SHEET_ALIGN,
};

/// A node of the Fibonacci forest: one pre-order id, and the span it represents.
///
/// [topology-top-6]. Field order is preserved so a future `inspect` descriptor can publish real
/// offsets from this type instead of transcribed numbers. A node has no stored self-id; its identity is its
/// index in [`FibShape::nodes`], exactly as in the C++.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FibNode {
    /// First unit of this node's span, in units of [`crate::config::FIB_UNIT`].
    pub start: u16,
    /// Enclosing node, or [`FIB_NIL`] for a forest root. `release` walks these to coalesce.
    pub parent: u16,
    /// [`FIB_NIL`] exactly for rank-0 leaves ([topology-top-7] assigns a child only when `rank != 0`).
    pub child: u16,
    /// The other child of this node's parent, mutual between siblings ([topology-top-8]). Stays [`FIB_NIL`] for
    /// forest roots ([topology-top-9]), and that nil is what stops coalescing at the top of `release`.
    pub sibling: u16,
    /// Fibonacci rank: this node spans `TOPOLOGY.sizes[rank]` units, bounded by `MAX_RANK_LIMIT`.
    pub rank: u8,
}

impl FibNode {
    /// The all-zero node. Index 0 of the node array holds this permanently and acts as the nil sentinel.
    pub const ZERO: Self =
        Self { start: 0, parent: FIB_NIL, child: FIB_NIL, sibling: FIB_NIL, rank: 0 };
}

/// How many Fibonacci sizes are tracked. The C++ uses 16 ([topology-top-10]); only 13 become reachable ranks here.
const SIZES_LEN: usize = 16;

/// `__fib_shape::sizes` ([topology-top-11]): `sizes[i]` is the unit span of a rank-`i` block.
///
/// Seeded `{1, 2}` and completed by `sizes[i] = sizes[i-1] + sizes[i-2]`, so this is the Fibonacci
/// sequence shifted by one from the usual `0, 1, 1, 2` start: `1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144,
/// 233, 377, 610, 987, 1597`. Only the first 13 are reachable as ranks on this profile.
const fn sizes() -> [u16; SIZES_LEN] {
    let mut s = [0u16; SIZES_LEN];
    s[0] = 1;
    s[1] = 2;
    let mut i = 2;
    while i < SIZES_LEN {
        s[i] = s[i - 1] + s[i - 2];
        i += 1;
    }
    s
}

/// Nodes in the subtree rooted at a rank-`r` node: `2*sizes[r] - 1`.
///
/// From the recurrence `build` encodes ([topology-sizes-1]): `N(r) = 1 + N(r-1) + N(r-2)` with `N(0) = 1`, which
/// resolves to `sizes[r+2] - 1`, and because `sizes` here is the shifted sequence that equals
/// `2*sizes[r] - 1`. Re-checked against the built table below, because the ascending-id flattening is only
/// sound if it holds.
const fn subtree_nodes(sizes: &[u16; SIZES_LEN], rank: u8) -> usize {
    2 * sizes[rank as usize] as usize - 1
}

/// The greedy Zeckendorf-style partition of a window into Fibonacci roots.
///
/// Mirrors `__fib_shape` ([topology-subtree-nodes-1]). A rank-`r` node splits into ranks `(r-1, r-2)`, not into halves
/// `sizes[r-1] + sizes[r-2] == sizes[r]` keeps the address span exact. Rank 1 is the one exception that
/// yields two equal rank-0 children, because `sizes[-1]` does not exist (`rank == 1 ? 0 : rank - 2`, [topology-subtree-nodes-2]).
#[repr(C)]
#[derive(Debug)]
pub struct FibShape {
    /// Unit span of a rank-`i` block, the shifted Fibonacci sequence.
    pub sizes: [u16; SIZES_LEN],
    /// Forest root ids, in the order the greedy partition accepted them.
    pub roots: [u16; SIZES_LEN],
    /// Indexed by node id. Index 0 is the permanent nil sentinel and the array must not be shrunk to
    /// [`FibShape::count`]: `release` reads `state[node.sibling]`, and `sibling` can be nil.
    pub nodes: [FibNode; NODE_COUNT],
    /// Last id assigned, i.e. the number of live nodes. 1017 on this profile, of a capacity of 1022.
    pub count: u16,
    /// How many forest roots the greedy partition produced. `u16`, matching [topology-subtree-nodes-3]
    /// (`u16 count{}, root_count{};`) rather than the narrower type a Rust port might pick, so this struct
    /// stays byte-identical to `__fib_shape` and the inspect phase can publish offsets from `offset_of!`.
    pub root_count: u16,
    /// Rank of the first accepted root, which the descending scan makes the largest.
    pub max_rank: u8,
}

/// Fill one subtree in place, rooted at `base` with rank `rank`, span starting at unit `start`.
///
/// The caller advances the node count by [`subtree_nodes`], which must equal the number of ids this
/// writes. Pre-order guarantees the subtree occupies `base..base + subtree_nodes(rank)` contiguously and
/// that every parent sorts before its children, so a single ascending sweep fills all fields with each
/// node's rank already known.
const fn build_subtree(
    sizes: &[u16; SIZES_LEN],
    nodes: &mut [FibNode; NODE_COUNT],
    base: u16,
    rank: u8,
    start: u16,
    parent: u16,
) {
    nodes[base as usize] = FibNode { start, parent, child: FIB_NIL, sibling: FIB_NIL, rank };
    let end = base as usize + subtree_nodes(sizes, rank);
    let mut id = base as usize;
    while id < end {
        let r = nodes[id].rank;
        if r == 0 {
            id += 1;
            continue;
        }
        // [topology-build-subtree-1] the left child inherits the parent's start; [topology-build-subtree-1] the right child begins one left-span
        // later, so the two spans sum to the parent's exactly.
        let left = id + 1;
        let right = id + 2 * sizes[(r - 1) as usize] as usize;
        let node_start = nodes[id].start;
        let left_span = sizes[(r - 1) as usize];

        nodes[left] = FibNode {
            start: node_start,
            parent: id as u16,
            child: FIB_NIL,
            sibling: FIB_NIL,
            rank: r - 1,
        };
        nodes[right] = FibNode {
            start: node_start + left_span,
            parent: id as u16,
            child: FIB_NIL,
            sibling: FIB_NIL,
            rank: if r == 1 { 0 } else { r - 2 },
        };
        // [topology-build-subtree-2] the child pointer and the mutual sibling link.
        nodes[id].child = left as u16;
        nodes[left].sibling = right as u16;
        nodes[right].sibling = left as u16;
        id += 1;
    }
}

/// `__fib_topology` ([topology-build-subtree-3]): descending first-fit over Fibonacci sizes, filling exactly 511 units.
const fn build_shape() -> FibShape {
    let sizes = sizes();
    let mut shape = FibShape {
        sizes,
        roots: [FIB_NIL; SIZES_LEN],
        nodes: [FibNode::ZERO; NODE_COUNT],
        count: 0,
        root_count: 0,
        max_rank: 0,
    };

    // `at` is the running unit cursor; the scan is descending first-fit, so the accepted sizes form a
    // Zeckendorf representation of FIB_UNITS.
    let mut at: usize = 0;
    let mut i = SIZES_LEN;
    while i > 0 {
        i -= 1;
        if sizes[i] as usize > FIB_UNITS - at {
            continue;
        }
        // [topology-build-shape-1] set only on the first accepted root. Because the scan descends, first is largest, so
        // "rank of the first root" and "maximum rank" coincide here; the assertion on MAX_RANK is what
        // actually pins that.
        if shape.root_count == 0 {
            shape.max_rank = i as u8;
        }
        let id = shape.count + 1;
        build_subtree(&sizes, &mut shape.nodes, id, i as u8, at as u16, FIB_NIL);
        shape.count += subtree_nodes(&sizes, i as u8) as u16;
        shape.roots[shape.root_count as usize] = id;
        shape.root_count += 1;
        at += sizes[i] as usize;
    }
    shape
}

/// The topology: 1,017 nodes, 5 roots, max rank 12 on the default 64-bit profile.
pub static TOPOLOGY: FibShape = build_shape();

/// The rank actually reached by the built topology: 12 on this profile.
pub const MAX_RANK: u8 = MAX_RANK_COMPUTED;

/// Computed rather than hardcoded, so a shape change moves it and the range assertions follow.
const MAX_RANK_COMPUTED: u8 = build_shape().max_rank;

/// Rank count, [topology-build-shape-2]: `max_rank + 1` = 13 reachable ranks `0..=12`.
pub const RANK_COUNT: usize = MAX_RANK as usize + 1;

/// Right-child id, `__fib_right` ([topology-build-shape-3]): `id + 2 * sizes[rank - 1]`.
///
/// Pre-order makes this pure arithmetic: the left subtree of a rank-`r` node is a rank-`r-1` subtree holding
/// `2 * sizes[r-1] - 1` nodes, so it occupies `id+1 ..= id + 2*sizes[r-1] - 1` and the right child lands on the
/// next id. Kept as arithmetic rather than a precomputed `[id][rank]` table on purpose: the table would be
/// 1023 x 13 x 2 = 26,598 bytes of read-only data to save one shift and one add, which is a bad trade against
/// the cache pressure it adds, and building it would re-run the shape constructor thousands of times in const
/// evaluation. Requires `rank >= 1`, the same precondition the C++ has, since `sizes[rank - 1]` would underflow
/// at rank 0.
#[must_use]
pub const fn fib_right(id: u16, rank: usize, sizes: &[u16; SIZES_LEN]) -> u16 {
    id + 2 * sizes[rank - 1]
}

/// `entries[r][t]`: how many rank-`t` blocks come out of one untouched rank-`r` block.
///
/// [topology-fib-right-1]. Row-major. Diagonal is 1 ([topology-fib-right-1]); the recurrence mirrors the `(r-1, r-2)` split ([topology-fib-right-1])
/// with the same `r == 1` clamp as the tree builder. Column 0 is therefore the Fibonacci sequence, which is
/// checked by test rather than trusted.
///
/// This is only a supply estimate for prefetch pacing ([topology-fib-right-2]). `take` walks the real tree
/// never consults it, so an error here costs pacing quality, not correctness.
pub static YIELDS: [[u16; 13]; 13] = build_yields();

const fn build_yields() -> [[u16; 13]; 13] {
    let mut t = [[0u16; 13]; 13];
    let mut root = 0;
    while root <= MAX_RANK as usize {
        t[root][root] = 1;
        let mut target = 0;
        while target < root {
            // At root == 1 both terms address index 0, which is what makes entries[1][0] == 2: splitting a
            // rank-1 block really does yield two rank-0 blocks.
            let lower = if root == 1 { 0 } else { root - 2 };
            t[root][target] = t[root - 1][target] + t[lower][target];
            target += 1;
        }
        root += 1;
    }
    t
}

/// `entries[n]`: smallest rank whose block covers `n` units, for `n` in `0..=511`.
///
/// [topology-build-yields-1]. Monotone non-decreasing; `entries[0]` is unused and zero.
///
/// **Intentional divergence from the C++.** The C++ advances `rank` with no bound check ([topology-build-yields-2]), so
/// entries above 377 units come out as 13, which would index one past `heads[13]`. Upstream avoids the
/// overrun purely by clamping at four separate call sites ([topology-build-yields-3], [topology-build-yields-3], [topology-build-yields-3], [topology-build-yields-3]). That is
/// caller discipline, not a property of the table, and a port that transcribes it inherits a latent
/// out-of-range index. So the clamp lives *here*, and [`rank_for_units`] reports the oversize case as `None`
/// instead of handing back an unusable rank.
pub static RANKS: [u8; FIB_UNITS + 1] = build_ranks();

const fn build_ranks() -> [u8; FIB_UNITS + 1] {
    let mut out = [0u8; FIB_UNITS + 1];
    let sizes = sizes();
    let mut rank: usize = 0;
    let mut n = 1;
    while n <= FIB_UNITS {
        // Advance past every size too small to cover n, stopping at the largest real rank so the result is
        // always a valid heads[] index even for n beyond 377.
        while rank < MAX_RANK_LIMIT as usize && (n as u16) > sizes[rank] {
            rank += 1;
        }
        out[n] = rank as u8;
        n += 1;
    }
    out
}

/// Smallest rank covering `n` units, or `None` when `n` exceeds the largest single block (377 units).
///
/// The `None` arm is the reason this wrapper exists: it converts "every caller must remember to clamp" into
/// something the compiler checks.
#[must_use]
pub fn rank_for_units(n: usize) -> Option<u8> {
    if n == 0 || n > FIB_UNITS {
        return None;
    }
    // Largest single block, not MAX_RANK_LIMIT: rank 12 covers 377 units, and 378..511 has no single rank.
    if n > TOPOLOGY.sizes[MAX_RANK as usize] as usize {
        return None;
    }
    Some(RANKS[n])
}

/// Per-shape free-list prefix: which subtree roots tile a window of a given requested size.
///
/// [topology-rank-for-units-1].
///
/// **`mask` is `u16`, keeping this byte-identical to the C++.** Upstream declares
/// `u16 roots[15]{}, mask{}, heads[16]{}, count{}, pages{}; u8 max_rank{};`. One type specifier covers
/// `mask`, so it is a `u16`, and it lands in what would otherwise be the unused tail of `roots[15]`: offset
/// 30, giving `sizeof == 70` with `alignof == 2`. That packing exists so the external inspector can walk
/// `__fib_layouts` at a fixed stride, and it is safe to keep because `mask` needs one bit per rank while
/// [topology-rank-for-units-2] bounds ranks to 12, so 13 of the 16 bits are reachable and no shift can truncate. The
/// bound is re-asserted beside `popcount()` rather than inherited from a comment.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FibLayout {
    /// Initial free-list root ids. 15 slots as upstream declares, though only `count` are filled.
    pub roots: [u16; 15],
    /// Bitset of ranks present. One bit per rank and one head per rank is what the tiling assertion checks.
    pub mask: u16,
    /// `heads[rank]`: the unique root id at that rank, or [`FIB_NIL`] when the shape has no such rank.
    pub heads: [u16; 16],
    /// Number of filled entries in [`Self::roots`].
    pub count: u16,
    /// Usable units in the window for this shape.
    pub pages: u16,
    /// Highest rank present in this shape, computed by `cover()` as roots are recorded.
    pub max_rank: u8,
}

impl FibLayout {
    const EMPTY: Self = Self {
        roots: [FIB_NIL; 15],
        mask: 0,
        heads: [FIB_NIL; 16],
        count: 0,
        pages: 0,
        max_rank: 0,
    };
}

/// How deep [`cover`] can nest. It is a DFS that pushes at most two children per pop and stops descending as
/// soon as a node is fully covered, so the frontier stays on the order of the tree depth; 256 is roomy. The
/// overflow check is a `const` assert, so if this is ever wrong it is a compile error.
const COVER_STACK: usize = 256;

/// `cover` ([topology-rank-for-units-3]): descend until a node is fully inside the prefix, record it, and skip its subtree.
///
/// Recursive in the C++; an explicit stack here. The visited set is *not* pre-order-contiguous the way
/// [`build_subtree`] is, because covering a node prunes everything below it, so ids arrive out of order and
/// the arithmetic flattening used for the tree does not apply.
///
/// Children are pushed right-then-left so the left subtree is visited first, matching [topology-rank-for-units-4]. That order
/// is load-bearing: it is what makes `roots[0..count]` come out in ascending `start` order, which the
/// gap-free tiling assertion depends on.
const fn cover(
    layout: &mut FibLayout,
    id: u16,
    nodes: &[FibNode; NODE_COUNT],
    sizes: &[u16; SIZES_LEN],
) {
    let mut stack = [0u16; COVER_STACK];
    let mut sp = 0usize;
    stack[sp] = id;
    sp += 1;
    while sp > 0 {
        sp -= 1;
        let cur = stack[sp] as usize;
        let node = nodes[cur];
        if (node.start as usize) >= layout.pages as usize {
            continue;
        }
        let span = sizes[node.rank as usize] as usize;
        if node.start as usize + span <= layout.pages as usize {
            // [topology-cover-1] fully inside: record it as an initial free-list head.
            layout.roots[layout.count as usize] = cur as u16;
            layout.count += 1;
            layout.heads[node.rank as usize] = cur as u16;
            layout.mask |= 1 << node.rank;
            if node.rank > layout.max_rank {
                layout.max_rank = node.rank;
            }
            continue;
        }
        assert!(
            node.rank != 0,
            "cover reached an uncovered rank-0 leaf, so pages is smaller than the tiling"
        );
        let child = node.child as usize;
        let sibling = nodes[child].sibling as usize;
        assert!(sp + 2 <= COVER_STACK, "cover stack too small for this topology");
        stack[sp] = sibling as u16;
        stack[sp + 1] = child as u16;
        sp += 2;
    }
}

/// `__fib_layout(bytes)` ([topology-cover-2]).
const fn build_layout(request_bytes: usize) -> FibLayout {
    let shape = build_shape();
    let mut layout = FibLayout::EMPTY;
    // [topology-build-layout-1] clamp into `[2 * page_size, SHEET_ALIGN]`. The floor guarantees at least one usable unit after
    // the guard even for a pathological tiny request.
    let floor = PAGE_SIZE * 2;
    let mut native = if request_bytes > floor { request_bytes } else { floor };
    if native > SHEET_ALIGN {
        native = SHEET_ALIGN;
    }
    // [topology-build-layout-2] guard-stripped usable units.
    layout.pages = ((native - FIB_GUARD) / FIB_UNIT) as u16;

    let mut i = 0;
    while i < shape.root_count as usize {
        cover(&mut layout, shape.roots[i], &shape.nodes, &shape.sizes);
        i += 1;
    }
    layout
}

/// The four window shapes, [topology-build-layout-3]: requests of 64 KiB, 256 KiB, 1 MiB, and the full window.
pub static LAYOUTS: [FibLayout; 4] = [
    build_layout(LAYOUT_REQUEST_BYTES[0]),
    build_layout(LAYOUT_REQUEST_BYTES[1]),
    build_layout(LAYOUT_REQUEST_BYTES[2]),
    build_layout(LAYOUT_REQUEST_BYTES[3]),
];

const fn popcount(mut v: u16) -> u16 {
    let mut n = 0;
    while v != 0 {
        n += v & 1;
        v >>= 1;
    }
    n
}

/// Why `FibLayout::mask` can stay a `u16`: one bit per rank, and [topology-popcount-1] bounds ranks to 12, so
/// bit 12 is the highest ever set and no shift can truncate. Without that bound the narrower field would be
/// a bug rather than a faithful reproduction of upstream's packing.
const _: () = assert!(MAX_RANK_LIMIT < 16, "mask is u16 and must hold one bit per reachable rank");

// ---------------------------------------------------------------------------
// The C++ static_asserts, as compile-time assertions. If one fails this file does
// not compile, which is the point. Each recomputes the shape locally because const
// evaluation cannot read the statics above.
// ---------------------------------------------------------------------------

/// [topology-popcount-2] `count == 2 * __fib_units - root_count`, plus [topology-popcount-2] `max_rank <= 12`, plus the structural
/// identities of [topology-popcount-3] verified for every node.
///
/// Those identities are what license the unchecked indexing downstream, so they are checked rather than
/// assumed. Verifying them here also validates the flattening in [`build_subtree`], the one part of this
/// port that departs structurally from the C++ algorithm.
const _: () = {
    let t = build_shape();
    let sizes = sizes();

    // A rank-`r` subtree holds 2*sizes[r] - 1 nodes, so summing over roots gives 2*sum(sizes) -
    // root_count, and the greedy partition makes sum(sizes) == FIB_UNITS exactly.
    assert!(
        t.count as usize == 2 * FIB_UNITS - t.root_count as usize,
        "node count identity ([c316])"
    );
    assert!(t.max_rank <= MAX_RANK_LIMIT, "max rank bound ([c317])");
    assert!(t.root_count as usize <= SIZES_LEN, "root array too small");
    assert!((t.count as usize) < NODE_COUNT, "node ids must fit, leaving index 0 for nil");

    let mut id = 1usize;
    while id <= t.count as usize {
        let n = t.nodes[id];
        assert!(n.rank <= MAX_RANK_LIMIT, "node rank out of range");
        assert!((n.start as usize) < FIB_UNITS, "node start beyond the window");

        if n.rank == 0 {
            assert!(n.child == FIB_NIL, "a rank-0 leaf must have no child");
        } else {
            let left = n.child;
            assert!(left == (id as u16) + 1, "pre-order identity child == id + 1 broken");
            let left_nodes = subtree_nodes(&sizes, n.rank - 1) as u16;
            // The left subtree occupies left..=left+left_nodes-1, so its last id must be within count.
            assert!(
                left + left_nodes <= t.count + 1,
                "the left subtree must fit inside the ids assigned so far"
            );

            let right = t.nodes[left as usize].sibling;
            assert!(
                right == (id as u16) + 2 * sizes[(n.rank - 1) as usize],
                "__fib_right identity broken: right child is not at id + 2*sizes[rank-1]"
            );
            let right_rank = t.nodes[right as usize].rank;
            let right_nodes = subtree_nodes(&sizes, right_rank) as u16;
            assert!(right + right_nodes <= t.count + 1, "the right subtree must fit");
            assert!(t.nodes[right as usize].sibling == left, "the sibling link must be mutual");
            assert!(t.nodes[right as usize].parent == id as u16, "right child parent link broken");
            assert!(t.nodes[left as usize].parent == id as u16, "left child parent link broken");
            assert!(
                right_rank == if n.rank == 1 { 0 } else { n.rank - 2 },
                "right child rank must be rank-2, or 0 for a rank-1 parent"
            );
            assert!(t.nodes[left as usize].rank == n.rank - 1, "left child rank must be rank-1");

            // Spans must abut and sum exactly to the parent. This is the invariant that makes a unit
            // address translatable to a node without a stored right-child field.
            let left_span = sizes[(n.rank - 1) as usize];
            assert!(
                t.nodes[left as usize].start == n.start,
                "left child must inherit the parent start"
            );
            assert!(
                t.nodes[right as usize].start == n.start + left_span,
                "right child must start after the left span"
            );
            assert!(
                sizes[n.rank as usize] as usize
                    == left_span as usize + sizes[right_rank as usize] as usize,
                "child spans must sum to the parent span"
            );
        }

        if n.parent != FIB_NIL {
            let p = t.nodes[n.parent as usize];
            assert!(
                p.child != FIB_NIL,
                "a node with a parent must be reachable through a child pointer"
            );
            // A child is always either the rank-1 sibling pair or a strictly smaller rank.
            assert!(p.rank > n.rank || n.rank == p.rank, "a child rank must not exceed its parent");
            assert!(
                n.start >= t.nodes[p.child as usize].start,
                "pre-order means the left child starts first"
            );
        }
        id += 1;
    }

    // The nil slot must stay zero, because `release` reads `state[nil]` to stop coalescing at the top.
    assert!(
        t.nodes[0].rank == 0 && t.nodes[0].start == 0 && t.nodes[0].sibling == FIB_NIL,
        "nil sentinel must stay zeroed"
    );

    // Roots have no parent and no sibling: the nil sibling is what bounds the coalescing loop.
    let mut r = 0;
    let mut root_units = 0usize;
    while r < t.root_count as usize {
        let root = t.nodes[t.roots[r] as usize];
        assert!(root.parent == FIB_NIL, "a forest root must have no parent");
        assert!(root.sibling == FIB_NIL, "a forest root's sibling must be nil");
        root_units += sizes[root.rank as usize] as usize;
        r += 1;
    }
    // The partition is exact: no unit is left over, which is what makes `pages == 511` reachable in full.
    assert!(root_units == FIB_UNITS, "roots must cover the window exactly");
};

/// [topology-popcount-4] for all four layouts: exactly one head per rank, and the recorded roots tile the prefix
/// no gap, ending exactly at `pages`.
///
/// The strongest assertion here. It is what lets `init` leave the link array zeroed, because a
/// single-element initial free list needs no links.
const _: () = {
    let t = build_shape();
    let sizes = sizes();
    let layouts = [
        build_layout(LAYOUT_REQUEST_BYTES[0]),
        build_layout(LAYOUT_REQUEST_BYTES[1]),
        build_layout(LAYOUT_REQUEST_BYTES[2]),
        build_layout(LAYOUT_REQUEST_BYTES[3]),
    ];

    let mut i = 0;
    while i < layouts.len() {
        let l = &layouts[i];
        assert!(popcount(l.mask) == l.count, "each rank must have exactly one head");
        assert!((l.count as usize) <= l.roots.len(), "layout roots array too small");
        let mut covered = 0usize;
        let mut j = 0usize;
        while j < l.count as usize {
            let node = t.nodes[l.roots[j] as usize];
            assert!(node.start as usize == covered, "layout roots must tile with no gap");
            covered += sizes[node.rank as usize] as usize;
            assert!(l.heads[node.rank as usize] == l.roots[j], "heads must agree with roots");
            assert!(
                (node.rank as usize) < MAX_RANK_LIMIT as usize + 1,
                "layout rank must be reachable"
            );
            j += 1;
        }
        assert!(covered == l.pages as usize, "the tiling must end exactly at pages");
        assert!(l.max_rank <= MAX_RANK_LIMIT, "layout rank out of range");
        assert!((l.pages as usize) <= FIB_UNITS, "a layout must not exceed the window");
        assert!(l.pages >= 1, "a layout must have at least one usable unit");
        i += 1;
    }
};

#[cfg(test)]
#[path = "topology_test.rs"]
mod tests;

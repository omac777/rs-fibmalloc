//! Tests for the compile-time topology, asserting the values recorded from upstream.
//!
//! These are runtime assertions layered on top of the `const` blocks in [`super`]. The `const` blocks check
//! structural identities; these check *specific numbers*, so that a refactor which preserves the invariants
//! but changes the shape (a different page size, a different greedy scan) fails loudly instead of silently
//! producing a valid-but-different allocator.
//!
//! Every expected value is transcribed from the probe output in
//! `docs-sam/fibmalloc-buddy-tree-and-runs-sam.md`. That document derived offsets from a System-V alignment model
//! rather than a compiled binary, because upstream cannot be built on riscv64 (`micron` has no riscv64 arch
//! branch). So these are spec-conformance tests against that derivation, not against a running fibmalloc, and
//! they inherit its uncertainty.

use super::*;
use crate::config::{FIB_UNITS, NODE_COUNT};
use core::mem::offset_of;

#[test]
fn topology_has_1017_nodes_and_5_roots() {
    // probe 1: count = 1017, root_count = 5, max_rank = 12; largest id used 1017 of capacity 1022.
    assert_eq!(TOPOLOGY.count, 1017);
    assert_eq!(TOPOLOGY.root_count, 5);
    assert_eq!(TOPOLOGY.max_rank, 12);
    assert_eq!(MAX_RANK, 12);
    assert_eq!(RANK_COUNT, 13);
    assert_eq!(NODE_COUNT, 1023);
    assert_eq!(FIB_UNITS, 511);
    // The zeroed tail that hazard 7 requires: ids 1018..=1022 exist and stay nil, so a stale or fabricated
    // id cannot read as a live node.
    for (id, node) in TOPOLOGY.nodes.iter().enumerate().skip(1018) {
        assert_eq!(*node, FibNode::ZERO, "node {id} must remain zeroed padding");
    }
}

#[test]
fn forest_roots_are_the_measured_ids_ranks_and_starts() {
    // probe 1 table: (node id, start unit, rank, units).
    const EXPECTED: [(u16, u16, u8, u16); 5] = [
        (1, 0, 12, 377),
        (754, 377, 9, 89),
        (931, 466, 7, 34),
        (998, 500, 4, 8),
        (1013, 508, 2, 3),
    ];

    let mut covered = 0u16;
    for (i, (id, start, rank, units)) in EXPECTED.iter().enumerate() {
        assert_eq!(TOPOLOGY.roots[i], *id, "root {i} id");
        let n = TOPOLOGY.nodes[*id as usize];
        assert_eq!(n.start, *start, "root {i} start");
        assert_eq!(n.rank, *rank, "root {i} rank");
        assert_eq!(TOPOLOGY.sizes[*rank as usize], *units, "rank {rank} must span {units} units");
        assert_eq!(n.start, covered, "roots must be contiguous from unit 0");
        covered += units;
    }
    // The greedy partition fills 511 units exactly, which is what makes count == 2*511 - 5.
    assert_eq!(covered, FIB_UNITS as u16, "roots must cover the whole window with no remainder");
}

#[test]
fn sizes_is_the_shifted_fibonacci_sequence() {
    // 1, 2, 3, 5, 8, ... and not the usual 0, 1, 1, 2 start. The shift is why yields[1][0] == 2.
    const EXPECTED: [u16; 16] = [1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233, 377, 610, 987, 1597];
    assert_eq!(TOPOLOGY.sizes, EXPECTED);
    // Cross-check against the one config constant that cannot name these tables, because `config` sits below
    // `topology` in the dependency order: FIB_MAX_RUN is written as the literal 377 * FIB_UNIT. Checking it
    // here closes the loop in the direction that is actually expressible, so a Fibonacci table that stops
    // agreeing with that literal fails a test instead of silently disagreeing.
    assert_eq!(
        crate::config::FIB_MAX_RUN,
        usize::from(TOPOLOGY.sizes[TOPOLOGY.max_rank as usize]) * FIB_UNIT,
        "FIB_MAX_RUN must equal sizes[max_rank] * FIB_UNIT"
    );
    // sizes[r] == sizes[r-1] + sizes[r-2] is the identity every span computation rests on. The last two
    // entries exceed FIB_UNITS and are unreachable as ranks, which is why they are only checked here.
    for r in 2..16 {
        assert_eq!(
            TOPOLOGY.sizes[r],
            TOPOLOGY.sizes[r - 1] + TOPOLOGY.sizes[r - 2],
            "fibonacci identity at {r}"
        );
    }
}

#[test]
fn subtree_node_identity_matches_the_real_id_spacing() {
    // N(r) = 2*sizes[r] - 1, checked two ways: against the recurrence, and against the ids the tree
    // actually occupies. The right-child offset is 2*sizes[r-1] ([topology_test-subtree-node-identity-ma-1]), so a rank-r subtree must
    // really be [self][left subtree][right subtree] with no gaps and no overlap.
    for rank in 0..=MAX_RANK {
        let total = subtree_nodes(&TOPOLOGY.sizes, rank);
        assert_eq!(total, 2 * TOPOLOGY.sizes[rank as usize] as usize - 1);
        if rank >= 2 {
            let left = subtree_nodes(&TOPOLOGY.sizes, rank - 1);
            let right = subtree_nodes(&TOPOLOGY.sizes, rank - 2);
            assert_eq!(total, left + right + 1, "rank {rank}: subtree must be left + right + self");
            // And the right child id, which is where the flattening gets its arithmetic.
            assert_eq!(
                total - right,
                1 + left,
                "the right subtree must start right after the left one"
            );
        }
    }
    // Rank 1 is the special case: two equal rank-0 children, the only place a node has same-rank children.
    assert_eq!(subtree_nodes(&TOPOLOGY.sizes, 1), 3);
    assert_eq!(subtree_nodes(&TOPOLOGY.sizes, 0), 1);

    // Sum over roots must equal the assigned node count exactly. If the flattening wrote one node too many
    // or too few, this is what catches it.
    let summed: usize = TOPOLOGY.roots[..TOPOLOGY.root_count as usize]
        .iter()
        .map(|id| TOPOLOGY.nodes[*id as usize].rank)
        .map(|r| subtree_nodes(&TOPOLOGY.sizes, r))
        .sum();
    assert_eq!(summed, TOPOLOGY.count as usize, "subtree sizes must sum to the node count");
}

#[test]
fn every_assigned_id_is_reachable_from_a_root() {
    // Walk down from each root through child/sibling and mark what is visited. This catches a subtree that
    // was built but detached, or a child pointer that points outside its own subtree, neither of which the
    // per-node identity checks would notice.
    let mut visited = [false; NODE_COUNT];
    let mut stack = [0u16; 512];
    for &root in &TOPOLOGY.roots[..TOPOLOGY.root_count as usize] {
        let mut sp = 0;
        stack[sp] = root;
        sp += 1;
        while sp > 0 {
            sp -= 1;
            let id = stack[sp] as usize;
            if visited[id] {
                panic!("node {id} reachable twice: the tree is not a tree");
            }
            visited[id] = true;
            let n = TOPOLOGY.nodes[id];
            if n.rank != 0 {
                let left = n.child as usize;
                stack[sp] = left as u16;
                sp += 1;
                stack[sp] = TOPOLOGY.nodes[left].sibling;
                sp += 1;
            }
        }
    }
    let reachable = visited.iter().filter(|v| **v).count();
    assert_eq!(reachable, TOPOLOGY.count as usize, "every id 1..=count must be reachable");
    assert!(!visited[0], "nil must not be reachable as a real node");
}

#[test]
fn yields_rows_match_subtree_node_counts() {
    // Every rank can be split all the way down to unit blocks, so yields[r][0] == sizes[r].
    for (r, row) in YIELDS[..RANK_COUNT].iter().enumerate() {
        assert_eq!(row[0], TOPOLOGY.sizes[r], "yields[{r}][0] must equal sizes[{r}]");
    }
    // Diagonal is 1: an untouched rank-r block trivially yields itself ([topology_test-yields-rows-match-subtre-1]).
    for (r, row) in YIELDS[..RANK_COUNT].iter().enumerate() {
        assert_eq!(row[r], 1, "yields[{r}][{r}] must be 1");
    }
    // Spot-check rows against the node counts they must produce.
    assert_eq!(&YIELDS[1][..2], &[2, 1], "a rank-1 subtree is two rank-0 leaves plus itself");
    assert_eq!(&YIELDS[4][..5], &[8, 3, 2, 1, 1], "row 4");
    assert_eq!(&YIELDS[12][..13], &[377, 144, 89, 55, 34, 21, 13, 8, 5, 3, 2, 1, 1], "row 12");

    // The real invariant: entries[r][t] is how many rank-`t` NODES live in a rank-`r` subtree, so the row
    // sums to the subtree's node count, not to its byte span. A greedy split of one block yields a
    // PARTITION of these nodes, never all of them, which is why summing yields[r][t]*sizes[t] overstates
    // the span (it double-counts every nested level).
    for (r, row) in YIELDS[..RANK_COUNT].iter().enumerate() {
        let nodes: usize = row.iter().map(|&v| v as usize).sum();
        assert_eq!(
            nodes,
            subtree_nodes(&TOPOLOGY.sizes, r as u8),
            "yields[{r}] must sum to the subtree node count"
        );
    }
}

/// The exact `__fib_ranks` recurrence ([topology_test-yields-rows-match-subtre-2]), reimplemented here on purpose.
///
/// Upstream advances `rank` with a single `if` per step rather than a `while`, which is equivalent because
/// consecutive Fibonacci sizes differ by more than one, so `n` can cross at most one boundary per
/// increment. Re-deriving it independently and comparing gives a real oracle instead of a self-consistent
/// restatement of the same code.
fn upstream_ranks() -> [u8; FIB_UNITS + 1] {
    let sizes = [1u16, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233, 377, 610, 987, 1597];
    let mut out = [0u8; FIB_UNITS + 1];
    let mut rank: usize = 0;
    let mut n = 1;
    while n <= FIB_UNITS {
        // One increment, no loop, and no clamp: this is the upstream shape verbatim.
        if n > sizes[rank] as usize {
            rank += 1;
        }
        out[n] = rank as u8;
        n += 1;
    }
    out
}

#[test]
fn rank_table_matches_a_reimplementation_of_the_upstream_recurrence() {
    let oracle = upstream_ranks();
    // Up to 377 the port and upstream must agree exactly; beyond that they deliberately diverge.
    for n in 1..=377 {
        assert_eq!(RANKS[n], oracle[n], "RANKS[{n}] must match the upstream recurrence");
    }
    // The documented boundaries, corrected to what the recurrence actually produces. Note 3 -> 2 and
    // 4 -> 3, i.e. a rank covers (sizes[r-1], sizes[r]] and NOT a doubling range: rank 3 starts at 4.
    const SPANS: &[(usize, u8)] = &[
        (1, 0),
        (2, 1),
        (3, 2),
        (4, 3),
        (5, 3),
        (8, 4),
        (13, 5),
        (21, 6),
        (34, 7),
        (55, 8),
        (89, 9),
        (144, 10),
        (233, 11),
        (377, 12),
    ];
    for &(upper, rank) in SPANS {
        assert_eq!(RANKS[upper], rank, "RANKS[{upper}]");
    }
}

#[test]
fn rank_table_is_a_true_upper_bound_and_monotone() {
    // sizes[rank-1] < n <= sizes[rank]. Covers every n rather than only the boundaries, so the test cannot
    // pass by accident on a shifted table.
    for (n, &rank) in RANKS[1..=377].iter().enumerate() {
        let n = n + 1;
        let r = rank as usize;
        assert!((TOPOLOGY.sizes[r] as usize) >= n, "rank {r} must cover {n}");
        if r == 0 {
            assert_eq!(n, 1, "rank 0 covers only one unit");
        } else {
            assert!((TOPOLOGY.sizes[r - 1] as usize) < n, "rank {} must NOT cover {n}", r - 1);
        }
    }
    // Monotone: a bigger request never needs a smaller rank.
    for pair in RANKS.windows(2) {
        assert!(pair[1] >= pair[0], "RANKS must be non-decreasing");
    }
}

#[test]
fn rank_table_clamps_where_upstream_would_index_past_the_rank_array() {
    // The divergence this port is deliberately introducing. Upstream yields 13 for n >= 378, and 13 is one
    // past the end of a 13-element heads[] (RANK_COUNT == 13); upstream only survives because four call
    // sites clamp first. The port stops at 12 so the value is always a valid index.
    let oracle = upstream_ranks();
    assert_eq!(oracle[378], 13, "upstream really does produce an out-of-range rank here");
    assert_eq!(oracle[FIB_UNITS], 13);
    assert_eq!(RANKS[378], MAX_RANK, "the port clamps to the largest reachable rank");
    assert_eq!(RANKS[FIB_UNITS], MAX_RANK);
    // And the clamped value must still be a usable index, which is the entire point of clamping.
    assert!((RANKS[FIB_UNITS] as usize) < RANK_COUNT, "a table entry must index a real head");
    for (n, &rank) in RANKS.iter().enumerate().skip(378) {
        assert_eq!(rank, 12, "RANKS[{n}] must be clamped");
    }
}

#[test]
fn rank_for_units_rejects_the_oversize_range_instead_of_indexing_past_heads() {
    // The C++ would return 13 here and relies on the caller having clamped. The port makes handling the
    // oversize case a type-level obligation, so these MUST be None rather than a silent rank.
    assert_eq!(rank_for_units(0), None, "zero units is not a request");
    assert_eq!(rank_for_units(378), None, "378 exceeds the largest single block");
    assert_eq!(rank_for_units(511), None, "the whole window has no single rank");
    assert_eq!(rank_for_units(512), None);
    assert_eq!(rank_for_units(10_000), None);
    // The boundaries just inside must still resolve, so the test cannot pass by returning None for everything.
    assert_eq!(rank_for_units(377), Some(12));
    assert_eq!(rank_for_units(376), Some(12));
    assert_eq!(rank_for_units(1), Some(0));
    assert_eq!(rank_for_units(2), Some(1));
}

#[test]
fn layouts_match_the_measured_shape_table() {
    // probe 1: shape | pages | count | popcount(mask) | max_rank | mask
    //          0     | 15    | 2     | 2              | 5        | 0x22
    //          1     | 63    | 2     | 2              | 8        | 0x110
    //          2     | 255   | 3     | 3              | 11       | 0x841
    //          3     | 511   | 5     | 5              | 12       | 0x1294
    const EXPECTED: [(u16, u16, u8, u16); 4] =
        [(15, 2, 5, 0x22), (63, 2, 8, 0x110), (255, 3, 11, 0x841), (511, 5, 12, 0x1294)];

    for (i, (pages, count, max_rank, mask)) in EXPECTED.iter().enumerate() {
        let l = &LAYOUTS[i];
        assert_eq!(l.pages, *pages, "shape {i} pages");
        assert_eq!(l.count, *count, "shape {i} count");
        assert_eq!(l.max_rank, *max_rank, "shape {i} max_rank");
        assert_eq!(l.mask, *mask, "shape {i} mask");
        // Every shape must fit in the window.
        assert!((l.pages as usize) <= FIB_UNITS, "shape {i} exceeds the window");
    }
    assert_eq!(LAYOUTS[3].pages as usize, FIB_UNITS, "the full-window shape uses all 511 units");
}

#[test]
fn layout_heads_match_the_measured_ids() {
    // heads[] per shape, exactly as init will copy them into the free-list heads.
    const SHAPE_0: &[(usize, u16)] = &[(1, 36), (5, 8)];
    const SHAPE_1: &[(usize, u16)] = &[(4, 117), (8, 5)];
    const SHAPE_2: &[(usize, u16)] = &[(0, 517), (6, 471), (11, 2)];
    const SHAPE_3: &[(usize, u16)] = &[(2, 1013), (4, 998), (7, 931), (9, 754), (12, 1)];

    let all = [SHAPE_0, SHAPE_1, SHAPE_2, SHAPE_3];
    for (i, expected) in all.into_iter().enumerate() {
        let shape = &LAYOUTS[i];
        for &(rank, id) in expected {
            assert_eq!(shape.heads[rank], id, "shape {i} head at rank {rank}");
            let n = TOPOLOGY.nodes[id as usize];
            assert_eq!(n.rank, rank as u8, "shape {i} head {id} must actually have rank {rank}");
        }
        // Ranks absent from the table must be nil and unmasked, which is what keeps init from linking a
        // phantom head into a single-element free list.
        assert_eq!(popcount(shape.mask) as usize, expected.len(), "shape {i} mask width");
        for rank in 0..16 {
            if !expected.iter().any(|&(r, _)| r == rank) {
                assert_eq!(shape.heads[rank], FIB_NIL, "shape {i} rank {rank} must have no head");
                assert_eq!(
                    (shape.mask >> rank) & 1,
                    0,
                    "shape {i} rank {rank} must not be in the mask"
                );
            }
        }
    }
}

#[test]
fn layout_roots_tile_the_window_in_ascending_order() {
    for (i, l) in LAYOUTS.iter().enumerate() {
        let mut covered = 0usize;
        for j in 0..l.count as usize {
            let id = l.roots[j];
            let n = TOPOLOGY.nodes[id as usize];
            assert_eq!(n.start as usize, covered, "shape {i} root {j} must abut the previous");
            covered += TOPOLOGY.sizes[n.rank as usize] as usize;
            // Roots are distinct ids: a duplicated head would corrupt the initial free list.
            for prior in &l.roots[..j] {
                assert_ne!(*prior, id, "shape {i} root {j} must be distinct");
            }
        }
        assert_eq!(covered, l.pages as usize, "shape {i} must end exactly at pages");
    }
}

#[test]
fn tiny_and_oversized_requests_clamp_into_the_window() {
    // [topology_test-tiny-and-oversized-reque-1] clamps up to 2*page_size and down to SHEET_ALIGN, so a 1-byte request still yields a usable
    // shape and a 1 GiB request cannot exceed the window.
    // floor is 2 pages = 8192; subtracting the 4096-byte guard leaves exactly ONE usable unit, so a
    // 1-byte request is the minimum-size shape, not the 64 KiB shape (which has 15 units).
    let small = build_layout(1);
    assert_eq!(
        small.pages, 1,
        "1 byte clamps to the 2-page floor, leaving one unit after the guard"
    );
    assert_eq!(small.count, 1, "one unit must be covered by exactly one rank-0 head");
    assert_eq!(small.max_rank, 0);
    assert_eq!(small.mask, 1, "only rank 0 present");

    let zero = build_layout(0);
    assert_eq!(zero.pages, 1, "0 bytes must clamp the same way, not produce a zero-unit window");

    // Exactly at the floor, and one byte over it, must differ: proves the clamp is a floor and not a
    // rounding artefact.
    assert_eq!(build_layout(8192).pages, 1);
    assert_eq!(build_layout(8193).pages, 1, "8193 still rounds down to one unit after the guard");
    assert_eq!(build_layout(12288).pages, 2, "three pages give two usable units");

    let huge = build_layout(1 << 30);
    assert_eq!(huge.pages, FIB_UNITS as u16, "an oversized request clamps to the full window");
    assert_eq!(huge.mask, LAYOUTS[3].mask, "and must equal the full-window shape");
}

#[test]
fn node_and_layout_sizes_are_pinned() {
    // __fib_node is 10 bytes upstream ([topology_test-node-and-layout-sizes-ar-1]): four u16 plus a u8, tail-padded to 2-byte
    // alignment. repr(C) reproduces that exactly. Pinned so a reordered or widened field is a deliberate
    // edit here rather than a silent change the inspect descriptor picks up.
    assert_eq!(size_of::<FibNode>(), 10, "u16 x4 + u8 padded to 2-byte alignment");
    assert_eq!(align_of::<FibNode>(), 2);
    assert_eq!(offset_of!(FibNode, start), 0);
    assert_eq!(offset_of!(FibNode, parent), 2);
    assert_eq!(offset_of!(FibNode, child), 4);
    assert_eq!(offset_of!(FibNode, sibling), 6);
    assert_eq!(offset_of!(FibNode, rank), 8);

    // __fib_layout IS byte-compatible here, including upstream's odd packing where `mask` shares the tail of
    // the roots declaration ([topology_test-node-and-layout-sizes-ar-2]): roots@0..29, mask@30..31, heads@32..63, count@64, pages@66
    // max_rank@68, sizeof 70, alignof 2. Keeping the u16 mask reproduces the fixed stride the inspector needs:
    // sizeof(__fib_layouts) == 4 * 70 == 280, which the `fib-topology-sam` footprint gate confirms is the
    // byte size of the single emitted LAYOUTS section. A reordered or widened field would break that stride
    // silently, so both the record size and the array size are pinned.
    assert_eq!(align_of::<FibLayout>(), 2);
    assert_eq!(offset_of!(FibLayout, roots), 0);
    assert_eq!(offset_of!(FibLayout, mask), 30, "inside upstream's unused roots[15] tail");
    assert_eq!(offset_of!(FibLayout, heads), 32);
    assert_eq!(offset_of!(FibLayout, count), 64);
    assert_eq!(offset_of!(FibLayout, pages), 66);
    assert_eq!(offset_of!(FibLayout, max_rank), 68);
    assert_eq!(size_of::<FibLayout>(), 70, "must equal sizeof(__fib_layout)");
    assert_eq!(4 * size_of::<FibLayout>(), 280, "the inspector's fixed stride for __fib_layouts");
}

#[test]
fn shape_size_is_dominated_by_the_node_table() {
    // The node table is the bulk of the read-only footprint: 1023 nodes x 10 bytes = 10,230 bytes. Pinned
    // because `TOPOLOGY` is deliberately a `static` rather than a `const`, and a `const` of this size would
    // be copied into every use site. Whether one copy or many is a linker property that a unit test cannot
    // observe, so the `fib-topology-sam` footprint gate reads the rlib section map of every codegen object
    // and asserts exactly one .rodata section per table, at these sizes.
    // __fib_shape is byte-compatible with the C++ ([topology_test-shape-size-is-dominated-1]): u16 sizes[16] @0, u16 roots[16] [topology_test-shape-size-is-dominated--1]
    // @32, __fib_node nodes[1023] @64, u16 count @10294, u16 root_count @10296, u8 max_rank @10298, total
    // 10300 with alignof 2. root_count is deliberately u16 rather than u8 to preserve this, so the inspect
    // phase can publish offsets straight from offset_of! and they match the values recorded in
    // [topology_test-shape-size-is-dominated-2]. [topology_test-shape-size-is-dominated--2]
    assert_eq!(align_of::<FibShape>(), 2);
    assert_eq!(offset_of!(FibShape, sizes), 0);
    assert_eq!(offset_of!(FibShape, roots), 32);
    assert_eq!(offset_of!(FibShape, nodes), 64);
    assert_eq!(offset_of!(FibShape, count), 10_294);
    assert_eq!(offset_of!(FibShape, root_count), 10_296);
    assert_eq!(offset_of!(FibShape, max_rank), 10_298);
    assert_eq!(size_of::<FibShape>(), 10_300, "must equal sizeof(__fib_shape)");
    assert!(size_of::<FibShape>() > 10_000, "the node table must dominate the shape size");
}

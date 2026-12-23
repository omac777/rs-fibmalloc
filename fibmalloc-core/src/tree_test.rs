//! Phase 2 tests for [`FibTree`].
//!
//! The value here is not "does the code run" but "does the transcription preserve upstream's invariants under
//! sequences that only real allocation traffic would produce". So the weight is on the conservation checks and
//! the soak, which catch an off-by-one in the intrusive list arithmetic that a happy-path test would not.
//!
//! Every expected number comes from the same probe-derived spec as `topology_test.rs`, recorded in
//! `docs-sam/fibmalloc-buddy-tree-and-runs-sam.md`. These are spec-conformance tests, not tests against a running
//! fibmalloc, since upstream cannot be built on riscv64.

use super::*;
use crate::config::{FIB_UNITS, PAGE_SIZE, SHEET_ALIGN};
use crate::topology::MAX_RANK;
use core::mem::{align_of, offset_of, size_of};

/// Collect `(id, rank)` for everything on the free lists. Legal here because the test build has std; the
/// shipped crate must not allocate, which is why [`FibTree::for_each_free`] takes a callback.
fn free_ids(tree: &FibTree) -> Vec<(u16, usize)> {
    let mut out = Vec::new();
    tree.for_each_free(|id, rank| out.push((id, rank)));
    out
}

/// The ids on list `rank`, in list order.
fn list(tree: &FibTree, rank: usize) -> Vec<u16> {
    free_ids(tree).into_iter().filter(|&(_, r)| r == rank).map(|(id, _)| id).collect()
}

/// Units held by a set of outstanding allocations, by each node's own rank.
fn held_units(ids: &[u16]) -> usize {
    ids.iter().map(|&id| TOPOLOGY.sizes[TOPOLOGY.nodes[id as usize].rank as usize] as usize).sum()
}

/// Usable units in a layout, i.e. what the tree must always account for in total.
fn layout_units(shape: usize) -> usize {
    LAYOUTS[shape].pages as usize
}

/// A tree plus a set of outstanding allocations, checked against every invariant that must hold at any moment.
///
/// Kept as one function so the soak can call it after *every* operation, which is what makes a failure name the
/// operation that broke the tree instead of just showing a bad end state.
fn check_tree(tree: &FibTree, inv: &Inventory, tracked: bool, shape: usize, live: &[u16]) {
    check_tree_with_window(tree, inv, tracked, shape, live, layout_units(shape))
}

/// `check_tree` with the window size spelled out, so a tree that was never initialised against a layout can
/// still be checked. A zeroed tree owns no units at all, so its conservation target is 0, not the page count
/// of shape `shape`.
fn check_tree_with_window(
    tree: &FibTree,
    inv: &Inventory,
    tracked: bool,
    shape: usize,
    live: &[u16],
    window_units: usize,
) {
    let ids = free_ids(tree);

    // 1. No node on two lists, or twice on one list. A count-only check cannot see this, which is the whole
    //    reason the tests walk the lists instead of trusting `free_count`.
    let mut sorted: Vec<u16> = ids.iter().map(|&(id, _)| id).collect();
    sorted.sort_unstable();
    let dupes = sorted.windows(2).filter(|w| w[0] == w[1]).count();
    assert_eq!(dupes, 0, "shape {shape}: a node id appears twice across the free lists");

    // 2. A free node's topology rank matches the list it sits on, and its state says available.
    for &(id, rank) in &ids {
        assert_eq!(
            TOPOLOGY.nodes[id as usize].rank as usize, rank,
            "free node {id} is on the wrong rank list"
        );
        assert_eq!(tree.state(id), state::AVAILABLE, "free node {id} is not marked available");
    }

    // 3. mask bit r set iff list r is non-empty, and the head is the first node of the walk.
    for rank in 0..RANK_COUNT {
        let walked = list(tree, rank);
        assert_eq!(
            tree.mask() >> rank & 1 == 1,
            !walked.is_empty(),
            "mask disagrees with list {rank}"
        );
        if let Some(&head) = walked.first() {
            assert_eq!(tree.head(rank), head, "head of list {rank} is not the first node walked");
        }
    }
    assert_eq!(
        tree.mask().count_ones() as usize,
        (0..RANK_COUNT).filter(|&r| !list(tree, r).is_empty()).count(),
        "popcount(mask) must equal the number of non-empty lists"
    );

    // 4. Links are mutual in both directions, and a tail is only a tail if the mask bit is still set.
    for rank in 0..RANK_COUNT {
        let mut id = tree.head(rank);
        while id != FIB_NIL {
            let link = tree.link(id);
            if link.next != FIB_NIL {
                assert_eq!(
                    tree.link(link.next).prev,
                    id,
                    "list {rank}: next->prev not mutual at {id}"
                );
            }
            if link.prev != FIB_NIL {
                assert_eq!(
                    tree.link(link.prev).next,
                    id,
                    "list {rank}: prev->next not mutual at {id}"
                );
            } else if id != tree.head(rank) {
                panic!("list {rank}: node {id} has no predecessor but is not the head");
            }
            id = link.next;
        }
    }

    // 5. Conservation. Free units plus outstanding units must equal the window exactly: too much means a block
    //    was duplicated, too little means one was lost. This is the check the soak leans on.
    let free = tree.free_units();
    let held = held_units(live);
    assert_eq!(
        free + held,
        window_units,
        "shape {shape}: free {free} + live {held} != {window_units} units"
    );

    // 6. Inventory agrees with the walk, rank by rank.
    if tracked {
        // enumerate rather than indexing by the loop variable (clippy::needless_range_loop); the iterator
        // already yields (rank, count) pairs in order.
        for (rank, &count) in inv.iter().enumerate() {
            assert_eq!(
                count,
                list(tree, rank).len(),
                "inventory[{rank}] desynced from the list walk"
            );
        }
    }

    // 7. The nil sentinel must never become available. release() has no bounds test; this slot is the only
    //    thing that stops coalescing at the top of the forest.
    assert_eq!(
        tree.state(FIB_NIL),
        state::INACTIVE,
        "state[0] is no longer inactive, so release could walk off the forest"
    );

    // 8. A block cannot be both outstanding and free.
    for &id in live {
        assert!(!ids.iter().any(|&(f, _)| f == id), "live allocation {id} is also on a free list");
    }
}

/// Snapshot the parts of a tree that `take` must not touch when it refuses.
fn signature(tree: &FibTree) -> (u16, [u16; 16], usize, usize) {
    (tree.mask(), *tree.heads(), tree.free_count(), tree.free_units())
}

#[test]
fn a_zeroed_tree_is_valid_and_empty() {
    // Upstream's contract is "the tree must already be zeroed" ([tree_test-a-zeroed-tree-is-valid-a-1]). Confirm the Rust equivalent is born
    // that way, so there is no initialisation step a caller can forget.
    let tree = FibTree::new();
    assert_eq!(tree.mask(), 0);
    assert_eq!(tree.free_count(), 0);
    assert_eq!(tree.free_units(), 0);
    assert!(!tree.tracked());
    assert!(tree.heads().iter().all(|&h| h == FIB_NIL));
    assert_eq!(tree.state(FIB_NIL), state::INACTIVE);
    // Window size 0, not `layout_units(3)`: this tree has never met `init`, so it owns no units yet. Passing
    // the shape's page count here would assert conservation against a window the tree was never given.
    check_tree_with_window(&tree, &new_inventory(), false, 3, &[], 0);
}

#[test]
fn init_seeds_exactly_one_block_per_rank_from_the_layout() {
    for (shape, layout) in LAYOUTS.iter().enumerate() {
        let mut tree = FibTree::new();
        let mut inv = new_inventory();
        // Upstream order matters: init runs untracked ([tree_test-init-seeds-exactly-one-b-1]), track attaches afterwards ([tree_test-init-seeds-exactly-one-b-1]).
        tree.init(None, shape);
        assert_eq!(tree.mask(), layout.mask, "shape {shape}: init must copy the layout mask");
        for (rank, &head) in layout.heads.iter().enumerate() {
            let want = if rank < RANK_COUNT { head } else { FIB_NIL };
            assert_eq!(
                tree.head(rank),
                want,
                "shape {shape}: head of rank {rank} not taken from the layout"
            );
        }
        // One node per live rank and nothing else linked, because the layout roots ARE the window partition.
        let ids = free_ids(&tree);
        assert_eq!(
            ids.len(),
            layout.mask.count_ones() as usize,
            "shape {shape}: a fresh tree holds one block per rank"
        );
        for rank in 0..RANK_COUNT {
            assert_eq!(
                list(&tree, rank).len(),
                usize::from(layout.mask >> rank & 1 == 1),
                "shape {shape}: rank {rank} list length wrong"
            );
        }
        assert_eq!(
            tree.free_units(),
            layout_units(shape),
            "shape {shape}: a fresh tree must tile the window exactly"
        );

        // Attaching must re-derive those same counts by walking, which is what track does.
        tree.track(None, Some(&mut inv));
        assert!(tree.tracked());
        check_tree(&tree, &inv, true, shape, &[]);
    }
}

#[test]
fn track_moves_counts_between_arrays_and_back() {
    let mut tree = FibTree::new();
    let mut a = new_inventory();
    let mut b = new_inventory();

    tree.init(None, 3);
    tree.track(None, Some(&mut a));
    let snapshot = a;
    assert!(a.iter().sum::<usize>() > 0, "attaching must populate the inventory");

    // Move to b: a must come back clean and b must receive exactly what a had.
    tree.track(Some(&mut a), Some(&mut b));
    assert_eq!(a, [0; RANK_COUNT], "the source array must be left clean");
    assert_eq!(b, snapshot, "the destination array must get the same per-rank counts");
    check_tree(&tree, &b, true, 3, &[]);

    // Detach, which is what [tree_test-track-moves-counts-betwe-1] does with a null pointer.
    tree.track(Some(&mut b), None);
    assert!(!tree.tracked());
    assert_eq!(b, [0; RANK_COUNT], "detaching must zero what it was accounting into");
}

#[test]
fn untracked_mode_stays_correct_but_skips_accounting() {
    // The C++ allows inventory == nullptr and the arena relies on it during window setup, so a tree must be
    // usable before it is attached.
    let mut tree = FibTree::new();
    tree.init(None, 3);
    let id = tree.take(None, 4);
    assert_ne!(id, FIB_NIL, "an untracked tree must still allocate");
    assert_eq!(tree.state(id), state::OCCUPIED);
    tree.release(None, id);
    assert_eq!(
        tree.free_units(),
        layout_units(3),
        "untracked take/release must still conserve units"
    );
    check_tree(&tree, &new_inventory(), false, 3, &[]);
}

#[test]
fn take_returns_nil_and_changes_nothing_when_it_cannot_satisfy() {
    let mut tree = FibTree::new();
    let mut inv = new_inventory();
    tree.init(None, 0);
    tree.track(None, Some(&mut inv));

    // Above the topology's max rank: refused before any list is examined.
    let before = signature(&tree);
    let inv_before = inv;
    assert_eq!(
        tree.take(Some(&mut inv), MAX_RANK + 1),
        FIB_NIL,
        "a rank above max must be refused"
    );
    assert_eq!(signature(&tree), before, "refusing must not mutate the tree");
    assert_eq!(inv, inv_before, "refusing must not mutate the counts");

    // Drain rank 3, then ask again.
    let mut live = Vec::new();
    loop {
        let id = tree.take(Some(&mut inv), 3);
        if id == FIB_NIL {
            break;
        }
        live.push(id);
        assert!(live.len() < 10_000, "take never ran out, so the drain loop is broken");
    }
    let drained = signature(&tree);
    let inv_drained = inv;
    assert_eq!(tree.take(Some(&mut inv), 3), FIB_NIL, "an exhausted rank must return nil");
    assert_eq!(signature(&tree), drained, "a refused take must not mutate the tree");
    assert_eq!(inv, inv_drained, "a refused take must not mutate the counts");
    check_tree(&tree, &inv, true, 0, &live);
}

#[test]
fn take_splits_the_smallest_adequate_block_and_keeps_the_useful_half() {
    // The behaviour that separates this from a power-of-two buddy. Splitting a rank-4 block to satisfy rank 3
    // must return the rank-2 sibling to its list, not discard the larger half. Getting `go_right` wrong still
    // allocates correctly, so conservation alone would not catch it; the rank-4 list length does.
    let mut tree = FibTree::new();
    let mut inv = new_inventory();
    tree.init(None, 3);
    tree.track(None, Some(&mut inv));

    // Shape 3's layout has ranks {12, 9, 7, 4, 2}, so rank 3 is not free: satisfying it must split rank 4.
    assert_eq!(LAYOUTS[3].mask >> 3 & 1, 0, "this test assumes rank 3 starts empty in shape 3");
    let rank4_before = inv[4];
    let rank2_before = inv[2];

    let id = tree.take(Some(&mut inv), 3);
    assert_ne!(id, FIB_NIL);
    let node = TOPOLOGY.nodes[id as usize];
    assert_eq!(node.rank, 3, "take must return a block of exactly the requested rank");
    assert_eq!(tree.state(id), state::OCCUPIED);
    assert_eq!(inv[4], rank4_before - 1, "the rank-4 block must have been consumed");
    assert_eq!(inv[2], rank2_before + 1, "the rank-2 sibling must have gone back on its list");
    assert_eq!(inv[3], 0, "the rank-3 remainder was handed out, not parked");
    // The split node is the block's *parent*, not `id + 1`: taking the left child means the returned id is
    // itself parent+1 in pre-order, so `state(id + 1)` would read the child of the returned block.
    let parent = TOPOLOGY.nodes[id as usize].parent;
    assert_eq!(
        tree.state(parent),
        state::SPLIT,
        "the rank-4 block that was split stays marked split"
    );
    assert_eq!(TOPOLOGY.nodes[parent as usize].rank, 4);
    check_tree(&tree, &inv, true, 3, &[id]);
}

#[test]
fn release_coalesces_only_when_the_buddy_is_free() {
    // A Fibonacci buddy pair is *not* two equal halves: a rank-r block is rank-(r-1) plus rank-(r-2), so the
    // two children of a rank-2 node have ranks 1 and 0. Both branches of `release` ([tree_test-release-coalesces-only-w-1]) get exercised
    // here: a blocked sibling stops the walk, a free sibling lets it merge into the parent.
    let mut tree = FibTree::new();
    let mut inv = new_inventory();
    tree.init(None, 3);
    tree.track(None, Some(&mut inv));

    // Shape 3 seeds ranks {2, 4, 7, 9, 12}. A rank-1 request must split a seeded rank-2 block, which leaves the
    // rank-0 sibling on the rank-0 list, so the next rank-0 request gets exactly that sibling.
    let a = tree.take(Some(&mut inv), 1);
    let b = tree.take(Some(&mut inv), 0);
    assert_ne!(a, FIB_NIL);
    assert_ne!(b, FIB_NIL);
    let node_a = TOPOLOGY.nodes[a as usize];
    assert_eq!(node_a.rank, 1);
    assert_eq!(
        node_a.sibling, b,
        "the rank-0 block handed out must be the rank-1 block's buddy, so the pair can merge"
    );
    assert_eq!(TOPOLOGY.nodes[b as usize].parent, node_a.parent, "buddies share a parent");
    let parent = node_a.parent;
    assert_eq!(
        TOPOLOGY.nodes[parent as usize].rank, 2,
        "a rank-1 and a rank-0 buddy make a rank-2 block"
    );

    // Releasing `a` while `b` is held must park `a` at its own rank and walk nowhere.
    let rank2_before = inv[2];
    tree.release(Some(&mut inv), a);
    assert_eq!(inv[1], 1, "a blocked release returns the block to its own list");
    assert_eq!(inv[0], 0, "the held buddy stays off the lists");
    assert_eq!(inv[2], rank2_before, "a blocked release must not touch the parent's rank");
    assert_eq!(tree.state(a), state::AVAILABLE);
    assert_eq!(tree.head(1), a, "a is the only rank-1 node free, so it is the head");
    check_tree(&tree, &inv, true, 3, &[b]);

    // Releasing `b` now finds its buddy available, erases it from the rank-1 list and merges into the parent.
    tree.release(Some(&mut inv), b);
    assert_eq!(inv[1], 0, "the merged-away buddy leaves the rank-1 list");
    assert_eq!(inv[0], 0, "the released block itself is not parked at its own rank");
    assert_eq!(inv[2], rank2_before + 1, "the pair re-forms the rank-2 block it came from");
    assert_eq!(tree.head(2), parent, "the parent is back on its list");
    assert_eq!(tree.state(a), state::INACTIVE, "a merged child is inactive, not available");
    assert_eq!(tree.state(b), state::INACTIVE);
    // Fully drained back to the layout, because shape 3's rank-2 root had no other live children.
    check_tree(&tree, &inv, true, 3, &[]);
}

#[test]
fn release_coalesces_a_sibling_pair_up_to_the_parent() {
    // The minimal real coalescing case: a rank-1 node's two children are both rank-0 (the only place a node has
    // same-rank children), so freeing both halves must put the parent back on the rank-1 list and leave rank 0
    // empty again. The blocker allocation is what makes this deterministic: without it the parent's own sibling
    // would be free and releasing the parent would coalesce straight past rank 1.
    let mut tree = FibTree::new();
    let mut inv = new_inventory();
    tree.init(None, 3);
    tree.track(None, Some(&mut inv));

    // Occupy the rank-0 node that would otherwise be the parent's coalescing partner.
    let blocker = tree.take(Some(&mut inv), 0);
    assert_ne!(blocker, FIB_NIL);
    let parent = tree.take(Some(&mut inv), 1);
    assert_ne!(parent, FIB_NIL);
    assert_eq!(TOPOLOGY.nodes[parent as usize].rank, 1);

    let left = parent + 1;
    let right = fib_right(parent, 1, &TOPOLOGY.sizes);
    assert_eq!(TOPOLOGY.nodes[left as usize].rank, 0, "a rank-1 node's left child must be rank 0");
    assert_eq!(TOPOLOGY.nodes[right as usize].rank, 0, "and so must its right child");
    assert_eq!(TOPOLOGY.nodes[left as usize].sibling, right, "the two children must be siblings");

    // Returning the parent to its list, then re-splitting it, gives us the two halves as separate allocations.
    tree.release(Some(&mut inv), parent);
    assert_eq!(
        tree.state(parent),
        state::AVAILABLE,
        "the parent must sit on the rank-1 list while its blocker is held"
    );
    let h1 = tree.take(Some(&mut inv), 0);
    let h2 = tree.take(Some(&mut inv), 0);
    assert_ne!(h1, FIB_NIL);
    assert_ne!(h2, FIB_NIL);
    assert_ne!(h1, h2, "the two halves must be distinct nodes");
    let rank1_before = inv[1];

    tree.release(Some(&mut inv), h1);
    assert_eq!(inv[1], rank1_before, "freeing one half must not coalesce while the other is held");
    check_tree(&tree, &inv, true, 3, &[h2, blocker]);

    tree.release(Some(&mut inv), h2);
    assert_eq!(inv[1], rank1_before + 1, "freeing both halves must coalesce into the parent");
    assert_eq!(tree.state(parent), state::AVAILABLE, "the coalesced parent must be on its list");
    assert_eq!(inv[0], 0, "both rank-0 halves were absorbed, so the rank-0 list is empty again");
    check_tree(&tree, &inv, true, 3, &[blocker]);

    // And the blocker still cannot coalesce with anything, so the window returns exactly.
    tree.release(Some(&mut inv), blocker);
    check_tree(&tree, &inv, true, 3, &[]);
    assert_eq!(tree.mask(), LAYOUTS[3].mask, "releasing everything must restore the layout mask");
}

#[test]
fn erase_buddy_from_the_middle_leaves_head_and_mask_alone() {
    // The mid-list branch of erase_buddy ([tree_test-erase-buddy-from-the-mid-1]) relinks neighbours and decrements the count *without*
    // touching heads or the mask. That is only sound because a list cannot become empty this way: the erased
    // node has a predecessor, so the head survives.
    //
    // Driving erase_buddy directly rather than reaching it through release. Release also walks upward, and
    // `release(rank-2) -> rank-1 -> rank-0 -> rank-1 -> rank-2 -> unseeded rank-3` means the buddy that gets
    // erased is not necessarily the one a test picked: the parent's own sibling can be free and coalesce too.
    // That extra cascade is release's contract, covered by the release test; here the question is purely how a
    // node leaves the middle of a list.
    //
    // Rank 0 is unusable for a controlled middle: shape 3 seeds rank 2, whose left child is rank 1 and whose
    // right child is rank 0, so every rank-0 pair merges upward and no stable three-entry list forms. Rank 5
    // works: its size is 13, and every block rank 5 or larger in shape 3 is a root (rank 4 is not seeded), so
    // nothing reachable from a seeded root lands on the rank-5 list and erase can never coalesce.
    let rank = 5;
    let mut tree = FibTree::new();
    let mut inv = new_inventory();
    tree.init(None, 3);
    tree.track(None, Some(&mut inv));
    assert_eq!(
        inv[rank], 0,
        "shape 3 must not seed rank {rank}, or the list below is not ours to build"
    );

    // Build a known three-entry list by inserting directly. Each insert pushes to the front, so the list order
    // is reverse insertion order.
    let ids: Vec<u16> = (1..NODE_COUNT as u16)
        .filter(|&id| TOPOLOGY.nodes[id as usize].rank == rank as u8)
        .take(3)
        .collect();
    assert_eq!(ids.len(), 3, "the topology must contain at least three rank-{rank} nodes");
    for &id in &ids {
        assert_eq!(
            tree.state(id),
            state::INACTIVE,
            "rank-{rank} node {id} should be untouched before the test"
        );
    }
    let (head, middle, tail) = (ids[2], ids[1], ids[0]);
    tree.insert(Some(&mut inv), ids[0], rank);
    tree.insert(Some(&mut inv), ids[1], rank);
    tree.insert(Some(&mut inv), ids[2], rank);
    assert_eq!(list(&tree, rank), vec![head, middle, tail], "insert order must give a known list");
    let mask_before = tree.mask();
    assert_eq!(inv[rank], 3, "the three inserts must be accounted");

    // Unlink the middle. `from` is None because this list was built without accounting; the counts must stay put.
    tree.erase_buddy(Some(&mut inv), middle);

    let after = list(&tree, rank);
    assert_eq!(
        after,
        vec![head, tail],
        "removing the middle must splice head->tail and preserve order"
    );
    assert!(!after.contains(&middle), "the erased buddy is still reachable from the head");
    assert_eq!(tree.mask(), mask_before, "erasing from the middle must not move any mask bit");
    assert_eq!(tree.head(rank), head, "erasing from the middle must not move the head");
    assert_eq!(tree.link(head).next, tail, "the neighbours must be linked to each other");
    assert_eq!(tree.link(tail).prev, head, "and the splice must be mutual");
    assert_eq!(tree.state(middle), state::INACTIVE, "an erased node is marked inactive");
    assert_eq!(inv[rank], 2, "the mid-list branch must decrement the count it removed");
}

#[test]
fn freeing_the_whole_window_restores_the_layout_exactly() {
    // release() has no bounds test and no explicit top-of-forest check; it terminates because a root's sibling
    // is FIB_NIL and state[0] is never available. Maximal coalescing must therefore land back on exactly the
    // layout partition Phase 1 verified, which is the strongest available end-state check.
    for shape in 0..4 {
        let mut tree = FibTree::new();
        let mut inv = new_inventory();
        tree.init(None, shape);
        tree.track(None, Some(&mut inv));
        let pristine_mask = tree.mask();
        let pristine_heads = *tree.heads();

        // Fragment all the way down: always satisfy from the lowest rank available.
        let mut live = Vec::new();
        loop {
            let mut took = false;
            for rank in 0..=MAX_RANK {
                let id = tree.take(Some(&mut inv), rank);
                if id != FIB_NIL {
                    live.push(id);
                    took = true;
                    break;
                }
            }
            if !took {
                break;
            }
        }
        assert_eq!(
            live.len(),
            layout_units(shape),
            "shape {shape}: fully fragmenting a window must yield one rank-0 block per unit"
        );
        check_tree(&tree, &inv, true, shape, &live);

        while let Some(id) = live.pop() {
            tree.release(Some(&mut inv), id);
        }
        assert_eq!(
            tree.mask(),
            pristine_mask,
            "shape {shape}: freeing everything must restore the mask"
        );
        assert_eq!(
            tree.heads(),
            &pristine_heads,
            "shape {shape}: freeing everything must restore every head"
        );
        assert_eq!(
            tree.free_units(),
            layout_units(shape),
            "shape {shape}: full coalescing must recover the window"
        );
        assert_eq!(
            tree.state(FIB_NIL),
            state::INACTIVE,
            "shape {shape}: the sentinel was used as a node"
        );
        check_tree(&tree, &inv, true, shape, &[]);
    }
}

#[test]
fn a_drained_window_never_overlaps_itself() {
    // Two live blocks must never cover the same unit range. This is the property that makes the allocator
    // sound, and it is independent of the list bookkeeping, so it catches a `take` that hands out a node whose
    // ancestor is also handed out.
    for shape in 0..4 {
        let mut tree = FibTree::new();
        let mut inv = new_inventory();
        tree.init(None, shape);
        tree.track(None, Some(&mut inv));

        let mut live = Vec::new();
        let mut total = 0usize;
        loop {
            let mut took = false;
            for rank in 0..=MAX_RANK {
                let id = tree.take(Some(&mut inv), rank);
                if id != FIB_NIL {
                    live.push(id);
                    total += TOPOLOGY.sizes[rank as usize] as usize;
                    took = true;
                    break;
                }
            }
            if !took {
                break;
            }
        }
        assert_eq!(
            total,
            layout_units(shape),
            "shape {shape}: a drained tree must account for every unit exactly"
        );

        let mut spans: Vec<(usize, usize)> = live
            .iter()
            .map(|&id| {
                let n = TOPOLOGY.nodes[id as usize];
                (n.start as usize, n.start as usize + TOPOLOGY.sizes[n.rank as usize] as usize)
            })
            .collect();
        spans.sort_unstable();
        for w in spans.windows(2) {
            assert!(w[0].1 <= w[1].0, "shape {shape}: blocks {:?} and {:?} overlap", w[0], w[1]);
        }
        assert_eq!(
            spans.first().map(|s| s.0),
            Some(0),
            "shape {shape}: drained blocks must start at unit 0"
        );
        assert_eq!(
            spans.last().map(|s| s.1),
            Some(layout_units(shape)),
            "shape {shape}: drained blocks must end at pages"
        );
        check_tree(&tree, &inv, true, shape, &live);
    }
}

#[test]
fn soak_random_alloc_free_never_breaks_conservation() {
    // Deterministic xorshift rather than an rng dependency, so a failure is reproducible from the printed seed
    // and the crate keeps zero dev-deps.
    // enumerate over LAYOUTS so `shape` is derived from the slice being indexed below, rather than a bare
    // counter that happens to have the same range as that slice's length.
    for (shape, layout) in LAYOUTS.iter().enumerate() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64 ^ ((shape as u64) << 32) ^ 0x9E37_79B9_7F4A_7C15;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut tree = FibTree::new();
        let mut inv = new_inventory();
        tree.init(None, shape);
        tree.track(None, Some(&mut inv));
        let mut live: Vec<u16> = Vec::new();
        let mut takes = 0usize;
        let mut releases = 0usize;

        for _ in 0..4000usize {
            let r = next();
            // Bias toward allocating so the tree gets crowded and forced into refusal paths.
            if live.is_empty() || (r >> 32) % 3 != 0 {
                let rank = ((r >> 16) % (MAX_RANK as u64 + 1)) as u8;
                let id = tree.take(Some(&mut inv), rank);
                if id != FIB_NIL {
                    live.push(id);
                    takes += 1;
                }
            } else {
                let at = ((r >> 48) as usize) % live.len();
                let id = live.swap_remove(at);
                tree.release(Some(&mut inv), id);
                releases += 1;
            }
            check_tree(&tree, &inv, true, shape, &live);
        }
        assert!(
            takes > 100 && releases > 20,
            "shape {shape}: soak did not exercise both paths, takes={takes} releases={releases}"
        );

        while let Some(id) = live.pop() {
            tree.release(Some(&mut inv), id);
        }
        assert_eq!(
            tree.free_units(),
            layout_units(shape),
            "shape {shape}: the soak leaked units (takes={takes} releases={releases}, seed state differs)"
        );
        assert_eq!(
            tree.mask(),
            layout.mask,
            "shape {shape}: mask not restored after freeing everything"
        );
        check_tree(&tree, &inv, true, shape, &[]);
    }
}

#[test]
fn tree_field_offsets_match_what_inspect_publishes() {
    // [tree_test-tree-field-offsets-match-1] publishes `__builtin_offsetof(__fib_tree, heads / mask / state)` as 4092, 4124, 4126.
    // A debugger reading a Rust-built window must find them at the same places, so these are not numbers to tidy.
    assert_eq!(size_of::<Link>(), 4);
    assert_eq!(align_of::<Link>(), 2);
    assert_eq!(offset_of!(FibTree, links), 0);
    assert_eq!(offset_of!(FibTree, heads), 4092, "NODE_COUNT * sizeof(Link) = 1023 * 4");
    assert_eq!(offset_of!(FibTree, mask), 4124);
    assert_eq!(offset_of!(FibTree, state), 4126, "deliberately unaligned, matching the C++");
    assert_eq!(NODE_COUNT * size_of::<Link>(), 4092);
    // The Rust tree drops upstream's `usize *inventory` at 5152, which is the one intentional size difference.
    assert_eq!(
        align_of::<FibTree>(),
        2,
        "no pointer field, so no 8-byte alignment like upstream's usize *"
    );
    assert_eq!(
        size_of::<FibTree>(),
        4126 + NODE_COUNT + 1,
        "links + heads + mask + state + tracked flag, no tail pad at align 2"
    );
    // Size accounting against upstream's 5160. `state` ends at 4126 + 1023 = 5149, then the C++ pads 3 bytes to
    // 8-byte-align `usize *inventory` at 5152 and adds 8, landing on 5160. Here the flag takes the first of
    // those padding bytes at 5149 and nothing follows it, so the struct ends at 5150 with no tail pad.
    assert_eq!(
        offset_of!(FibTree, tracked),
        4126 + NODE_COUNT,
        "tracked sits in the bytes upstream leaves as padding"
    );
    assert_eq!(
        align_of::<FibTree>(),
        2,
        "no pointer field, so no 8-byte alignment like upstream's usize *"
    );
    assert_eq!(
        size_of::<FibTree>(),
        5150,
        "links + heads + mask + state + tracked flag, no tail pad at align 2"
    );
    // The 10-byte gap is exactly: 3 padding bytes + 8 pointer bytes - 1 flag byte we reclaimed.
    assert_eq!(
        5160 - size_of::<FibTree>(),
        3 + 8 - 1,
        "the whole difference is the dropped inventory pointer"
    );
    assert_eq!(size_of::<*const usize>(), 8, "64-bit target");
}

#[test]
fn the_window_geometry_still_matches_the_config_profile() {
    // Guard against a phase-2 edit silently changing what a "unit" means, since every number above is in units.
    assert_eq!(FIB_UNITS, 511);
    assert_eq!(SHEET_ALIGN / PAGE_SIZE, 512, "511 usable units plus one guard page");
    assert_eq!(layout_units(3), FIB_UNITS, "the full-window shape must expose every unit");
}

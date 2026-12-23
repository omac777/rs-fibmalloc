//! The runtime Fibonacci buddy tree: `__fib_tree` from [tree-top-1].
//!
//! Phase 2 of the port. Pure data structure, no OS: no mmap, no atomics, no `unsafe`. The transcription is
//! line-for-line where possible, so the questions worth testing are (a) does the intrusive list arithmetic
//! reproduce upstream's, and (b) can a `take`/`release` sequence ever produce a tree that violates the
//! invariants Phase 1 pinned at compile time. `tree_test.rs` answers both by simulating alloc/free sequences
//! and checking conservation, rather than by trusting the transcription.
//!
//! ## What is deliberately different from the C++, and why
//!
//! `inventory` is *not* a field. Upstream stores a borrowed `usize *` ([tree-top-2]) pointing into the
//! owning arena ([tree-top-3]), and every mutation bumps it. A Rust struct cannot own that borrow: one
//! arena's inventory is shared by *all* of its windows' trees ([tree-top-4] calls `w.tree.track(inventory)`
//! once per window), so N trees each holding `&mut` to one array would violate aliasing even though the C++ is
//! fine with it under single-threaded owner access.
//!
//! So every operation takes the array as an explicit `Option<&mut Inventory>` parameter. Same arithmetic, same
//! order of updates, and the borrow checker can no longer be defeated by a stale pointer. [`FibTree::tracked`]
//! records which mode the tree is in, purely so the operations can assert the caller kept its side of the
//! bargain rather than silently dropping counts.
//!
//! This is de-unsafe item 1 from docs-sam/fibmalloc-rust-port-design-sam.md.

use crate::config::{FIB_NIL, NODE_COUNT};
use crate::topology::{LAYOUTS, RANK_COUNT, TOPOLOGY, fib_right};

/// Free-list link, `__fib_tree::link` ([tree-top-5]). `sizeof 4`, `alignof 2`.
///
/// Node id 0 is the nil sentinel and is never linked, but slot 0 exists so ids index directly.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Link {
    /// Next node in the rank's list, or [`FIB_NIL`] at the tail.
    pub next: u16,
    /// Previous node, or [`FIB_NIL`] at the head. Kept so `erase_buddy` can unlink a mid-list node without
    /// searching the list for it, which is the reason the lists are doubly linked at all.
    pub prev: u16,
}

/// Per-rank free counts, owned by the arena and borrowed by every window's tree ([tree-top-6]).
pub type Inventory = [usize; RANK_COUNT];

/// A fresh, unaccounted inventory.
#[must_use]
pub const fn new_inventory() -> Inventory {
    [0; RANK_COUNT]
}

/// The four values of `enum : u8 { inactive, available, split, occupied }` ([tree-new-inventory-1]).
///
/// `inactive` is 0 and doubles as "never in a list", which is what makes a zeroed tree valid: the C++ comment at
/// [tree-new-inventory-2] says "NOTE: the tree must already be zeroed", and the Rust type relies on the same fact, so
/// [`FibTree::new`] is a legal starting state and there is no invariant that has to be remembered.
pub mod state {
    /// Not in any list and not handed out. Also the value a zeroed tree starts with, and what node 0 holds
    /// forever, which is what makes `release`'s coalescing loop terminate at a forest root.
    pub const INACTIVE: u8 = 0;
    /// On its rank's free list, ready to be taken or to merge with a buddy.
    pub const AVAILABLE: u8 = 1;
    /// Split into children, so the block itself is not free but its two halves may be. `release` accepts this
    /// state as "held", because one child is outstanding.
    pub const SPLIT: u8 = 2;
    /// Handed out by `take` and not yet released.
    pub const OCCUPIED: u8 = 3;
}

/// `__fib_tree` ([tree-new-inventory-3]).
///
/// Field order and types reproduce the model-derived layout in
/// [tree-new-inventory-4]: `links@0` (4092 B), `heads@4092`, `mask@4124`
/// `state@4126`. Those four are what [tree-new-inventory-5] publishes offsets for, and the test pins them.
/// The total size differs from upstream's 5160 because the `usize *inventory` at offset 5152 is absent here;
/// see the module docs.
#[repr(C)]
#[derive(Clone, Debug)]
pub struct FibTree {
    /// Intrusive doubly linked list, indexed by node id.
    links: [Link; NODE_COUNT],
    /// One list head per rank; only `0..=TOPOLOGY.max_rank` is ever live.
    heads: [u16; 16],
    /// Bit `r` set iff list `r` is non-empty. `u16`, not `u32`: the declarators at [tree-new-inventory-6] share one `u16`
    /// specifier, and [tree-new-inventory-7] publishes its offset on that basis.
    mask: u16,
    /// Per-node lifecycle state. Deliberately unaligned in the C++ at offset 4126, which `repr(C)` reproduces.
    state: [u8; NODE_COUNT],
    /// Whether this tree accounts into an inventory, replacing upstream's `inventory != nullptr`.
    tracked: bool,
}

impl Default for FibTree {
    fn default() -> Self {
        Self::new()
    }
}

impl FibTree {
    /// A zeroed tree with nothing free, untracked. Upstream requires exactly this before `init` ([tree-default-1]).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            links: [const { Link { next: FIB_NIL, prev: FIB_NIL } }; NODE_COUNT],
            heads: [FIB_NIL; 16],
            mask: 0,
            state: [state::INACTIVE; NODE_COUNT],
            tracked: false,
        }
    }

    /// Bitmask of non-empty free lists ([tree-new-1]). Bit `r` is set iff list `r` has at least one node.
    #[must_use]
    pub const fn mask(&self) -> u16 {
        self.mask
    }

    /// All 16 list heads, including the slots above `max_rank` that stay nil forever.
    #[must_use]
    pub const fn heads(&self) -> &[u16; 16] {
        &self.heads
    }

    /// The head of one rank's free list, or [`FIB_NIL`] when empty.
    #[must_use]
    pub const fn head(&self, rank: usize) -> u16 {
        self.heads[rank]
    }

    /// Lifecycle state of one node, for tests and for a debugger reading a live window.
    #[must_use]
    pub const fn state(&self, id: u16) -> u8 {
        self.state[id as usize]
    }

    /// The list neighbours of one node. Indexing a nil id reads slot 0, which is the sentinel's own link.
    #[must_use]
    pub const fn link(&self, id: u16) -> Link {
        self.links[id as usize]
    }

    /// Whether this tree is currently accounting into an inventory ([tree-link-1] non-null).
    #[must_use]
    pub const fn tracked(&self) -> bool {
        self.tracked
    }

    /// Visit every node id currently on a free list, in list order, most-recently-inserted first.
    ///
    /// Takes a callback instead of returning a `Vec` because this crate must not depend on an allocator: it is
    /// writing one. Tests collect into their own vector, which is fine since the test build has std.
    ///
    /// Used to detect a node linked twice, which a count-based check cannot see: `free_count` would still agree
    /// with `inventory` while the list is corrupt.
    pub fn for_each_free(&self, mut f: impl FnMut(u16, usize)) {
        let mut bits = self.mask;
        while bits != 0 {
            let rank = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            let mut id = self.heads[rank];
            while id != FIB_NIL {
                f(id, rank);
                id = self.links[id as usize].next;
            }
        }
    }

    /// Total blocks on free lists, by walking them. Independent of `inventory` on purpose: a corrupt list and a
    /// corrupt counter must not be able to agree with each other.
    #[must_use]
    pub fn free_count(&self) -> usize {
        let mut total = 0usize;
        self.for_each_free(|_, _| total += 1);
        total
    }

    /// `track` ([tree-free-count-1]): attach to, detach from, or move between inventory arrays.
    ///
    /// Upstream walks every non-empty list *counting nodes*, so it can subtract the total from the old array and
    /// add it to the new one. It deliberately does not touch `state` or `links`: a block that was free stays
    /// free across a re-parenting, only the accounting moves. The walk is the point, not an inefficiency to
    /// optimise away, because it is the path that proves the links are intact.
    ///
    /// `from` is the array currently being accounted into, `into` the one to start accounting into. Pass
    /// `None` for `from` when untracked and for `into` when detaching ([tree-free-count-2] does exactly that).
    /// The C++ early-out `bins == inventory` ([tree-free-count-3]) needs no equivalent: aliasing the same array in two
    /// parameters is unrepresentable here, so the no-op case cannot be constructed.
    pub fn track(&mut self, mut from: Option<&mut Inventory>, mut into: Option<&mut Inventory>) {
        debug_assert_eq!(
            from.is_some(),
            self.tracked,
            "track: `from` must be the array this tree has been accounting into"
        );
        let mut bits = self.mask;
        while bits != 0 {
            let rank = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            // [tree-track-1] count by walking the list.
            let mut count = 0usize;
            let mut id = self.heads[rank];
            while id != FIB_NIL {
                count += 1;
                id = self.links[id as usize].next;
            }
            if let Some(from) = from.as_deref_mut() {
                from[rank] -= count;
            }
            if let Some(into) = into.as_deref_mut() {
                into[rank] += count;
            }
        }
        // [tree-track-2] inventory = bins.
        self.tracked = into.is_some();
    }

    /// Assert the caller is passing the array that matches this tree's mode, so a forgotten `inv` cannot
    /// silently desync counts. Upstream cannot check this: a null pointer is a legal mode, not a mismatch.
    #[inline]
    fn check_inv(&self, inv: Option<&Inventory>) {
        debug_assert_eq!(
            inv.is_some(),
            self.tracked,
            "tree is tracked={} but was handed an inventory of {:?}",
            self.tracked,
            inv.map_or("None", |_| "Some")
        );
    }

    /// `insert` ([tree-check-inv-1]): push `id` onto the front of list `rank`.
    fn insert(&mut self, inv: Option<&mut Inventory>, id: u16, rank: usize) {
        self.check_inv(inv.as_deref());
        let next = self.heads[rank];
        self.links[id as usize] = Link { next, prev: FIB_NIL };
        if next != FIB_NIL {
            self.links[next as usize].prev = id;
        }
        self.heads[rank] = id;
        self.mask |= 1u16 << rank;
        // The `tracked` test is not redundant with `Some(inv)`: `check_inv` only asserts the two agree in
        // debug builds, so a release build handed both a tracked tree and no array still must not write.
        if self.tracked
            && let Some(inv) = inv
        {
            inv[rank] += 1;
        }
        self.state[id as usize] = state::AVAILABLE;
    }

    /// `remove_head` ([tree-insert-1]): pop the head of list `rank`, given the caller already read its `next`.
    fn remove_head(&mut self, inv: Option<&mut Inventory>, rank: usize, next: u16) {
        self.check_inv(inv.as_deref());
        self.heads[rank] = next;
        if next != FIB_NIL {
            self.links[next as usize].prev = FIB_NIL;
        } else {
            self.mask &= !(1u16 << rank);
        }
        if self.tracked
            && let Some(inv) = inv
        {
            inv[rank] -= 1;
        }
    }

    /// `erase_buddy` ([tree-remove-head-1]): unlink `id` from wherever it sits in its rank's list.
    ///
    /// The mid-list case is the subtle one: a node with a predecessor is removed by relinking its neighbours and
    /// decrementing the count, *without* going through `remove_head`, so the mask is left alone. That is correct
    /// because the list cannot become empty this way (the head still has a `prev`), and `tree_test.rs` asserts
    /// the mask is unchanged across a mid-list erase.
    fn erase_buddy(&mut self, inv: Option<&mut Inventory>, id: u16) {
        self.check_inv(inv.as_deref());
        let Link { next, prev } = self.links[id as usize];
        let rank = TOPOLOGY.nodes[id as usize].rank as usize;
        if prev != FIB_NIL {
            self.links[prev as usize].next = next;
            if next != FIB_NIL {
                self.links[next as usize].prev = prev;
            }
            if self.tracked
                && let Some(inv) = inv
            {
                inv[rank] -= 1;
            }
        } else {
            self.remove_head(inv, rank, next);
        }
        self.state[id as usize] = state::INACTIVE;
    }

    /// `init` ([tree-erase-buddy-1]): populate the tree from `shape`, an index into [`LAYOUTS`].
    ///
    /// The tree must be zeroed first, exactly as the C++ comment demands. `heads` and `mask` come straight from
    /// the layout, and then only each list's head node is marked available. That asymmetry is the design: a
    /// fresh window holds one free block per rank in its layout and nothing else is linked, because the layout
    /// roots *are* the partition of the window.
    ///
    /// Upstream has two paths here, `ABC_FIB_SIMD` memcpy-ing all 16 entries versus the scalar loop copying only
    /// `RANK_COUNT`. They agree because the layout's tail entries are zero; that is asserted rather than assumed,
    /// because if it were false the SIMD build would seed heads the scalar build would not.
    pub fn init(&mut self, mut inv: Option<&mut Inventory>, shape: usize) {
        self.check_inv(inv.as_deref());
        let layout = &LAYOUTS[shape];
        debug_assert!(
            layout.heads[RANK_COUNT..].iter().all(|&h| h == FIB_NIL),
            "layout {shape} has a live head above max rank, so the SIMD and scalar paths would disagree"
        );
        for (i, head) in self.heads.iter_mut().enumerate() {
            *head = if i < RANK_COUNT { layout.heads[i] } else { FIB_NIL };
        }
        self.mask = layout.mask;
        let mut bits = self.mask;
        while bits != 0 {
            let rank = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            self.state[self.heads[rank] as usize] = state::AVAILABLE;
            if self.tracked
                && let Some(inv) = inv.as_mut()
            {
                inv[rank] += 1;
            }
        }
    }

    /// `take` ([tree-init-1]): allocate a block of exactly `rank`, splitting larger ones as needed.
    ///
    /// Returns the node id, or [`FIB_NIL`] when unsatisfiable. On [`FIB_NIL`] the tree is untouched, which the
    /// caller depends on and the test checks.
    ///
    /// The split loop is the interesting part. It draws from the *smallest adequate* list, then repeatedly
    /// splits: the block becomes `split`, one child returns to its list, and the loop descends into the other.
    /// `go_right = right_rank >= rank` is what makes the descent keep the child that can still serve the request
    /// rather than the merely larger one, so a rank-2 request against a rank-5 block does not discard the
    /// rank-4 half. Note `left = id + 1` is free from pre-order, while `right` costs the arithmetic in
    /// [`fib_right`].
    #[must_use]
    pub fn take(&mut self, mut inv: Option<&mut Inventory>, rank: u8) -> u16 {
        self.check_inv(inv.as_deref());
        // [tree-take-1] a rank above the topology's max can never be served.
        if rank > TOPOLOGY.max_rank {
            return FIB_NIL;
        }
        // [tree-take-2] lists at or above `rank`. The C++ is `mask & (~0u << rank)`: the complement is taken FIRST
        // then shifted, so the low `rank` bits are the ones dropped. Writing this as `!(0u16 << rank)` would
        // instead negate zero and yield all-ones, silently ignoring the rank floor and letting `take` satisfy a
        // request from a block that is too small. `wrapping_shl` matches the C++ shift on the promoted value.
        let eligible = self.mask & (!0u16).wrapping_shl(rank as u32);
        if eligible == 0 {
            return FIB_NIL;
        }
        let mut source = eligible.trailing_zeros() as usize;
        let mut id = self.heads[source];
        let next = self.links[id as usize].next;
        self.remove_head(inv.as_deref_mut(), source, next);

        let want = rank as usize;
        while source != want {
            self.state[id as usize] = state::SPLIT;
            let left = id + 1;
            let right = fib_right(id, source, &TOPOLOGY.sizes);
            let left_rank = source - 1;
            let right_rank = if source == 1 { 0 } else { source - 2 };
            // [tree-take-3] take the smaller child first, including the right leaf at rank one.
            let go_right = right_rank >= want;
            if go_right {
                self.insert(inv.as_deref_mut(), left, left_rank);
                id = right;
                source = right_rank;
            } else {
                self.insert(inv.as_deref_mut(), right, right_rank);
                id = left;
                source = left_rank;
            }
        }
        self.state[id as usize] = state::OCCUPIED;
        id
    }

    /// `release` ([tree-take-4]): free `id`, coalescing upward while its buddy is free.
    ///
    /// No return value and no failure path: any id the tree produced can be released. The loop is
    /// self-terminating without a bounds test, because at a forest root the sibling is [`FIB_NIL`] and
    /// `state[0]` is permanently `inactive`, never `available`. That makes the sentinel slot load-bearing: if
    /// anything ever marked node 0 available, coalescing would walk off the top of the forest. `tree_test.rs`
    /// pins it.
    ///
    /// Releasing an id that is not held is a caller bug (double free). Upstream does not check; debug builds
    /// assert, so it is caught locally instead of corrupting the list silently.
    pub fn release(&mut self, mut inv: Option<&mut Inventory>, id: u16) {
        self.check_inv(inv.as_deref());
        let mut id = id;
        loop {
            debug_assert!(
                self.state[id as usize] == state::OCCUPIED
                    || self.state[id as usize] == state::SPLIT,
                "release of a node that is not held (state {}): a double free",
                self.state[id as usize]
            );
            let node = TOPOLOGY.nodes[id as usize];
            // [tree-release-1] leave the sentinel and siblings beyond the prefix inactive.
            if self.state[node.sibling as usize] != state::AVAILABLE {
                self.insert(inv.as_deref_mut(), id, node.rank as usize);
                return;
            }
            self.erase_buddy(inv.as_deref_mut(), node.sibling);
            self.state[id as usize] = state::INACTIVE;
            id = node.parent;
        }
    }

    /// Sum of the spans of all free blocks, in units. Conservation check: this plus the units held by `split`
    /// and `occupied` nodes must always equal the window's usable units.
    #[must_use]
    pub fn free_units(&self) -> usize {
        let mut total = 0usize;
        self.for_each_free(|_, rank| total += TOPOLOGY.sizes[rank] as usize);
        total
    }
}

#[cfg(test)]
#[path = "tree_test.rs"]
mod tree_test;

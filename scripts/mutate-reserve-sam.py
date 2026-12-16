#!/usr/bin/env python3
"""Line-range-scoped mutation of arena.rs for ArenaState::reserve_run.

Same discipline as mutate-reclaim-sam.py: only matches inside [LO, HI] are considered, the changed
line is printed, and classification comes from the libtest summary line (not the presence of
"error:", which a *failing* suite also prints). Each mutant is a single plausible wrong-logic edit
to one of reserve_run's own arms or field writes; the `reserve_run_` battery is the kill signal.

reserve_run (arena.hpp:295-:339) is the grant path. Its arms and side effects, in order:
  - `possible = rank_mask & (~0 << rank)`            (the floor test)
  - parked walk: `parked_count[i] < 2` threshold, victim = the SECOND element, `parked_count -= 1`,
    exactly one release then `break`
  - reclaim: gated on HOT_ENABLED and `sizes[rank] > 8`, calls `reclaim_for(rank)`
  - `while possible == 0 { prepare_window(FIB_UNITS, rank) }` (the map loop)
  - selection: `chosen = countr_zero(possible)`, `ranks[chosen]`, `take(rank)`, `sync_ranks`
  - extent from the node, seven field writes, three counter updates, `advance_window` (provisioned)

A handful of mutants below are SEMANTICALLY EQUIVALENT on this profile (PERSISTENT_MODE=false,
HOT_ENABLED=true, and `take` always returns a node at exactly the requested rank so
`sizes[node.rank] == sizes[rank]`). Those are listed LAST under "equivalent" and are expected to
SURVIVE; they are kept so a future profile change that breaks the equivalence flips them to KILLED
and is noticed. A survivor in the non-equivalent group is a real gap in the battery.
"""
import subprocess
import sys

EXTRA = sys.argv[1:]  # e.g. --all-features, to sweep the feature-dependent shape too
PATH = "fibmalloc-core/src/arena.rs"
LO, HI = 2808, 3031  # ArenaState::reserve_run, measured (2808 fn open .. 3030 Some(...))


def mutate(old, new, occ=0):
    lines = open(PATH).read().split("\n")
    hits = [i for i in range(LO - 1, HI) if old in lines[i]]
    if len(hits) <= occ:
        return None, f"want occurrence {occ} of {old!r} in lines {LO}-{HI}, found {len(hits)}"
    idx = hits[occ]
    before = lines[idx]
    lines[idx] = lines[idx].replace(old, new, 1)
    open(PATH, "w").write("\n".join(lines))
    return idx + 1, before.strip()


MUTANTS = [
    # ---- possible floor: `~0u << rank` is what keeps a too-low advertised rank from being used
    ("possible: ignore rank floor", "let mut possible = self.rank_mask & (u32::MAX << rank);",
     "let mut possible = self.rank_mask;"),
    # ---- parked threshold: `< 2` keeps one grant cached per rank; `< 1` drains to the last one
    ("parked: threshold 2 -> 1", "                if self.parked_count[i] < 2 {",
     "                if self.parked_count[i] < 1 {"),
    # ---- victim is the SECOND parked element (`head.next`), not the head
    ("parked: victim is head not second", "                let second = unsafe { head.as_mut() }.next;",
     "                let second = self.parked[i];"),
    # ---- parked debit: exactly one, not two
    ("parked: debit 1 -> 2", "                self.parked_count[i] -= 1;",
     "                self.parked_count[i] -= 2;"),
    # ---- one release per call: the `break` is unguarded (line 2905, after the release)
    ("parked: keep releasing (drop break)", "                break;",
     "                continue;"),
    # ---- reclaim gate: sizes[rank] > 8, not >= 8 (rank 4 = sizes 8 must NOT reclaim)
    ("reclaim: > 8 becomes >= 8", "&& crate::topology::TOPOLOGY.sizes[usize::from(rank)] > 8",
     "&& crate::topology::TOPOLOGY.sizes[usize::from(rank)] >= 8"),
    # ---- reclaim: never fire (small ranks would then always map, large ranks never reclaim)
    ("reclaim: disabled", "&& self.reclaim_for(rank)", "&& false"),
    # ---- map loop: prepare_window skipped entirely would hang or mis-grant when possible==0
    ("prepare_window: never called", "if !self.prepare_window(FIB_UNITS, rank) {",
     "if !false {"),
    # ---- rank selection: lowest set bit (countr_zero), not highest, not off-by-one
    ("chosen: lowest -> highest bit", "let chosen = possible.trailing_zeros() as usize;",
     "let chosen = (31 - possible.leading_zeros()) as usize;"),
    ("chosen: off by one", "let chosen = possible.trailing_zeros() as usize;",
     "let chosen = possible.trailing_zeros() as usize + 1;"),
    # ---- take from `ranks[chosen]` (the window that actually advertises), not `ranks[rank]`
    ("ranks: chosen -> requested", "let Some(mut w_ptr) = self.ranks[chosen] else {",
     "let Some(mut w_ptr) = self.ranks[usize::from(rank)] else {"),
    # ---- tree.take requests `rank`; asking for `chosen` would over-grant a larger extent
    ("take: rank -> chosen", "let id = w.tree.take(Some(&mut self.inventory), rank);",
     "let id = w.tree.take(Some(&mut self.inventory), chosen as u8);"),
    # ---- sync_ranks(before, after) direction; swapping would move windows the wrong way
    ("sync_ranks: swapped args", "self.sync_ranks(w, u32::from(before), u32::from(after));",
     "self.sync_ranks(w, u32::from(after), u32::from(before));"),
    # ---- extent is the node's own size; a hard-coded 1 would break every multi-unit grant
    ("units: node extent -> 1", "let units = usize::from(crate::topology::TOPOLOGY.sizes[usize::from(node.rank)]);",
     "let units = 1usize;"),
    # ---- page index comes from node.start, not 0
    ("at: node.start -> 0", "let at = usize::from(node.start);", "let at = 0usize;"),
    # ---- address is base + at*FIB_UNIT; wrong stride breaks the run's address
    ("address: at*FIB_UNIT -> at", "let addr = w.region.base.wrapping_add(at * FIB_UNIT);",
     "let addr = w.region.base.wrapping_add(at);"),
    # ---- grant field writes: window, trim, node, rank
    ("grant: window not stored", "r.window = Some(w_id);", "r.window = None;"),
    ("grant: trim inverted", "r.trim = w.trim;", "r.trim = !w.trim;"),
    ("grant: node left default", "r.node = id;", "r.node = crate::config::FIB_NIL;"),
    ("grant: rank = chosen not requested", "r.rank = rank;", "r.rank = chosen as u8;"),
    # ---- window counters: runs +1, pages + units, free_pages - units
    ("runs_in_use: no increment", "w.runs_in_use = w.runs_in_use.saturating_add(1);",
     "// mutated: no increment"),
    ("pages_in_use: +1 not +units", "w.pages_in_use = w.pages_in_use.saturating_add(units as u16);",
     "w.pages_in_use = w.pages_in_use.saturating_add(1);"),
    ("free_pages: -1 not -units", "Self::account(&self.free_pages, free - units);",
     "Self::account(&self.free_pages, free - 1);"),
    ("free_pages: no debit", "Self::account(&self.free_pages, free - units);",
     "// mutated: no debit"),
    # ---- provisioned gate: dropping it makes the grant always pre-touch, not only when provisioned
    ("advance: drop provisioned gate", "if !PERSISTENT_MODE && self.provisioned {",
     "if !PERSISTENT_MODE {"),
    # ---- returned handle is the exact slot that was filled
    ("return: slot at -> slot 0", "Some(NonNull::from(&mut w.runs[at]))",
     "Some(NonNull::from(&mut w.runs[0]))"),

    # ============================ SEMANTICALLY EQUIVALENT ON THIS PROFILE ============================
    # Expected to SURVIVE; see the module docstring for why each equivalence holds here.
    # HOT_ENABLED is a `const bool` measured true, so removing the term is a no-op on this profile.
    ("[equiv] reclaim: drop HOT_ENABLED term", "&& HOT_ENABLED", "&& true"),
    # take() loops until source == want, so node.rank == rank always; sizes[node.rank] == sizes[rank].
    ("[equiv] units: node.rank -> requested rank", "let units = usize::from(crate::topology::TOPOLOGY.sizes[usize::from(node.rank)]);",
     "let units = usize::from(crate::topology::TOPOLOGY.sizes[usize::from(rank)]);"),
]


def main():
    orig = open(PATH).read()
    killed = survived = invalid = 0
    for entry in MUTANTS:
        name, old, new = entry[0], entry[1], entry[2]
        occ = entry[3] if len(entry) > 3 else 0
        line, info = mutate(old, new, occ)
        if line is None:
            print(f"INVALID  {name}: {info}")
            open(PATH, "w").write(orig)
            invalid += 1
            continue
        r = subprocess.run(
            ["cargo", "test", "-p", "fibmalloc-core", "--lib", *EXTRA, "--", "reserve_run_"],
            capture_output=True, text=True,
        )
        out = r.stdout + r.stderr
        results = [l for l in out.split("\n") if l.startswith("test result:")]
        if not results:
            err = [l for l in out.split("\n") if l.startswith("error")][:2]
            print(f"BAD-MUT  {name} (arena.rs:{line}): {err}")
            invalid += 1
        elif all("ok." in l for l in results):
            print(f"SURVIVED {name} (arena.rs:{line})")
            survived += 1
        else:
            n = out.count(" ... FAILED") + out.count("panicked")
            print(f"KILLED   {name} (arena.rs:{line}, {n} signal(s))")
            killed += 1
        open(PATH, "w").write(orig)
    same = open(PATH).read() == orig
    print(f"\nkilled={killed} survived={survived} invalid={invalid} restored={'yes' if same else 'NO'}")
    return 0 if same else 1


sys.exit(main())

#!/usr/bin/env python3
"""Line-range-scoped mutation of arena.rs for the take_parked chain (U3b close).

Same discipline as mutate-reserve-sam.py: only matches inside [LO, HI] are considered, the changed
line is printed, and classification comes from the libtest summary line (not the presence of
"error:", which a *failing* suite also prints). Each mutant is a single plausible wrong-logic edit
to one line of the four functions. The kill signal is the four battery prefixes run in one
cargo-test invocation (`-- take_parked_ store_slot_ vacate_slot_ spill_hot_`); libtest ORs the
multiple substring filters, so one pass exercises all fourteen tests in the chain's battery.

The chain, upstream coordinates and side effects:
  take_parked   :536-549  parked[rank]=r.next; --parked_count[rank]; r.next=0; r.parked=0;
                          r.set(0,true); r.used=1; if(hot.available) spill_hot();
                          hot={r.address,&r,0,false}; return {r.address,r.capacity}
  spill_hot     :462-467  item=hot; hot={}; store_slot(item.ptr,*item.run,item.slot)
  store_slot    :494-497  if(!recent[r.magazine].put(p,r,slot)) vacate_slot(r,slot)
  vacate_slot   :470-481  vacant_bits[slot/64] |= 1<<(slot%64);
                          if (!--used && !retired) { if (vacant[cls] && vacant[cls]!=&r)
                          { release_run(r); return; } vacant[cls]=&r; }
                          if (!listed) list_run(r)

Mutants marked [equiv] are semantically equivalent on *this* profile and are expected to SURVIVE;
the reason is stated inline. They are kept so a profile change that breaks the equivalence flips
them to KILLED and is noticed. A survivor in the unmarked group is a real gap in the battery.
"""
import subprocess
import sys

EXTRA = sys.argv[1:]  # e.g. --all-features, to sweep the feature-dependent magazine shape too
PATH = "fibmalloc-core/src/arena.rs"
# release_run_for (fn open, arena.rs:3061) through take_parked's closing brace (:3315).
LO, HI = 3061, 3315
FILTERS = ["take_parked_", "store_slot_", "vacate_slot_", "spill_hot_"]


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
    # ================================ take_parked ================================
    ("take: drop rank bound", "        if rank >= RANK_COUNT {", "        if false {"),
    # :538 single-element list has r.next None, so "keep head" vs "head->None" differ only on the
    # two-run chain test; both are listed because each kills a different one of the two cases.
    ("take: keep the old head", "        self.parked[rank] = r.next;", "        // mutated: head untouched"),
    ("take: head -> None not r.next", "        self.parked[rank] = r.next;", "        self.parked[rank] = None;"),
    ("take: debit 1 -> 2", "self.parked_count[rank].saturating_sub(1)", "self.parked_count[rank].saturating_sub(2)"),
    ("take: no count debit", "        self.parked_count[rank] = self.parked_count[rank].saturating_sub(1);",
     "        // mutated: no debit"),
    ("take: keep r.next", "        r.next = None;", "        // mutated: link kept"),
    ("take: keep parked flag", "        r.parked = false;", "        // mutated: stays parked"),
    ("take: set(0, false)", "            let _ = r.set(0, true, w);", "            let _ = r.set(0, false, w);"),
    ("take: skip the set", "            let _ = r.set(0, true, w);", "            // mutated: no set"),
    ("take: used 1 -> 0", "        r.used = 1;", "        r.used = 0;"),
    ("take: drop the spill", "                self.spill_hot();", "                // mutated: no spill"),
    ("take: spill when not available", "            if self.hot.available {", "            if !self.hot.available {"),
    ("take: hot.ptr null", "                ptr: r.address,", "                ptr: core::ptr::null_mut(),"),
    ("take: hot.run None", "                run: Some(NonNull::from(&mut *r)),", "                run: None,"),
    ("take: hot.slot 0 -> 1", "                slot: 0,", "                slot: 1,"),
    ("take: arm the hot slot", "                available: false,", "                available: true,"),
    ("take: chunk.ptr null", "        Chunk { ptr: r.address, len: usize::try_from(r.capacity).unwrap_or(usize::MAX) }",
     "        Chunk { ptr: core::ptr::null_mut(), len: usize::try_from(r.capacity).unwrap_or(usize::MAX) }"),
    ("take: chunk.len 0", "        Chunk { ptr: r.address, len: usize::try_from(r.capacity).unwrap_or(usize::MAX) }",
     "        Chunk { ptr: r.address, len: 0 }"),

    # ================================ store_slot ================================
    ("store: pretend the put worked", "            if self.recent[mag].put(p, &*r, slot) {", "            if true {"),
    ("store: never cache", "            if self.recent[mag].put(p, &*r, slot) {", "            if false {"),
    ("store: drop the vacate fallback", "        self.vacate_slot(r, slot);", "        // mutated: slot dropped"),
    ("store: drop magazine bound", "        if mag < self.recent.len() {", "        if true {"),

    # ================================ vacate_slot ================================
    ("vacate: no bit set", "            r.vacant_bits[slot / 64] |= 1u64 << (slot % 64);", "            // mutated: no bit"),
    ("vacate: no used debit", "        r.used = r.used.wrapping_sub(1);", "        // mutated: no debit"),
    ("vacate: ignore retired", "        if r.used == 0 && r.retired == 0 {", "        if r.used == 0 {"),
    ("vacate: inverted retired test", "        if r.used == 0 && r.retired == 0 {", "        if r.used == 0 && r.retired != 0 {"),
    ("vacate: identity test inverted", "                    && v != r_id", "                    && v == r_id"),
    ("vacate: never release the redundant run", "                    self.release_run_for(r, true);", "                    // mutated: kept"),
    ("vacate: do not file the representative", "                self.vacant[cls] = Some(r_id);", "                // mutated: not filed"),
    ("vacate: always re-list", "        if !r.listed {", "        if true {"),
    ("vacate: never re-list", "        if !r.listed {", "        if false {"),
    ("vacate: drop class bound", "            if cls < FIB_CLASSES {", "            if true {"),

    # :472 word selection needs a slot >= 64 to distinguish; `vacate_slot_sets_a_bit_in_the_second_word`
    # supplies one, so this is now a real gap rather than an equivalence.
    ("vacate: word index hardcoded 0", "            r.vacant_bits[slot / 64] |= 1u64 << (slot % 64);",
     "            r.vacant_bits[0] |= 1u64 << (slot % 64);"),
    # :472 shift amount needs a slot in word 1 to distinguish slot%64 from slot.
    ("vacate: shift by slot not slot%64", "1u64 << (slot % 64);", "1u64 << slot;"),
    # :471 the two-word bound. Debug asserts, so the release half of the double-profile test is
    # what shows the guard keeps `vacant_bits` untouched for a slot that cannot exist.
    ("vacate: drop the two-word bound", "        if slot < 128 {", "        if true {"),

    # ---- release_run_for resolves the page from the tree, not a constant. `vacate_slot_releases_a_run_
    # that_is_not_on_page_zero` grants a second run (measured at page 55) precisely so a hard-coded 0
    # names the wrong run and this is a real gap, not an equivalence.
    ("rr_for: page 0 not node.start", "        let page = usize::from(nodes[node_id].start);", "        let page = 0;"),

    # ================================ spill_hot ================================
    ("spill: leave hot set", "        self.hot = HotSlot::default();", "        // mutated: hot kept"),
    ("spill: drop the slot", "        self.store_slot(item.ptr, r, item.slot as usize);", "        // mutated: dropped"),
    ("spill: store slot 0 not item.slot", "        self.store_slot(item.ptr, r, item.slot as usize);",
     "        self.store_slot(item.ptr, r, 0);"),

    # ============================ SEMANTICALLY EQUIVALENT ON THIS PROFILE ============================
    # The bound test panics first under debug, so the refusal's exact Chunk value is never observed.
    ("[equiv] take: EMPTY -> null ptr/len 7", "            return Chunk::EMPTY;",
     "            return Chunk { ptr: core::ptr::null_mut(), len: 7 };"),
]


def run(_name, _line):
    """One cargo-test pass; libtest ORs the four battery prefixes into a single run."""
    r = subprocess.run(
        ["cargo", "test", "-p", "fibmalloc-core", "--lib", *EXTRA, "--", *FILTERS],
        capture_output=True, text=True,
    )
    out = r.stdout + r.stderr
    results = [l for l in out.split("\n") if l.startswith("test result:")]
    if not results:
        return "BAD-MUT", [l for l in out.split("\n") if l.startswith("error")][:2]
    if all("ok." in l for l in results):
        return "SURVIVED", 0
    return "KILLED", out.count(" ... FAILED") + out.count("panicked")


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
        status, detail = run(name, line)
        if status == "BAD-MUT":
            print(f"BAD-MUT  {name} (arena.rs:{line}): {detail}")
            invalid += 1
        elif status == "SURVIVED":
            print(f"SURVIVED {name} (arena.rs:{line})")
            survived += 1
        else:
            print(f"KILLED   {name} (arena.rs:{line}, {detail} signal(s))")
            killed += 1
        open(PATH, "w").write(orig)
    same = open(PATH).read() == orig
    print(f"\nkilled={killed} survived={survived} invalid={invalid} restored={'yes' if same else 'NO'}")
    return 0 if same else 1


sys.exit(main())

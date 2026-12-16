#!/usr/bin/env python3
"""Line-range-scoped mutation of arena.rs for U5 `whole`.

Same discipline as mutate-new-small-sam.py / mutate-take-parked-sam.py: only matches inside [LO, HI]
are considered, the changed line is printed, and classification comes from the libtest summary line
(not the presence of "error:", which a *failing* suite also prints). Each mutant is one plausible
wrong-logic edit to a single line of `whole`. The kill signal is the filter `whole_`, which matches the
fourteen-test battery plus fourteen unrelated tests whose names merely contain the word (the
`evict_whole_*` group and friends - libtest filters on substring, not prefix). A kill can therefore come
from outside the battery; for mutation purposes any kill is a kill, but a survivor means the *battery*
plus everything else that touches a whole grant all failed to notice, which is the stronger statement.

Upstream coordinates (`whole`, arena.hpp:576-:595):

  :578  if (auto *r = parked[rank]) return take_parked(*r, rank);
  :580  auto *r = reserve_run(rank); if (!r) return {};
  :581  size_t bytes = __fib_size<unit>::sizes[rank] * unit;   // requested rank, not node's
  :582  r->capacity = bytes - FIB_DIAGNOSTIC;
  :583  r->slots = 1;
  :584  r->tier = __fib_tier(size);                            // caller's size, not the extent
  :585  account(tier_bytes[r->tier], bytes);
  :586  if (r->window) r->set(0, true, *r->window);
  :587  r->used = 1;
  :588  publish_run(r);
  :589-:593  if constexpr (hot_enabled) { if (hot.available) spill_hot();
               hot = {r->address, &r, 0, false}; remember_hint(r->address, r); }
  :594  return {r->address, r->capacity};

Two things this harness deliberately does not pretend to cover:

- The parked arm delegates to `take_parked`, which has its own harness (mutate-take-parked-sam.py).
  Only the *choice* to delegate and the index passed to it are `whole`'s here.
- Statement *reordering* is not reachable by a one-line edit. The two orderings that matter - account
  before set, publish after the geometry writes - are pinned by doc comment and by the
  publish/mark tests observing the post-call state, exactly as in the U4 pair. Recorded, not faked.

First pass: `killed=36 survived=8 invalid=0 restored=yes`. Two survivors were real gaps and are now
killed by tests added for them:

- `wh: hint off by a page` - the density test counts table slots that *name the run*, which is blind to
  position: a hint one page off still names the run. Closed by `whole_hints_the_base_page_of_the_grant`,
  which reads the hint's `tag` (remember_hint stores `page + 1`, arena.rs:360).
- `wh: flush always` - the existing flush test arms hot with `available: true`, so it cannot distinguish
  "flush when available" from "flush unconditionally". Closed by
  `whole_flushes_only_an_available_hot_owner`, which sets `available: false` and requires the magazine to
  stay empty and the old owner's `used` untouched.

Of the first pass's eight survivors, four were already [equiv]-labelled, two were real gaps, and two
were unlabelled equivalences (`publish twice`, because publish_run is an idempotent marker write; and
`len not capacity`, because capacity was assigned from bytes and FIB_DIAGNOSTIC measures 0). Two of the
labelled ones were also mislabelled in opposite directions: `capacity saturates to max` in fact killed,
and `take_parked gets rank+1` was not a mutation at all - `ri.min(RANK_COUNT - 1)` is `ri` for every rank
the guard admits, so that "mutant" compiled to the original expression. It was replaced by
`take_parked gets rank 0`, which is a real edit and kills.

Final pass: `killed=39 survived=5 invalid=0 restored=yes`. All five survivors are [equiv]-labelled. No
unlabelled survivor remains, so every one-line wrong-logic edit this harness can pose to `whole` is
caught by the battery.
"""
import subprocess
import sys

EXTRA = sys.argv[1:]  # e.g. --all-features, to sweep the diagnostic/hot shape too
PATH = "fibmalloc-core/src/arena.rs"
# whole's doc-comment opener (arena.rs:3561) through its closing brace (:3704).
LO, HI = 3561, 3704
FILTERS = ["whole_"]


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
    # ============================== rank guard (deviation 1) ==============================
    # :578 indexes `parked`, `parked_count`, and `sizes` off the requested rank. Removed, an out-of-range
    # rank reads past `parked` (13 entries) rather than refusing.
    ("wh: drop rank guard", "        if ri >= RANK_COUNT {", "        if false {"),
    # Off-by-one. `sizes` is 16 wide but `parked` is only RANK_COUNT wide, so a widened guard reaches
    # parked[13] for rank 13. This is the mutant the boundary argument in
    # whole_refuses_a_rank_past_the_tables exists to catch.
    ("wh: rank guard off by one", "        if ri >= RANK_COUNT {", "        if ri > RANK_COUNT {"),
    # Guard inverted: refuses every legal rank and accepts only out-of-range ones.
    ("wh: rank guard inverted", "        if ri >= RANK_COUNT {", "        if ri < RANK_COUNT && false {"),

    # ================================= parked short-circuit ==============================
    # :578 removed: a parked run is abandoned and a fresh run is mapped instead, which changes the
    # returned capacity (the parked run carries the caller's original capacity, not sizes[rank]*unit).
    ("wh: drop the parked arm", "        if let Some(mut pp) = self.parked[ri] {",
     "        if let Some(mut pp) = self.parked[ri].filter(|_| false) {"),
    # Wrong bucket: pops a neighbour's list, so the requested rank's parked run leaks and the returned
    # chunk is somebody else's run.
    ("wh: parked index off by one", "        if let Some(mut pp) = self.parked[ri] {",
     "        if let Some(mut pp) = self.parked[ri.min(RANK_COUNT - 2) + 1] {"),
    # :578 hands take_parked the *bucket index* it read. The index and the rank are the same value here, so
    # a clamped rewrite of `ri` is a tautology, not a mutation - measured, `ri.min(RANK_COUNT - 1)` == `ri`
    # for every rank the guard lets through. The real failure mode is passing a *different* rank, which
    # makes take_parked pop and debit the wrong bucket: the requested rank's parked run leaks and the
    # returned chunk is another rank's run.
    ("wh: take_parked gets rank 0", "            return self.take_parked(unsafe { pp.as_mut() }, ri);",
     "            return self.take_parked(unsafe { pp.as_mut() }, 0);"),

    # ================================ extent and capacity (deviation 3) ==================
    # :581 one unit short of the Fibonacci extent.
    ("wh: units minus one", "        let units = usize::from(crate::topology::TOPOLOGY.sizes[ri]);",
     "        let units = usize::from(crate::topology::TOPOLOGY.sizes[ri]) - 1;"),
    # :581 reads the *neighbour* rank, so every grant is the wrong size.
    ("wh: sizes from next rank", "        let units = usize::from(crate::topology::TOPOLOGY.sizes[ri]);",
     "        let units = usize::from(crate::topology::TOPOLOGY.sizes[ri.min(RANK_COUNT - 2) + 1]);"),
    # :581 extent from the caller's size instead of the table, collapsing whole into "reserve enough
    # for the request".
    ("wh: bytes from size", "        let bytes = units * FIB_UNIT;", "        let bytes = size;"),
    # Measured equivalence: FIB_DIAGNOSTIC is 0 on this profile (config.rs:120), so
    # `bytes.saturating_sub(FIB_DIAGNOSTIC)` is exactly `bytes` and the two spellings compile to the same
    # value for every rank. Flips to KILLED on a profile that sets a nonzero diagnostic reserve, which is
    # the config drift the label exists to notice.
    ("[equiv] wh: capacity ignores diagnostic", "        let capacity = match u32::try_from(bytes.saturating_sub(crate::config::FIB_DIAGNOSTIC)) {",
     "        let capacity = match u32::try_from(bytes) {"),
    # Deviation 3's `Ok(c) => c` arm replaced by the maximum. This is NOT an equivalence: the stored
    # capacity stops matching the extent, so the whole battery fails. Kept in the live group because it
    # is the mutant that proves `capacity` is actually read downstream.
    ("wh: capacity saturates to max", "            Ok(c) => c,", "            Ok(_) => u32::MAX,"),

    # ================================== the grant (deviation 2) ==========================
    # :580 the reserve is what bounds the arena. Returning empty unconditionally turns whole into a
    # no-op; the battery catches it on the first rank.
    ("wh: refuse the grant", "        let mut rp = match self.reserve_run(rank) {",
     "        let mut rp = match self.reserve_run(rank).filter(|_| false) {"),
    # Deviation 2 pre-computes `capacity` so the grant cannot fail on it. Granting one rank wider breaks
    # the identity between the requested rank and the extent that sizes[rank] promises.
    ("wh: reserve rank plus one", "        let mut rp = match self.reserve_run(rank) {",
     "        let mut rp = match self.reserve_run(rank + 1) {"),

    # ============================ run fields after the grant (:582-:584) ================
    # :582 a constant capacity: the returned chunk lies and publish_run disagrees with the run.
    ("wh: capacity constant", "        r.capacity = capacity;", "        r.capacity = 1;"),
    # :582 capacity written from the size argument instead of the extent.
    ("wh: capacity from size", "        r.capacity = capacity;", "        r.capacity = size as u32;"),
    # :583 a whole grant is exactly one slot. Leaving the grant-time slot count means the run looks
    # batch-shaped.
    ("wh: drop the slots write", "        r.slots = 1;", "        // mutated: slots left at the grant-time value"),
    # :583 slot count widened.
    ("wh: slots not one", "        r.slots = 1;", "        r.slots = 2;"),
    # :584 tier from the extent instead of the caller's size, the confusion deviation is designed around.
    ("wh: tier from capacity", "        r.tier = crate::runs::tier(size);", "        r.tier = crate::runs::tier(size.max(bytes));"),
    # :584 a constant tier collapses every grant into one accounting bucket.
    ("wh: tier constant 2", "        r.tier = crate::runs::tier(size);", "        r.tier = 2;"),

    # ================================== accounting (:585) ===============================
    # The clamp is a measured no-op: tier() returns 0..=4 and tier_bytes is [AtomicUsize; 5], so the min
    # can never bind for any u8 tier. [equiv] by measurement; kept so a tier-table change re-arms it.
    ("[equiv] wh: tier index clamp dropped", "        let tier = usize::from(r.tier).min(self.tier_bytes.len() - 1);",
     "        let tier = usize::from(r.tier).min(usize::MAX);"),
    # Wrong bucket: charge tier 0 whatever the run says.
    ("wh: account to tier 0", "        let tier = usize::from(r.tier).min(self.tier_bytes.len() - 1);",
     "        let tier = 0usize;"),
    # :585 upstream credits the *extent*, not the request. Charging the request is the plausible misread.
    ("wh: charge size not extent", "        Self::account(&self.tier_bytes[tier], charged.saturating_add(bytes));",
     "        Self::account(&self.tier_bytes[tier], charged.saturating_add(size));"),
    # Overwrite rather than accumulate, so the second grant of a tier erases the first.
    ("wh: account overwrites", "        Self::account(&self.tier_bytes[tier], charged.saturating_add(bytes));",
     "        Self::account(&self.tier_bytes[tier], bytes);"),
    # Accounting dropped entirely.
    ("wh: drop the accounting", "        Self::account(&self.tier_bytes[tier], charged.saturating_add(bytes));",
     "        // mutated: tier_bytes not charged"),

    # =========================== liveness and counters (:586-:587) ======================
    # :586 the window arm made always-empty: a real grant has a window, so dropping `set(0, true)` loses
    # the liveness byte and the live-object bump.
    ("wh: drop the set call", "            let _ = r.set(0, true, w);", "            // mutated: slot 0 never marked live"),
    # :586 wrong slot: marks a page past the extent of a rank-0 grant.
    ("wh: set slot one", "            let _ = r.set(0, true, w);", "            let _ = r.set(1, true, w);"),
    # :586 marks it free instead of live.
    ("wh: set false", "            let _ = r.set(0, true, w);", "            let _ = r.set(0, false, w);"),
    # :587 the live-unit count.
    ("wh: used not one", "        unsafe { rp.as_mut() }.used = 1;", "        unsafe { rp.as_mut() }.used = 0;"),
    ("wh: used from slots", "        unsafe { rp.as_mut() }.used = 1;", "        unsafe { rp.as_mut() }.used = 2;"),

    # =================================== publish (:588) =================================
    # :588 dropped: the run exists but no finder can reach it through start[].
    ("wh: drop the publish", "        Self::publish_run(unsafe { rp.as_mut() });", "        // mutated: never published"),
    # Measured equivalence: publish_run is an idempotent marker write (`start[at..at+units] = at + 1`),
    # so a second call writes the same values into the same slots and nothing downstream counts calls.
    # Kept so that a future publish_run that accumulates (a counter, a heap push) flips this to KILLED.
    ("[equiv] wh: publish twice", "        Self::publish_run(unsafe { rp.as_mut() });",
     "        Self::publish_run(unsafe { rp.as_mut() }); Self::publish_run(unsafe { rp.as_mut() });"),

    # ============================ hot and hint (:589-:593) ==============================
    # The whole hot block dropped: `whole` is the only consumer of these four lines for a fresh grant.
    ("wh: drop the hot block", "        if HOT_ENABLED {", "        if false && HOT_ENABLED {"),
    # :590 the flush. Removed, the prior owner's cached slot is silently dropped instead of spilled.
    ("wh: drop the flush", "            if self.hot.available {", "            if false && self.hot.available {"),
    # :591 flush unconditionally, which reaches a hot slot with no run.
    ("wh: flush always", "            if self.hot.available {", "            if true || self.hot.available {"),
    # :591 the address the hot slot advertises.
    ("wh: hot ptr stale", "                ptr: r.address,", "                ptr: core::ptr::null_mut(),"),
    # :592 hot names the wrong run.
    ("wh: hot run dropped", "                run: Some(NonNull::from(&mut *r)),", "                run: None,"),
    # :593 the slot index.
    ("wh: hot slot not zero", "                slot: 0,", "                slot: 1,"),
    # :593 the available flag. Upstream sets it false; true would let a finder consume a slot whose
    # magazine state was never written.
    ("wh: hot available true", "                available: false,", "                available: true,"),
    # :594 the hint. `whole` writes exactly one, at the base address; new_small writes one per page.
    ("wh: drop the hint", "            unsafe { remember_hint(&mut self.hints, r.address, rp) };",
     "            // mutated: no hint written"),
    # Hint written one page past the run, so a finder of page 0 misses it.
    ("wh: hint off by a page", "            unsafe { remember_hint(&mut self.hints, r.address, rp) };",
     "            unsafe { remember_hint(&mut self.hints, r.address.wrapping_add(FIB_UNIT), rp) };"),
    # Hint density confused with new_small's: one per page of the extent.
    ("wh: hint every page", "            unsafe { remember_hint(&mut self.hints, r.address, rp) };",
     "            { let mut o = 0usize; while o < bytes { unsafe { remember_hint(&mut self.hints, r.address.wrapping_add(o), rp) }; o += FIB_UNIT; } }"),

    # ==================================== return (:594) =================================
    # Measured equivalence on this profile: `r.capacity` was just assigned `bytes` minus
    # FIB_DIAGNOSTIC, and FIB_DIAGNOSTIC measures 0 (config.rs:120), so `bytes` and the stored capacity
    # are the same value at this point. Flips to KILLED on any profile that enables the diagnostic
    # reserve, which is exactly the config drift the battery wants noticed.
    ("[equiv] wh: len not capacity", "        Chunk { ptr: r.address, len: usize::try_from(r.capacity).unwrap_or(usize::MAX) }",
     "        Chunk { ptr: r.address, len: bytes }"),
    # The address handed back is stale/zero.
    ("wh: return null address", "        Chunk { ptr: r.address, len: usize::try_from(r.capacity).unwrap_or(usize::MAX) }",
     "        Chunk { ptr: core::ptr::null_mut(), len: usize::try_from(r.capacity).unwrap_or(usize::MAX) }"),
    # The u32::MAX fallback of deviation 5's try_from. Unreachable while every accepted rank's extent
    # fits u32 (max 377 * 4096), so [equiv]; it re-arms if the rank ceiling rises past 2^32 bytes.
    ("[equiv] wh: len fallback value", "        Chunk { ptr: r.address, len: usize::try_from(r.capacity).unwrap_or(usize::MAX) }",
     "        Chunk { ptr: r.address, len: usize::try_from(r.capacity).unwrap_or(0) }"),
]


def run(_name, _line):
    """One cargo-test pass over the whole battery."""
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

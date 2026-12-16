#!/usr/bin/env python3
"""Line-range-scoped mutation of arena.rs for the U4 publish/new_small pair.

Same discipline as mutate-take-parked-sam.py and mutate-reserve-sam.py: only matches inside [LO, HI]
are considered, the changed line is printed, and classification comes from the libtest summary line
(not the presence of "error:", which a *failing* suite also prints). Each mutant is a single plausible
wrong-logic edit to one line of the two functions. The kill signal is both battery prefixes in one
cargo-test invocation (`-- publish_run_ new_small_`); libtest ORs the filters, so one pass exercises
all twenty-seven tests of the pair.

Upstream coordinates and side effects:

  publish_run  :342-:348  at = nodes[r.node].start; end = at + sizes[r.rank];
                          for (i = at; i < end; ++i) store(&window->start[i], u16(at+1), release)
  new_small    :434-:457  stride = round32(cls*32 + head + rz); goal = cls > 16 ? 16 : 8;
                          pages = ceil(stride*goal / unit).min(sizes[max_rank]);
                          r = reserve_run(ranks[pages]); if (!r) return nullptr;
                          bytes = sizes[nodes[r->node].rank] * unit;
                          cls, magazine = classes_by_size[cls-1].magazine, stride,
                          reciprocal = ceil65536(stride/32), slots = min(128, bytes/stride),
                          vacant_bits[0..1] = allowed(0..1), capacity = cls*32,
                          address += head, tier = tier(capacity-1);
                          publish_run; account(tier_bytes[tier], +bytes); list_run;
                          if constexpr(hot_enabled) for (off = 0; off < bytes; off += unit)
                            remember_hint(address + off, r)

Two ordering properties cannot be reached by a one-line mutant, and are recorded rather than faked:

- publish before list: swapping the two statements is a two-line move, and both effects are visible
  after the call either way, so no single-line edit distinguishes them. `new_small_publishes_before_
  it_lists` pins both halves and the *dropped* forms ("drop the publish", "drop the list") do kill.
- release ordering: a single-threaded test cannot observe it, so the ordering argument lives in the
  doc comment and the `Ordering::Release` mutant below is classified [equiv] on purpose, to flip to
  KILLED if a concurrent test is ever added.

First pass: `killed=36 survived=9 invalid=1`. Three survivors were real gaps and are closed by tests
(`publish_run_refuses_the_nil_node_zero`, the two `..._exactly_at_the_..._length` bound tests, and
`new_small_tier_bytes_accumulate_across_grants`); two were measured equivalences moved to the block
below; one was a mutant that did not compile. Final pass: `killed=41 survived=5 invalid=0 restored=yes`,
five survivors all `[equiv]`, listed below with the measurement that makes each one so.

Mutants marked [equiv] are semantically equivalent on *this* profile and are expected to SURVIVE; the
reason is stated inline. They are kept so a profile change that breaks the equivalence flips them to
KILLED and is noticed. A survivor in the unmarked group is a real gap in the battery.
"""
import subprocess
import sys

EXTRA = sys.argv[1:]  # e.g. --all-features, to sweep the feature-dependent magazine shape too
PATH = "fibmalloc-core/src/arena.rs"
# publish_run's doc comment (arena.rs:3317) through new_small's closing brace (:3567).
LO, HI = 3317, 3567
FILTERS = ["publish_run_", "new_small_"]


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
    # ================================ publish_run ================================
    # :345 the extent comes from the *node*, so a constant `at` publishes the wrong pages.
    ("pub: at from node 0", "        let at = usize::from(nodes[node_id].start);", "        let at = 0usize;"),
    # :345 same line, wrong node: reads the neighbour instead of the named node.
    ("pub: at from node_id+1", "        let at = usize::from(nodes[node_id].start);",
     "        let at = usize::from(nodes[node_id].start) + 1;"),
    # :346 span length. `at + 1` models "publish only the head page", which is the plausible
    # misunderstanding of what a finder needs.
    ("pub: end = at + 1", "        let end = at + usize::from(sizes[rank]);", "        let end = at + 1;"),
    # :346 dropping `at` makes the span absolute instead of relative to the grant.
    ("pub: end without at", "        let end = at + usize::from(sizes[rank]);", "        let end = usize::from(sizes[rank]);"),
    # :346 one unit too many: the loop bound is exclusive, so `+ 1` widens every span.
    ("pub: span one wider", "        let end = at + usize::from(sizes[rank]);", "        let end = at + usize::from(sizes[rank]) + 1;"),
    # :347 the marker is `at + 1` so that 0 stays free as "no run here". Writing `at` would publish
    # nothing at all for the run that starts on page 0.
    ("pub: marker at not at+1", "        let marker = (at + 1) as u16;", "        let marker = at as u16;"),
    # :347 a constant marker breaks every run except the one at page 0.
    ("pub: marker constant 7", "        let marker = (at + 1) as u16;", "        let marker = 7u16;"),
    # Deviation 2, lower clamp: starting at 0 would rewrite the whole window below the grant.
    ("pub: no lower clamp", "        let span_start = at.min(FIB_UNITS);", "        let span_start = 0usize;"),
    # Deviation 2, upper clamp: ignoring it lets a clobbered rank run off the end of start[].
    ("pub: no upper clamp", "        let span_end = end.min(FIB_UNITS);", "        let span_end = usize::MAX;"),
    # Deviation 2, node guard: refusing node 0 is load-bearing, not redundant with the length test.
    # nodes[0] is a *valid* entry (the nil sentinel, `topology.rs:60`-`:62`, at start 0 / rank 0), so
    # without this term a run holding node 0 publishes a one-page marker on page 0 that is
    # indistinguishable from a genuine publish of a page-0 run.
    ("pub: drop node-0 refusal", "        if node_id == 0 || node_id >= nodes.len() {", "        if node_id >= nodes.len() {"),
    # Deviation 2, node guard off-by-one: 9999 then indexes past the table.
    ("pub: node bound off by one", "        if node_id == 0 || node_id >= nodes.len() {", "        if node_id > nodes.len() {"),
    # Deviation 2, rank guard removed: sizes[] is 16 wide with 610/987/1597 past the real ranks, so
    # an unguarded rank 200 indexes out of bounds instead of refusing.
    ("pub: drop rank bound", "        if rank >= sizes.len() {", "        if false {"),
    # Deviation 2, rank guard off-by-one.
    ("pub: rank bound off by one", "        if rank >= sizes.len() {", "        if rank > sizes.len() {"),
    # The no-window arm, inverted so it always refuses. Tests that publish_run still publishes a run
    # that *does* have a window: the guard is the only unwrap in the function, so one that always fired
    # would make publish_run a silent no-op while every other test kept looking plausible.
    ("pub: window arm always refuses", "        let Some(wp) = r.window else {",
     "        let Some(wp) = r.window.filter(|_| false) else {"),
    # :347 only the first page of the clamped span.
    ("pub: publish one page only", "        for slot in &w.start[span_start..span_end] {",
     "        for slot in &w.start[span_start..span_start + 1] {"),

    # ================================ new_small ================================
    # Deviation 1: the cls == 0 arm. Removed, the table lookup below underflows instead.
    ("small: drop cls 0 refusal", "        if cls == 0 {", "        if false {"),
    ("small: cls bound off by one", "        if cls > table.len() {", "        if cls >= table.len() {"),
    ("small: drop table bound", "        if cls > table.len() {", "        if false {"),
    # :437 the goal threshold. `>=` pulls class 16 into the wide-goal group.
    ("small: goal threshold >= 16", "        let goal = if cls > 16 { 16 } else { 8 };", "        let goal = if cls >= 16 { 16 } else { 8 };"),
    # :437 both goals 8: classes 17+ then ask for too little.
    ("small: goal 16 -> 8", "        let goal = if cls > 16 { 16 } else { 8 };", "        let goal = if cls > 16 { 8 } else { 8 };"),
    # :438 ceiling vs floor on the page count.
    ("small: pages floor not ceil", "        let pages = (stride * goal).div_ceil(FIB_UNIT).min(max_units);",
     "        let pages = (stride * goal / FIB_UNIT).min(max_units);"),
    # :439 the rank comes from pages; asking one rank wider changes the whole extent.
    ("small: reserve rank+1", "        let mut rp = self.reserve_run(rank)?;", "        let mut rp = self.reserve_run(rank + 1)?;"),
    # :443 magazine, indexed by cls - 1.
    ("small: magazine from cls", "        r.magazine = table[cls - 1].magazine;", "        r.magazine = table[cls.min(127)].magazine;"),
    # :442 the cls echo.
    ("small: cls off by one", "        r.cls = cls as u8;", "        r.cls = cls as u8 + 1;"),
    # :444 stride stored in pitch units rather than bytes.
    ("small: stride / 32", "        r.stride = stride16;", "        r.stride = (stride / 32) as u16;"),
    # :445 the reciprocal is of stride/32, not of stride.
    ("small: reciprocal of stride", "        r.reciprocal = crate::runs::reciprocal_for(stride);",
     "        r.reciprocal = crate::runs::reciprocal_for(stride / 32);"),
    # :446 the slot count.
    ("small: slots one too many", "        r.slots = (crate::config::RUN_SLOTS.min(bytes / stride)) as u16;",
     "        r.slots = (crate::config::RUN_SLOTS.min(bytes / stride + 1)) as u16;"),
    # :447-:448 both bitmap words.
    ("small: vacant0 all ones", "        r.vacant_bits[0] = r.allowed(0);", "        r.vacant_bits[0] = u64::MAX;"),
    ("small: vacant words swapped", "        r.vacant_bits[1] = r.allowed(1);", "        r.vacant_bits[1] = r.allowed(0);"),
    ("small: drop vacant word 1", "        r.vacant_bits[1] = r.allowed(1);", "        // mutated: word 1 left at the grant-time value"),
    # :449 capacity is cls * 32.
    ("small: capacity is cls", "        r.capacity = capacity;", "        r.capacity = cls as u32;"),
    # :450 the header step. On this profile FIB_HEAD is 0, so the mutant moves a whole page and is
    # caught by the address test rather than being an equivalence.
    ("small: address moves a page", "        r.address = r.address.wrapping_add(crate::config::FIB_HEAD);",
     "        r.address = r.address.wrapping_add(crate::config::FIB_UNIT);"),
    # :451 tier from capacity - 1 vs capacity: differs exactly at class 128.
    ("small: tier from capacity", "        r.tier = crate::runs::tier(r.capacity as usize - 1);",
     "        r.tier = crate::runs::tier(r.capacity as usize);"),
    # :452 the publish.
    ("small: drop the publish", "        Self::publish_run(r);", "        // mutated: never published"),
    # :453 accounting: the tier counter and the amount.
    ("small: always charge tier 0", "        let tier = usize::from(r.tier).min(self.tier_bytes.len() - 1);",
     "        let tier = 0usize;"),
    ("small: charge payload not extent", "        Self::account(&self.tier_bytes[tier], charged.saturating_add(bytes));",
     "        Self::account(&self.tier_bytes[tier], charged.saturating_add(usize::from(r.slots) * usize::from(r.stride)));"),
    ("small: overwrite not add", "        Self::account(&self.tier_bytes[tier], charged.saturating_add(bytes));",
     "        Self::account(&self.tier_bytes[tier], bytes);"),
    # :454 the class list.
    ("small: drop the list", "        self.list_run(unsafe { rp.as_mut() });", "        // mutated: never listed"),
    # :455-:456 the hint sweep, three ways: skipped entirely, one page only, or off by a page.
    ("small: drop the hint loop", "        if HOT_ENABLED {", "        if false {"),
    ("small: hint first page only", "            while offset < bytes {", "            while offset < FIB_UNIT {"),
    ("small: hint off by one page", "                unsafe { remember_hint(&mut self.hints, addr.wrapping_add(offset), rp) };",
     "                unsafe { remember_hint(&mut self.hints, addr.wrapping_add(offset + FIB_UNIT), rp) };"),

    # ============================ SEMANTICALLY EQUIVALENT ON THIS PROFILE ============================
    # :438's max-size clamp cannot bind. Measured over all 128 accepted classes and all three
    # header/redzone shapes, the largest *unclamped* pages is 16 (cls 121 at head 0; 17 at head 64),
    # against a clamp of sizes[max_rank] = 377. Kept so that a profile raising `goal`, or widening the
    # class range past 128, makes the clamp live and the mutant killable.
    ("[equiv] small: drop the pages clamp", "        let pages = (stride * goal).div_ceil(FIB_UNIT).min(max_units);",
     "        let pages = (stride * goal).div_ceil(FIB_UNIT);"),
    # :446's RUN_SLOTS cap cannot bind either. Measured max bytes/stride is 128, at cls 1
    # (4096 bytes / 32-byte pitch), exactly equal to RUN_SLOTS - so the min is an identity for every
    # class, and dropping it is unobservable. Flips to KILLED if a grant ever outgrows 128 pitches.
    ("[equiv] small: slots ignore the cap", "        r.slots = (crate::config::RUN_SLOTS.min(bytes / stride)) as u16;",
     "        r.slots = (bytes / stride) as u16;"),
    # The clamp cannot bind: measured largest extent is 21 units against a 511-entry table, so the
    # `.min(FIB_UNITS)` on RANKS is redundant insurance and removing it changes nothing.
    ("[equiv] small: RANKS clamp dropped", "        let rank = crate::topology::RANKS[pages.min(FIB_UNITS)];",
     "        let rank = crate::topology::RANKS[pages];"),
    # Single-threaded tests cannot observe release ordering. Pinned structurally by the doc comment
    # and by publish/retract agreement; flips to KILLED if a concurrent finder test is added.
    ("[equiv] pub: Relaxed instead of Release", "            slot.store(marker, Ordering::Release);",
     "            slot.store(marker, Ordering::Relaxed);"),
    # Deviation 4's post-grant fallback. It only runs if the node or sizes lookup fails, which no
    # accepted class can cause (reserve_run writes both from a tree it just walked), so editing the
    # fallback's index cannot be observed from any caller. Kept so that if the fallback ever becomes
    # reachable - a topology change that lets a granted node carry an out-of-table rank - this flips to
    # KILLED and the leak it guards against gets noticed.
    ("[equiv] small: node fallback rank index", "                usize::from(sizes[usize::from(r.rank).min(sizes.len() - 1)])",
     "                usize::from(sizes[0])"),
]


def run(_name, _line):
    """One cargo-test pass; libtest ORs the two battery prefixes into a single run."""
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

#!/usr/bin/env python3
"""Line-range-scoped mutation of arena.rs for ArenaState::reclaim_for.

Same discipline as mutate-evict-sam.py: only matches inside [LO, HI] are considered, the changed
line is printed, and classification comes from the libtest summary line (not the presence of
"error:", which a *failing* suite also prints). Each mutant is a single plausible wrong-logic edit
to one of reclaim_for's own arms; the `reclaim_for_` battery is the kill signal.

reclaim_for (arena.hpp:275-:293) has exactly the arms below, so this list is one-or-a-few mutants
per branch: the two budgets (`links = 8`, `candidates = 2`), the four-term eligibility filter, the
`can_reclaim` gate, the extent clamp, the evict-before-release order, the per-run `node != 0` filter,
and the `LAYOUTS.get` guard.
"""
import subprocess
import sys

EXTRA = sys.argv[1:]  # e.g. --all-features, to sweep the feature-dependent shape too
PATH = "fibmalloc-core/src/arena.rs"
LO, HI = 2661, 2730  # ArenaState::reclaim_for, measured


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
    # budgets: an empty budget must stop the walk before any window is touched
    ("links: init 8 -> 0", "        let mut links: u32 = 8;", "        let mut links: u32 = 0;"),
    ("candidates: init 2 -> 0", "        let mut candidates: u32 = 2;", "        let mut candidates: u32 = 0;"),
    # guard: the top-of-loop `links && candidates` test (loop guard is `while let Some(p) = cur`, so
    # the budget test is this explicit break). Dropping either budget's arm lets that one run dry.
    ("guard: drop candidates term", "            if links == 0 || candidates == 0 {", "            if links == 0 {"),
    ("guard: drop links term", "            if links == 0 || candidates == 0 {", "            if candidates == 0 {"),
    ("guard: never break", "            if links == 0 || candidates == 0 {", "            if false {"),
    # LAYOUTS.get guard: a corrupt index is treated as skipped, not clamped into range
    ("layout guard: clamp instead of skip", "let Some(layout) = LAYOUTS.get(w.layout) else {", "let Some(layout) = LAYOUTS.get(w.layout.min(LAYOUTS.len() - 1)) else {"),
    # eligibility filter terms: removing a term lets an ineligible window through
    ("frozen: term never true", "            if w.region.frozen.load(Ordering::Relaxed)", "            if false"),
    ("trim: term never true", "                || w.trim", "                || false"),
    ("runs_in_use: term never true", "                || w.runs_in_use == 0", "                || false"),
    ("max_rank: term never true", "                || layout.max_rank < rank", "                || false"),
    # candidate charge: only eligible windows spend the work budget
    ("candidates: no charge", "            candidates -= 1;", "            // mutated: no charge"),
    # can_reclaim gate: a failing window must be skipped, not reclaimed
    ("can_reclaim: gate disabled", "            if !self.can_reclaim(&*w, 0, pages) {", "            if false {"),
    # extent clamp: the scan/release bound is the layout page count, not the whole run array
    ("pages: use run array not extent", "let pages = (usize::from(layout.pages)).min(w.runs.len());", "let pages = w.runs.len();"),
    # evict-before-release order
    ("evict: skipped", "            self.evict(w, true, 0, 0);", "            // mutated: no evict"),
    # release loop: bound, per-run filter, and the discard_idle argument
    ("release loop: empty range", "            for i in 0..pages {", "            for i in 0..0 {"),
    ("release: drop node!=0 filter", "                if w.runs[i].node != 0 {", "                if true {"),
    ("release: discard_idle true", "                    self.release_run(w, i, false);", "                    self.release_run(w, i, true);"),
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
            ["cargo", "test", "-p", "fibmalloc-core", "--lib", *EXTRA, "--", "reclaim_for_"],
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

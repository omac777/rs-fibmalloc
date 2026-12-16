#!/usr/bin/env python3
"""Line-range-scoped mutation of arena.rs.

The previous sweep used str.replace(old, new, 1) on the whole file. Two tokens
(`self.hot = HotSlot::default();`, `&& *slot == Some(p)`) appear in BOTH
release_run and evict, so an unscoped first-occurrence replace silently mutated
release_run and reported a meaningless SURVIVED. This version only considers
matches inside [lo, hi] and prints the line it changed, so a wrong target is
visible instead of inferred after the fact.
"""
import subprocess
import sys

# The gate suite builds the workspace twice and `Magazine` is a feature-dependent alias (`StackMagazine`
# by default, `BatchMagazine` under `run_batch`), so a mutant can be killed in one profile and survive the
# other. Pass `--all-features` as an argument to sweep the second shape.
EXTRA = sys.argv[1:]
PATH = "fibmalloc-core/src/arena.rs"
LO, HI = 2365, 2615  # ArenaState::evict, measured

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
    # (name, old, new, occurrence) - occurrence indexes matches *inside evict only*, since
    # several of these tokens also occur in release_run above the range.
    ("hot: no reset", "            self.hot = HotSlot::default();", "            // mutated: no reset"),
    ("hot: no used decrement", "r.used = r.used.wrapping_sub(1);", "// mutated: no decrement"),
    ("hot: no vacant bit", "r.vacant_bits[slot / 64] |= 1u64 << (slot % 64);", "// mutated: no bit"),
    ("hot: guard on available instead of run", "            && classify(hr)", "            && self.hot.available && classify(hr)"),
    ("hints: skip whole purge", "        if whole && HOT_ENABLED {", "        if false {"),
    ("magazines: predicate never matches", "            m.evict(classify);", "            m.evict(|_p: NonNull<Run>| false);"),
    ("extent: FIB_UNITS instead of layout pages",
     "LAYOUTS.get(w.layout).map_or(FIB_UNITS, |l| usize::from(l.pages))", "FIB_UNITS"),
    ("extent: ignore whole flag", "        let end = if whole {", "        let end = if false {"),
    ("classify: drop alignment term", "|| !offset.is_multiple_of(stride) {", "|| false {"),
    ("classify: drop bounds term", "if offset >= stride * FIB_UNITS", "if false"),
    ("classify: drop partial range test", "whole || (offset / stride).wrapping_sub(first) < end.wrapping_sub(first)", "true"),
    ("walk: no node==0 skip", "            if run.node == 0 {", "            if false {"),
    ("walk: no unlink", "            if run.listed {", "            if false {"),
    ("walk: head splice even when not found", "                if found {", "                if true {", 0),
    ("walk: next-clear even when not found", "                if found {", "                if true {", 1),
    ("walk: no parked splice", "            if run.parked {", "            if false {"),
    ("walk: vacant index-only clear", "                && *slot == Some(p)", "                && true", 0),
    ("walk: quarantined index-only clear", "                && *slot == Some(p)", "                && true", 1),
    ("walk: skip vacant clear", "            if run.cls != 0", "            if false"),
    ("walk: skip quarantined clear", "            if let Some(slot) = self.quarantined.get_mut(rank)", "            if false && let Some(slot) = self.quarantined.get_mut(rank)"),
    ("walk: rank from run.rank not node", "            let rank = match nodes.get(usize::from(run.node)) {", "            let rank = usize::from(run.rank); let _ = match nodes.get(usize::from(run.node)) {"),
    ("temporal: run on partial too", "        if whole && w.region.bytes != 0 {", "        if w.region.bytes != 0 {"),
    ("temporal: skip entirely", "        if whole && w.region.bytes != 0 {", "        if false {"),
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
            ["cargo", "test", "-p", "fibmalloc-core", "--lib", *EXTRA, "--", "evict_"],
            capture_output=True, text=True,
        )
        out = r.stdout + r.stderr
        # Classify from the libtest summary line, not from the presence of "error:".
        # A failing suite also prints "error: test failed, to rerun pass ...", which an
        # earlier version of this script read as a build error and scored as invalid -
        # that mislabelled nearly every real kill.
        results = [l for l in out.split("\n") if l.startswith("test result:")]
        if not results:
            err = [l for l in out.split("\n") if l.startswith("error")][:2]
            print(f"BAD-MUT  {name} (arena.rs:{line}): {err}")
            invalid += 1
        elif all("ok." in l for l in results):
            print(f"SURVIVED {name} (arena.rs:{line})")
            survived += 1
        else:
            n = out.count(" ... FAILED")
            print(f"KILLED   {name} (arena.rs:{line}, {n} test(s))")
            killed += 1
        open(PATH, "w").write(orig)
    same = open(PATH).read() == orig
    print(f"\nkilled={killed} survived={survived} invalid={invalid} restored={'yes' if same else 'NO'}")
    return 0 if same else 1

sys.exit(main())

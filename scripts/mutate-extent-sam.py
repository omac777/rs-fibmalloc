#!/usr/bin/env python3
"""Mutation harness for `ArenaState::extent` and `ArenaState::run_at_shared` (upstream arena.hpp:674-:685, :665-:672).

Why this harness exists
----------------------
`extent` collapses three independent questions into one number, and every one of them has a plausible wrong
answer that is still a *number*: a freed slot's size, a foreign pointer's size, a neighbour run's capacity.
`__size_of_alloc` (`arena.hpp:1131`) then turns that number into a boolean for `present`, so a mutant that
returns a nonzero value where 0 is correct does not crash anything - it makes the allocator report an address
as live that is not live. Nothing short of a mutant sweep shows whether the battery catches that.

Two spans are swept, not one:

  * `extent`, the unit proper.
  * `run_at_shared`, which U7's `mutate-run-at-sam.py` does *not* cover. That harness bounds itself to
    `run_at`'s signature line, and `run_at_shared` is a deliberate copy of `run_at`'s body with a shared
    borrow instead of a mutable one (deviation 1 in its doc comment). A duplicate that no harness measures is
    exactly where a transcription error hides, so its marker arithmetic is swept here.

Classification is three-way, the same as mutate-narrow-sam.py:

    KILLED-RUNTIME   the tests ran and at least one failed, or the process died mid-run.
    KILLED-COMPILE   the edit does not typecheck, so the port cannot express the mistake. Expected only for
                     mutants tagged [compile]; any other BAD-MUT is an invalid edit worth fixing.
    SURVIVED         compiled and passed. A survivor not labelled [equiv] is a real gap.
    BAD-MUT          compile failed, so the edit was not a legal mutant.

Death mid-run counts as a kill. Dropping `extent`'s null guard makes it dereference null and abort the
harness binary before libtest prints a `test result:` line, which is a kill and not an invalid mutant; the
only question that distinguishes the two is whether compilation succeeded.

Coordinates are discovered, not hardcoded, for the reason in docs-sam/fibmalloc-arena-lane-sam.md sections 16
and 20: a pinned [LO, HI] range goes stale the moment a doc comment grows, and then silently lets a mutant
edit prose instead of code and report a false survivor. Each span is found by the exact text of its signature
line and bounded at its own closing brace, and no mutation may land on a comment line. The sweep aborts if a
signature is not found exactly once.

Deliberate equivalences, and why they are honest rather than an excuse:

  * the memory-ordering mutants (`Acquire` to `Relaxed`/`SeqCst`) cannot be caught by any single-threaded
    test. Their counterpart is `publish_run`'s release store and `release`'s store to `Direct::live`; killing
    them needs a concurrency harness, which is a different instrument and is not claimed here.
  * `r.cls != 0` to `r.cls == 0`, and to an unconditional `true`, cannot be caught either, because
    `Lengths::get` in this profile is the redzones-erased form that returns its capacity argument
    (`fib_runs.hpp:108-112`). Both arms of the length expression are the same value today. The tests pin the
    *shape* (`extent_whole_grant_reports_full_extent` uses a `cls == 0` run) so a future redzone switch
    changes behaviour visibly, but a debug-profile sweep of the current profile cannot see the branch matter.

Usage: python3 scripts/mutate-extent-sam.py [--all-features]
"""
import re
import subprocess
import sys

EXTRA = sys.argv[1:]  # e.g. --all-features, to sweep under the extra features too
PATH = "fibmalloc-core/src/arena.rs"
TEST = "fibmalloc-core/src/arena_test.rs"

# The `extent_*` tests are the battery; `run_at_shared_*` is the duplicate locator's own coverage. Both prefixes
# are module-anchored so a test that merely mentions extent in a message cannot stand in for one that calls it.
FILTERS = ["arena::arena_test::extent", "arena::arena_test::run_at_shared"]

SIGS = {
    "ex": "    pub unsafe fn extent(region: *const Region, p: *const u8) -> usize {",
    "rs": "    pub fn run_at_shared(w: &Window, p: *const u8) -> Option<&Run> {",
}


def method_span(lines, sig):
    """(start, end) indices of a method's body, signature line through closing brace."""
    starts = [i for i, l in enumerate(lines) if l == sig]
    if len(starts) != 1:
        return None
    start = starts[0]
    for i in range(start + 1, len(lines)):
        if lines[i] == "    }":
            return start, i
    return None


def is_code(lines, i):
    """True if line i is executable body text, so a mutant cannot be paid for by editing prose."""
    s = lines[i].strip()
    return bool(s) and not s.startswith("//") and not s.startswith("///") and not s.startswith("///!")


def write(path, text):
    open(path, "w").write(text)


def apply_mut(orig, key, old, new, occ=0):
    """Mutate only inside the named method, only on code lines. Return (line, error)."""
    lines = orig.split("\n")
    span = method_span(lines, SIGS[key])
    if span is None:
        return None, f"could not locate {key}'s body"
    lo, hi = span
    hits = [i for i in range(lo, hi + 1) if old in lines[i] and is_code(lines, i)]
    if len(hits) <= occ:
        return None, f"want occurrence {occ} of {old!r} in {key} lines {lo + 1}-{hi + 1}, found {len(hits)}"
    idx = hits[occ]
    lines[idx] = lines[idx].replace(old, new, 1)
    write(PATH, "\n".join(lines))
    return idx + 1, None


def run_tests():
    r = subprocess.run(
        ["cargo", "test", "-p", "fibmalloc-core", "--lib", *EXTRA, "--", *FILTERS],
        capture_output=True,
        text=True,
    )
    return r.stdout + r.stderr


def classify(out):
    """One of KILLED-RUNTIME / SURVIVED / BAD-MUT, plus a detail."""
    summary = [l for l in out.split("\n") if l.startswith("test result:")]
    if summary:
        if all("ok." in l for l in summary):
            return "SURVIVED", "tests ran, all ok"
        return "KILLED-RUNTIME", f"{out.count(' ... FAILED')} test(s) failed"
    # No summary line: either the mutant never built, or it killed the process mid-run.
    codes = re.findall(r"^(error\[E\d+\][^\n]*)", out, re.M)
    if codes or "could not compile" in out:
        return "BAD-MUT", "; ".join(codes[:2]) if codes else "compile failure"
    if "test failed" in out or re.search(r"signal: (?:1?[0-9]|SIG)", out):
        return "KILLED-RUNTIME", "test process aborted (null/UB dereference or panic)"
    return "BAD-MUT", "no test result and no compile error parsed"


MUTANTS = [
    # ================================== the null guard (`:677` before it) ==================
    # Upstream cannot be called with a null region without dereferencing it first; the port is total and must
    # return 0. Dropping the guard dereferences null, which the crash branch counts as a kill.
    ("ex: null guard dropped", "        if region.is_null() {", "        if false {"),
    ("ex: null guard inverted", "        if region.is_null() {", "        if !region.is_null() {"),
    # Null reporting a nonzero size is the specific failure that would make `present` lie about address 0.
    # Occurrence 0 of the 12-space `return 0;` is the null arm's, the only one at that indent.
    ("ex: null returns nonzero", "            return 0;", "            return 1;", 0),

    # =========================== the discriminant branch (`:677`) =========================
    # Swapping the arms sends a window region through direct_of and vice versa. Both narrow to a wrong address,
    # so the helpers' own debug_assert fires; that is a crash, which counts.
    ("ex: discriminant inverted", "        if unsafe { &*region }.direct {", "        if !unsafe { &*region }.direct {"),
    # Always the direct arm: the window tests must fail, since their capacity comes from a `Direct` read of a
    # `Window`'s storage.
    ("ex: always direct arm", "        if unsafe { &*region }.direct {", "        if true {"),
    ("ex: always window arm", "        if unsafe { &*region }.direct {", "        if false {"),
    # Narrowing with the wrong helper is the U8 bug class. Measured rather than assumed: the two helpers return
    # different pointer types, so each swap is a compile error, not a runtime behaviour. Labelled [compile]
    # because "the port cannot express this mistake" is a real finding about the design and should stay visible
    # in the sweep output rather than being filed as an invalid edit.
    ("[compile] ex: direct arm uses window_of", "let d = unsafe { &*direct_of(region) };",
     "let d = unsafe { &*window_of(region) };"),
    ("[compile] ex: window arm uses direct_of", "let Some(r) = Self::run_at_shared(unsafe { &*window_of(region) }, p) else {",
     "let Some(r) = Self::run_at_shared(unsafe { &*direct_of(region) }, p) else {"),

    # ============================ the direct arm (`:679`) =================================
    # Identity, not containment. Dropping the address test reports a capacity for any pointer at all inside a
    # live direct, which is exactly what `__size_of_alloc` must not do for an interior address.
    ("ex: direct address test dropped", "            if d.region.base.cast_const() == p && d.live.load(Ordering::Acquire) {",
     "            if true && d.live.load(Ordering::Acquire) {"),
    ("ex: direct address test inverted", "d.region.base.cast_const() == p", "d.region.base.cast_const() != p"),
    # Using the region's mapped length as the origin instead of its base: same type, wrong address.
    ("ex: direct compares reservation", "d.region.base.cast_const() == p", "d.region.reservation as *const u8 == p"),
    # Liveness dropped: a freed direct still reports its size, so `present` claims it is live.
    ("ex: direct live test dropped", " && d.live.load(Ordering::Acquire) {", " && true {"),
    ("ex: direct live test inverted", "d.live.load(Ordering::Acquire)", "!d.live.load(Ordering::Acquire)"),
    # The live case must give capacity; returning 0 or a neighbouring field is a wrong size, not a wrong branch.
    ("ex: direct returns zero", "                d.capacity", "                0"),
    ("ex: direct returns region bytes", "                d.capacity", "                d.region.bytes"),
    ("ex: direct returns capacity less one", "                d.capacity", "                d.capacity - 1"),
    # Measured equivalence for this battery: see the docstring. No single-threaded test races a publisher.
    ("[equiv] ex: direct live read relaxed", "d.live.load(Ordering::Acquire)", "d.live.load(Ordering::Relaxed)"),
    ("[equiv] ex: direct live read seqcst", "d.live.load(Ordering::Acquire)", "d.live.load(Ordering::SeqCst)"),

    # ========================= the window arm: locating (`:681`) ==========================
    # Skipping the lookup and taking run 0 keeps a *number* as the answer; only the identity of the run matters
    # and the marker protocol decides it, so this must die.
    ("ex: skips run_at_shared", "let Some(r) = Self::run_at_shared(unsafe { &*window_of(region) }, p) else {",
     "let Some(r) = Some(unsafe { &(*window_of(region)).runs[0] }) else {"),
    # Reporting a size for a page with no run at all. Both early returns in the window arm are exercised:
    # occurrence 0 of the 16-space `return 0;` is the no-run arm (`extent_unpublished_window_is_zero` and the
    # agreement sweep), occurrence 1 the no-slot arm (`extent_classed_run_reports_capacity_per_slot`'s
    # interior-byte and liveness-clear checks). The indent separates them from the null arm's.
    ("ex: no run returns nonzero", "                return 0;", "                return 1;", 0),
    ("ex: no slot returns nonzero", "                return 0;", "                return 1;", 1),

    # ======================= the window arm: slot arithmetic (`:683`) =====================
    # Slot 0 for every pointer: an interior byte then reports a grant, because `has(0)` is what gets tested.
    ("ex: slot is always zero", "usize::try_from(r.index(p)) else {", "usize::try_from(0i32) else {"),
    # Off-by-one on the slot, the classic transcription of `index`'s return.
    ("ex: slot off by one", "usize::try_from(r.index(p)) else {", "usize::try_from(r.index(p) + 1) else {"),
    # Negative-as-large: skipping the try_from and casting straight through. `index` answers -1 for a pointer
    # that is not a slot start, and `-1 as usize` is a huge slot number, so this is the mutation that turns
    # "not mine" into an out-of-range liveness read.
    ("ex: slot cast without try_from", "let Ok(slot) = usize::try_from(r.index(p)) else {",
     "let Ok(slot) = Ok::<usize, core::num::TryFromIntError>(r.index(p) as usize) else {"),
    # A failed index falling back to slot 0 instead of refusing: an interior byte then reports slot 0's size
    # whenever slot 0 happens to be live, which is a plausible number for the wrong reason. The `|| 0` form
    # keeps the else-branch reachable so the let-else still typechecks.
    ("ex: no slot falls back to slot 0", "let Ok(slot) = usize::try_from(r.index(p)) else {",
     "let Ok(slot) = Ok::<usize, core::num::TryFromIntError>(usize::try_from(r.index(p)).unwrap_or(0)) else {"),

    # ===================== the window arm: liveness and length (`:684`) ===================
    # Liveness dropped: a published-but-unclaimed slot reports a size, which is the end-to-end case in
    # extent_matches_a_published_small_grant and the pre-store case in the classed test.
    ("ex: liveness dropped", "            if r.has(slot) {", "            if true {"),
    ("ex: liveness inverted", "            if r.has(slot) {", "            if !r.has(slot) {"),
    # Wrong slot index into the liveness array: reads a neighbour's byte.
    ("ex: liveness on slot 0", "            if r.has(slot) {", "            if r.has(0) {"),
    # Length source. `capacity` is set to 0xDEAD in the classed test precisely so a neighbouring field cannot
    # pass for it; without that, stride == capacity in this profile and every one of these would survive.
    ("ex: classed length is stride", "r.lengths.get(slot, r.capacity as usize)", "r.lengths.get(slot, r.stride as usize)"),
    ("ex: classed length is zero", "r.lengths.get(slot, r.capacity as usize)", "r.lengths.get(slot, 0)"),
    ("ex: classed length is reciprocal", "r.lengths.get(slot, r.capacity as usize)", "r.lengths.get(slot, r.reciprocal as usize)"),
    ("ex: whole length is stride", "                    r.capacity as usize", "                    r.stride as usize"),
    ("ex: whole length is slots", "                    r.capacity as usize", "                    usize::from(r.slots)"),
    # Measured equivalence, labelled: with redzones erased both length arms are `capacity`, so the `cls`
    # branch cannot change the answer in this profile. See the docstring.
    ("[equiv] ex: cls test inverted", "                if r.cls != 0 {", "                if r.cls == 0 {"),
    ("[equiv] ex: cls test always true", "                if r.cls != 0 {", "                if true {"),
    ("[equiv] ex: cls test always false", "                if r.cls != 0 {", "                if false {"),
    # lengths.get's slot argument is ignored in the erased form; surviving is the honest measurement of that.
    ("[equiv] ex: lengths slot wrong", "r.lengths.get(slot, r.capacity as usize)", "r.lengths.get(slot ^ 7, r.capacity as usize)"),

    # ==================== run_at_shared: the duplicated marker protocol ===================
    # These are the mutants mutate-run-at-sam.py runs against `run_at`; repeated here because the copy is what
    # `extent` actually calls, and a divergence between them is invisible to U7's sweep.
    ("rs: page offset not divided", "(p as usize).wrapping_sub(w.region.base as usize) / FIB_UNIT",
     "(p as usize).wrapping_sub(w.region.base as usize)"),
    ("rs: shifted one wrong", "(p as usize).wrapping_sub(w.region.base as usize) / FIB_UNIT",
     "(p as usize).wrapping_sub(w.region.base as usize) >> 11"),
    ("rs: non-wrapping offset", "(p as usize).wrapping_sub(w.region.base as usize)",
     "(p as usize) - (w.region.base as usize)"),
    ("rs: offset from reservation", "w.region.base as usize", "w.region.reservation as usize"),
    ("rs: bound inclusive", "            page < FIB_UNITS,", "            page <= FIB_UNITS,"),
    ("rs: bounds assert never fires", "            page < FIB_UNITS,", "            true,"),
    # Measured equivalence, same cause U7 recorded: a clamp would only matter in a build with no debug assert,
    # and the sweep runs a debug binary where the assert above it fires first.
    ("[equiv] rs: clamp shadowed by assert", "        let first = w.start[page].load(Ordering::Acquire);",
     "        let first = w.start[page.min(FIB_UNITS - 1)].load(Ordering::Acquire);"),
    ("rs: zero test inverted", "        if first == 0 { None }", "        if first != 0 { None }"),
    ("rs: zero test dropped", "        if first == 0 { None }", "        if false { None }"),
    ("rs: no minus one", "Some(&w.runs[usize::from(first) - 1])", "Some(&w.runs[usize::from(first)])"),
    ("rs: minus two", "Some(&w.runs[usize::from(first) - 1])", "Some(&w.runs[usize::from(first) - 2])"),
    ("rs: always runs 0", "Some(&w.runs[usize::from(first) - 1])", "Some(&w.runs[0])"),
    ("rs: none becomes zero run", "if first == 0 { None }", "if first == 0 { Some(&w.runs[0]) }"),
    ("[equiv] rs: marker read relaxed", "w.start[page].load(Ordering::Acquire)", "w.start[page].load(Ordering::Relaxed)"),
    ("[equiv] rs: zero test as le", "        if first == 0 { None }", "        if first <= 0 { None }"),
]


def main():
    orig = open(PATH).read()
    for key, sig in SIGS.items():
        n = sum(1 for l in orig.split("\n") if l == sig)
        if n != 1:
            print(f"ABORT: expected exactly one line equal to {key}'s signature, found {n}")
            return 2
        if method_span(orig.split("\n"), sig) is None:
            print(f"ABORT: could not locate {key}'s closing brace")
            return 2
    calls = open(TEST).read()
    for needle in ("ArenaState::extent(", "ArenaState::run_at_shared("):
        if needle not in calls:
            print(f"ABORT: no {needle} call in the test file, so nothing would be measured")
            return 2

    killed = survived = bad = 0
    rows = []
    for name, old, new, *rest in MUTANTS:
        occ = rest[0] if rest else 0
        # A mutant's method is the token before its first colon, after any `[tag]` prefix.
        key = name.split(":")[0].replace("[equiv] ", "").replace("[compile] ", "").strip()
        line, err = apply_mut(orig, key, old, new, occ)
        if line is None:
            print(f"BAD-MUT        {name}: {err}")
            write(PATH, orig)
            bad += 1
            continue
        status, detail = classify(run_tests())
        equiv = name.startswith("[equiv]")
        wants_compile_reject = name.startswith("[compile]")
        if wants_compile_reject and status == "BAD-MUT":
            # The type system refuses this edit, which is the point of running it: the wrong narrowing helper
            # cannot even be written. Counted as killed, by the compiler rather than a test.
            killed += 1
            flag = ""
            status = "KILLED-COMPILE"
        elif status == "SURVIVED":
            survived += 1
            flag = "expected" if equiv else "GAP"
        elif status == "KILLED-RUNTIME":
            killed += 1
            flag = "UNEXPECTED KILL" if equiv else ""
        else:
            bad += 1
            flag = "UNCLASSIFIED" if status != "BAD-MUT" else "INVALID EDIT"
        rows.append((status, name, flag))
        print(f"{status:15s} {name} (arena.rs:{line}) {detail} {flag}".rstrip())
        write(PATH, orig)

    same = open(PATH).read() == orig
    print(f"\nkilled={killed} survived={survived} bad={bad} restored={'yes' if same else 'NO'}")
    print("equivalences asserted:", sum(1 for m in MUTANTS if m[0].startswith("[equiv]")))
    gaps = [r for r in rows if "GAP" in r[2] or "UNEXPECTED" in r[2] or "UNCLASSIFIED" in r[2]]
    if gaps:
        print("needs attention:")
        for g in gaps:
            print(f"  {g[0]:15s} {g[1]}")
    return 0 if (same and bad == 0 and not gaps) else 1


sys.exit(main())

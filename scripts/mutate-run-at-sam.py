#!/usr/bin/env python3
"""Mutation harness for `ArenaState::run_at` (upstream arena.hpp:665-672).

Why this harness exists
----------------------
`run_at` is four lines and every one of them can be wrong in a way that still returns *a* run. The marker
encoding is `at + 1` written across a whole page span and read back as `first - 1`, so an off-by-one on
either side produces a pointer into `runs[]` that is valid, non-null, and names the wrong run. Nothing
short of an identity comparison catches that, which is why every test here compares `as_ptr()` against the
address of a specific array element rather than checking non-nullness.

Classification is two-way, the same as mutate-temporal-key-sam.py. `run_at` is not `const fn` and cannot be:
it casts a pointer to an integer, loads through an `AtomicU16`, and converts the index with `usize::from`, all
three of which are still rejected in a const context at the 1.102 pin, so there are no KILLED-CONST or
KILLED-NOTCONST buckets and no neutered second pass:

    KILLED-RUNTIME   the tests ran and at least one failed.
    SURVIVED         compiled and passed. A survivor not labelled [equiv] is a real gap.
    BAD-MUT          compile failed, so the edit was not a legal mutant.

Coordinates are discovered, not hardcoded, for the reason recorded in docs-sam/fibmalloc-arena-lane-sam.md
section 16 and repeated in section 17: a pinned [LO, HI] range goes stale the moment a doc comment grows and
then silently lets a mutant edit prose instead of code, reporting a false survivor. This harness finds
`run_at` by the exact text of its signature line, bounds the body at its own closing brace, and refuses to
apply a mutation to any comment line. It aborts the sweep if the signature is not found exactly once.

The ordering mutants are the interesting ones. Changing `Ordering::Acquire` to `Relaxed` cannot be caught by
any single-threaded test, because nothing races with the load here; the acquire's counterpart is
`publish_run`'s release store and the pair only means something across threads. So those mutants are
labelled `[equiv]` and their survival is the honest measurement of the battery's reach: it tests address
arithmetic and the marker protocol, not memory ordering. Killing them needs a concurrency harness, which is
a different instrument and is not claimed here.

Usage: python3 scripts/mutate-run-at-sam.py [--all-features]
"""
import re
import subprocess
import sys

EXTRA = sys.argv[1:]  # e.g. --all-features, to sweep the run-batch shape too
PATH = "fibmalloc-core/src/arena.rs"
TEST = "fibmalloc-core/src/arena_test.rs"
# `publish_run_at_page_zero_writes_the_marker_one` matches a bare `run_at` substring filter but never calls
# the method under test, so a mutant could be scored against an unrelated green. Anchor on the module path
# prefix the nine real tests share and drop that one.
FILTERS = ["arena::arena_test::run_at"]

SIG = "    pub fn run_at(w: &mut Window, p: *const u8) -> Option<NonNull<Run>> {"


def method_span(lines):
    """(start, end) indices of run_at's body, signature line through closing brace."""
    starts = [i for i, l in enumerate(lines) if l == SIG]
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


def apply_mut(orig, old, new, occ=0):
    """Mutate only inside run_at, only on code lines. Return (line, error)."""
    lines = orig.split("\n")
    span = method_span(lines)
    if span is None:
        return None, "could not locate run_at's body"
    lo, hi = span
    hits = [i for i in range(lo, hi + 1) if old in lines[i] and is_code(lines, i)]
    if len(hits) <= occ:
        return None, f"want occurrence {occ} of {old!r} in run_at lines {lo + 1}-{hi + 1}, found {len(hits)}"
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
    codes = re.findall(r"^(error\[E\d+\][^\n]*)", out, re.M)
    detail = "; ".join(codes[:2]) if codes else "no error code parsed"
    return "BAD-MUT", detail


MUTANTS = [
    # ============================= page arithmetic (`:669`) =============================
    # The division turns a byte offset into a page index. Dropping it makes every byte offset address a
    # distinct entry of a FIB_UNITS-long array, so page 0's second byte reads start[4096] and dies.
    ("ra: page offset not divided", "(p as usize).wrapping_sub(w.region.base as usize) / FIB_UNIT",
     "(p as usize).wrapping_sub(w.region.base as usize)"),
    # Dividing by the object size instead of the page size. 2-byte stride means page 1 lands in bucket 0.
    ("ra: divided by run size not unit", "(p as usize).wrapping_sub(w.region.base as usize) / FIB_UNIT",
     "(p as usize).wrapping_sub(w.region.base as usize) / size_of::<Run>()"),
    # A shift by the wrong amount is the classic transcription error for `/ FIB_UNIT` and gives a different
    # answer on every page above 1, so it must die rather than look equivalent.
    ("ra: shifted one wrong", "(p as usize).wrapping_sub(w.region.base as usize) / FIB_UNIT",
     "(p as usize).wrapping_sub(w.region.base as usize) >> 11"),
    # A plain subtraction instead of wrapping: the contract test feeds a `p` below base specifically so the
    # offset is huge; with a checked subtract the failure is an overflow panic, which the debug build's
    # should_panic message does not name, so this is caught by wording rather than by behaviour.
    ("ra: non-wrapping offset", "(p as usize).wrapping_sub(w.region.base as usize)",
     "(p as usize) - (w.region.base as usize)"),
    # Using the reservation instead of the mapped length as the origin shifts every page by a constant.
    ("ra: offset from reservation", "w.region.base as usize", "w.region.reservation as usize"),

    # ============================ the bounds contract (`:669`) ===========================
    # Deviation 2 says any p inside the window satisfies page < FIB_UNITS. Inclusive makes index FIB_UNITS
    # legal, which is one past `[AtomicU16; FIB_UNITS]`.
    ("ra: bound inclusive", "            page < FIB_UNITS,", "            page <= FIB_UNITS,"),
    # Assert neutered to a condition that can never fire. Kept syntactically an assert so this is a real
    # mutant rather than a compile failure: an earlier draft rewrote `debug_assert!(` itself and left the
    # closing `);` unbalanced, which scored BAD-MUT for the wrong reason.
    ("ra: bounds assert never fires", "            page < FIB_UNITS,", "            true,"),
    # A clamp instead of an assertion turns the caller bug into a silent wrong-answer in a release build.
    # Measured equivalence *for this sweep*, and labelled as such rather than papered over: the harness runs
    # a debug binary, where the `debug_assert!` immediately above fires first, so the clamped index is never
    # reached and the mutant behaves identically. It is not a gap in the battery; it is a gap in what a
    # debug-profile sweep can see. Running with --release would make the clamp observable, and that is the
    # honest caveat to carry forward rather than a claim that the clamp is unconditionally equivalent.
    ("[equiv] ra: clamp shadowed by assert", "        let first = w.start[page].load(Ordering::Acquire);",
     "        let first = w.start[page.min(FIB_UNITS - 1)].load(Ordering::Acquire);"),

    # ============================== the marker read (`:670`) =============================
    # Measured equivalence, and labelled honestly: no single-threaded test races a publisher, so the
    # acquire's partner (publish_run's release) is never exercised. See the module docstring.
    ("[equiv] ra: marker read relaxed", "w.start[page].load(Ordering::Acquire)",
     "w.start[page].load(Ordering::Relaxed)"),
    ("[equiv] ra: marker read seq_cst", "w.start[page].load(Ordering::Acquire)",
     "w.start[page].load(Ordering::SeqCst)"),

    # ============================== zero / decode (`:671`) ===============================
    # The `first == 0` test is what keeps an unpublished page from aliasing runs[0]. Inverting it returns a
    # run for empty pages and None for real ones.
    ("ra: zero test inverted", "        if first == 0 {", "        if first != 0 {"),
    # Zero test dropped: `first - 1` then underflows the u16 subtraction on an empty page.
    ("ra: zero test dropped", "        if first == 0 {", "        if false {"),
    # `<= 0` is the same as `== 0` for an unsigned, so it is a true equivalence and must survive.
    ("[equiv] ra: zero test as le", "        if first == 0 {", "        if first <= 0 {"),
    # The `- 1` undoes publish_run's `+ 1`. Dropping it returns runs[at+1].
    ("ra: no minus one", "w.runs[usize::from(first) - 1]", "w.runs[usize::from(first)]"),
    # Doubling the bias returns runs[at+2] while still being in range for most pages.
    ("ra: minus two", "w.runs[usize::from(first) - 1]", "w.runs[usize::from(first) - 2]"),
    # Reading the marker as if it were already a run index, i.e. transcribing C++'s `first - 1` where the
    # port's `usize::from(first) - 1` should be, keeps run 0's slot off by one exactly where page 0 matters.
    ("ra: index is the marker", "w.runs[usize::from(first) - 1]", "w.runs[usize::from(first) & 1]"),

    # ================================ the return shape ==================================
    # Returning the window's own run 0 regardless of the marker: still Some, still a *mut Run, never the
    # requested run. Only an identity assertion catches this.
    ("ra: always runs 0", "Some(NonNull::from(&mut w.runs[usize::from(first) - 1]))",
     "Some(NonNull::from(&mut w.runs[0]))"),
    # Some-ness kept, address dropped: returns the wrong run instead of None for an unpublished page.
    # The anchor is the whole `if first == 0 { None }` prefix rather than a bare `None`, because rustfmt
    # (`use_small_heuristics = "Max"`) collapses that if/else onto one line, so no line ever reads just
    # `None`. An earlier draft used the bare form and scored BAD-MUT with zero occurrences.
    ("ra: none becomes zero run", "if first == 0 { None }",
     "if first == 0 { Some(NonNull::from(&mut w.runs[0])) }"),
]


def main():
    orig = open(PATH).read()
    n = sum(1 for l in orig.split("\n") if l == SIG)
    if n != 1:
        print(f"ABORT: expected exactly one line equal to run_at's signature, found {n}")
        return 2
    if method_span(orig.split("\n")) is None:
        print("ABORT: could not locate run_at's closing brace")
        return 2
    if not open(TEST).read().count("ArenaState::run_at"):
        print("ABORT: no run_at calls in the test file, so nothing would be measured")
        return 2

    killed = survived = bad = 0
    rows = []
    for name, old, new, *rest in MUTANTS:
        occ = rest[0] if rest else 0
        line, err = apply_mut(orig, old, new, occ)
        if line is None:
            print(f"BAD-MUT        {name}: {err}")
            write(PATH, orig)
            bad += 1
            continue
        status, detail = classify(run_tests())
        equiv = name.startswith("[equiv]")
        if status == "SURVIVED":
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

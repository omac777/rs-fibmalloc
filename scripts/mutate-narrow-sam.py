#!/usr/bin/env python3
"""Mutation harness for `window_of` / `direct_of` (upstream arena.hpp:668, :678 and 11 more `static_cast` sites).

Why this harness exists
-----------------------
Both helpers are four code lines, and the interesting failure is not a wrong *value* but a wrong *address that
still looks right*. Narrowing by the wrong offset returns a pointer that is non-null, correctly typed, and one
field-read away from nonsense. Only identity assertions (`assert_eq!(derived, from_ref(&*bw.w))`) and dereference
through the derived pointer catch that, so the battery is written that way and this sweep checks it actually bites.

Classification is two-way, matching mutate-run-at-sam.py:

    KILLED-RUNTIME   the tests ran and at least one failed, or the mutant crashed the test process.
    SURVIVED         compiled and passed. A survivor not labelled [equiv] is a real gap.
    BAD-MUT          compile failed, so the edit was not a legal mutant.

A crash counts as a kill, which needs a word of explanation because it is not how `run_at`'s harness scored.
Dropping a null guard makes the very next statement dereference a null pointer, so the whole test binary dies
with a signal and libtest never prints a `test result:` line. Treating that as BAD-MUT would mis-score the most
important mutant in the set - the one where the helper hands back a wild address - as an invalid edit. So the
classifier separates "did not compile" from "ran and died", and reports the mechanism either way.

Coordinates are discovered, not hardcoded, for the reason in docs-sam/fibmalloc-arena-lane-sam.md sections 16
and 17: a pinned [LO, HI] range goes stale the moment a doc comment grows, and then silently lets a mutant edit
prose instead of code, producing a false survivor. Each function is located by the exact text of its signature
line, bounded at its own closing brace, and no mutation is applied to a comment line. The sweep aborts if either
signature is not found exactly once.

Two limits of a native-profile sweep are labelled rather than hidden:

  * Provenance. The whole reason the body is `cast::<u8>().wrapping_sub(..)` and not
    `(region as usize - off) as *const Window` is that the usize form does not carry provenance through. Measured
    rather than assumed: on the native runner both forms give the same address so no test can distinguish them,
    and even plain `cargo miri` only *warns* ("integer-to-pointer cast", then passes). It takes
    `MIRIFLAGS=-Zmiri-strict-provenance` to turn that into an error, and that is the command recorded in the U8
    section header of `arena_test.rs`. So the mutant survives this sweep by construction - it is a measured limit
    of what a native-profile sweep can see, not a gap in the battery.
  * Wrapping versus checked pointer arithmetic. `sub` and `wrapping_sub` agree on every in-bounds input the tests
    construct, so the non-wrapping mutant is equivalent for this battery and survives by design.

The `.cast()` at the end of each body is load-bearing only for typing, and there is no runtime mutant for the
helpers being applied to the wrong kind of region: passing a `Direct` narrowing to `window_of` is caught by the
discriminant assert, and a type-level mix-up does not compile. That is why the assert mutants, not the signature,
are where that bug class is tested.

Usage: python3 scripts/mutate-narrow-sam.py [--all-features]
"""
import re
import subprocess
import sys

EXTRA = sys.argv[1:]  # e.g. --all-features
PATH = "fibmalloc-core/src/arena.rs"
TEST = "fibmalloc-core/src/arena_test.rs"
# The seven U8 tests. All call one of the two helpers, so a mutant is always measured against a real caller.
FILTERS = [
    "arena::arena_test::narrowing",
    "arena::arena_test::window_of",
    "arena::arena_test::direct_of",
    "arena::arena_test::lookup_then_narrow",
]

WINDOW_SIG = "pub unsafe fn window_of(region: *const Region) -> *const Window {"
DIRECT_SIG = "pub unsafe fn direct_of(region: *const Region) -> *const Direct {"


def fn_span(lines, sig):
    """(start, end) indices of a module-level fn's body, signature line through its closing brace.

    The closing brace of a top-level item sits in column 0, which is what distinguishes it from the many indented
    `}` inside the body.
    """
    starts = [i for i, l in enumerate(lines) if l == sig]
    if len(starts) != 1:
        return None
    start = starts[0]
    for i in range(start + 1, len(lines)):
        if lines[i] == "}":
            return start, i
    return None


def is_code(lines, i):
    """True if line i is executable body text, so a mutant cannot be paid for by editing prose."""
    s = lines[i].strip()
    return bool(s) and not s.startswith("//") and not s.startswith("///") and not s.startswith("//!")


def write(path, text):
    open(path, "w").write(text)


def apply_mut(orig, sig, old, new, occ=0):
    """Mutate only inside the named function, only on code lines. Return (line, error)."""
    lines = orig.split("\n")
    span = fn_span(lines, sig)
    if span is None:
        return None, f"could not locate {sig.split('(')[0]!r}'s body"
    lo, hi = span
    hits = [i for i in range(lo, hi + 1) if old in lines[i] and is_code(lines, i)]
    if len(hits) <= occ:
        return None, f"want occurrence {occ} of {old!r} in lines {lo + 1}-{hi + 1}, found {len(hits)}"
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
        return "KILLED-RUNTIME", "test process aborted (null/UB dereference)"
    return "BAD-MUT", "no test result and no compile error parsed"


WIN = "window"
DIR = "direct"
MUTANTS = [
    # ========================== null handling (each body's first statement) ==========================
    # The guard's whole job: a `lookup` result that was never tested must become a null window, not a wild
    # address. Dropping it dereferences null in the assert immediately below, so this is expected to crash the
    # process rather than fail an assertion, and the classifier has to count that as a kill.
    ("wo: null guard dropped", WIN, "    if region.is_null() {", "    if false {"),
    ("do: null guard dropped", DIR, "    if region.is_null() {", "    if false {"),
    # Inverted guard: real regions get null, null gets walked back. Killed by both the round trip and the
    # rejects-a-direct test, since the null path never reaches the discriminant.
    ("wo: null guard inverted", WIN, "    if region.is_null() {", "    if !region.is_null() {"),
    ("do: null guard inverted", DIR, "    if region.is_null() {", "    if !region.is_null() {"),
    # Returning a plausible non-null address instead of null. This is the mutant that distinguishes "null maps to
    # null" from merely "the caller gets something it can test": an `is_null` assertion is exactly the check.
    ("wo: null maps to address 1", WIN, "        return core::ptr::null();", "        return 1usize as *const Window;"),
    ("do: null maps to address 1", DIR, "        return core::ptr::null();", "        return 1usize as *const Direct;"),

    # ============================== the discriminant debug_assert ==============================
    # Neutered, so the helper stops rejecting the other narrowing. Kept syntactically an assert (just `true`)
    # so this is a real mutant, not the BAD-MUT an unbalanced-paren rewrite produced in run_at's first draft.
    ("wo: direct assert neutered", WIN, "        !unsafe { &*region }.direct,", "        true,"),
    ("do: direct assert neutered", DIR, "        unsafe { &*region }.direct,", "        true,"),
    # Polarity flipped: the guards are mirrors and getting one backwards means every correct call panics. This is
    # the single most likely transcription error between the two near-identical bodies.
    ("wo: direct assert inverted", WIN, "        !unsafe { &*region }.direct,", "        unsafe { &*region }.direct,"),
    ("do: direct assert inverted", DIR, "        unsafe { &*region }.direct,", "        !unsafe { &*region }.direct,"),
    # Message text is an API: the two should_panic tests match on it, because a bare "assertion failed" would
    # make a wrong-helper call look like an unrelated internal invariant breaking.
    (
        "wo: assert message generic",
        WIN,
        '        "window_of: region.direct is set, so this is a Direct not a Window"',
        '        "bad region"',
    ),
    (
        "do: assert message generic",
        DIR,
        '        "direct_of: region.direct is clear, so this is a Window not a Direct"',
        '        "bad region"',
    ),

    # ======================================= the offset =======================================
    # Offset 0 is upstream's assumption, correct there because `__fib_window` inherits `__fib_region`. This is
    # the exact bug class the unit exists to prevent, so it must not survive.
    ("wo: offset zero (upstream shape)", WIN, "offset_of!(Window, region)", "0"),
    ("do: offset zero (upstream shape)", DIR, "offset_of!(Direct, region)", "0"),
    # The two offsets swapped: same arithmetic, wrong magnitude. `Direct`'s region is near its base and
    # `Window`'s is nearly 140 KB away, so a swap is a large error in both directions.
    ("wo: uses direct offset", WIN, "offset_of!(Window, region)", "offset_of!(Direct, region)"),
    ("do: uses window offset", DIR, "offset_of!(Direct, region)", "offset_of!(Window, region)"),
    # An unrelated field's offset, i.e. "some real constant that is not the right one". Must die like the others.
    ("wo: offset of wrong field", WIN, "offset_of!(Window, region)", "offset_of!(Region, direct)"),
    # Off by one on the offset: the derived pointer is wrong by a byte, so `assert_eq!` on the base catches what
    # a bounds check never would.
    ("wo: offset off by one", WIN, "offset_of!(Window, region)", "offset_of!(Window, region) + 1"),

    # ============================== direction and scaling ==============================
    # Walking *forward* by the offset instead of back is the sign error, and it lands inside the same
    # allocation for Window (region is near the end) only by luck - the identity assert catches it either way.
    ("wo: adds offset not subtracts", WIN, "region.cast::<u8>().wrapping_sub(", "region.cast::<u8>().wrapping_add("),
    ("do: adds offset not subtracts", DIR, "region.cast::<u8>().wrapping_sub(", "region.cast::<u8>().wrapping_add("),
    # Byte-scaled arithmetic: with a 280-byte element type, `wrapping_sub(n)` moves n * 280 bytes, so a correct
    # formula silently becomes a correct-looking-but-wrong address.
    ("wo: scaled by element size", WIN, "region.cast::<u8>().wrapping_sub(", "region.cast::<Run>().wrapping_sub("),
    ("do: scaled by element size", DIR, "region.cast::<u8>().wrapping_sub(", "region.cast::<Run>().wrapping_sub("),
    # Measured equivalence: sign does not affect the address a subtraction produces, so this cannot change any
    # observable on the native runner. Included so the count of survivors reflects the battery, not an omission.
    ("[equiv] wo: byte cast signed", WIN, "region.cast::<u8>()", "region.cast::<i8>()"),
    # Non-wrapping arithmetic. On every test input the result is in bounds, so it is a real equivalence here; it
    # would only diverge on a fabricated pointer, which is UB to narrow at all and is outside the contract. Needs
    # the explicit `unsafe` block because `sub` is an unsafe method, and `offset_of!` has to be repeated since the
    # whole line is the anchor. An earlier draft changed only `wrapping_sub` to `sub` and scored BAD-MUT with
    # E0133, which is a harness defect rather than a finding about the code.
    (
        "[equiv] wo: wrapping_sub to sub",
        WIN,
        "    region.cast::<u8>().wrapping_sub(offset_of!(Window, region)).cast()",
        "    unsafe { region.cast::<u8>().sub(offset_of!(Window, region)) }.cast()",
    ),

    # ================================ provenance (see docstring) ================================
    # The address-preserving but provenance-losing rewrite. Survives on the native runner, and survives plain
    # `cargo miri` too, which only warns; `MIRIFLAGS=-Zmiri-strict-provenance` is what rejects it. All measured.
    (
        "[equiv] wo: usize round trip (strict-provenance Miri rejects)",
        WIN,
        "    region.cast::<u8>().wrapping_sub(offset_of!(Window, region)).cast()",
        "    (region as usize - offset_of!(Window, region)) as *const Window",
    ),
    (
        "[equiv] do: usize round trip (strict-provenance Miri rejects)",
        DIR,
        "    region.cast::<u8>().wrapping_sub(offset_of!(Direct, region)).cast()",
        "    (region as usize - offset_of!(Direct, region)) as *const Direct",
    ),
]


def main():
    orig = open(PATH).read()
    lines = orig.split("\n")
    for sig in (WINDOW_SIG, DIRECT_SIG):
        n = sum(1 for l in lines if l == sig)
        if n != 1:
            print(f"ABORT: expected exactly one line equal to {sig!r}, found {n}")
            return 2
        if fn_span(lines, sig) is None:
            print(f"ABORT: could not locate the closing brace for {sig.split('(')[0]!r}")
            return 2
    calls = sum(
        open(TEST).read().count(name) for name in ("window_of(", "direct_of(")
    )
    if not calls:
        print("ABORT: no window_of/direct_of calls in the test file, so nothing would be measured")
        return 2

    killed = survived = bad = 0
    rows = []
    for name, which, old, new, *rest in MUTANTS:
        occ = rest[0] if rest else 0
        sig = WINDOW_SIG if which == WIN else DIRECT_SIG
        line, err = apply_mut(orig, sig, old, new, occ)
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

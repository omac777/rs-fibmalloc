#!/usr/bin/env python3
"""Line-range-scoped mutation of arena.rs for `bin` (U5, arena.hpp:597-601).

Same discipline as mutate-take-parked-sam.py: only matches inside [LO, HI] are considered, the changed line is
printed, and classification comes from the libtest summary line rather than the presence of "error:".

`bin`'s body is one expression, `((usize::BITS - size.leading_zeros()) as i32 - 1) as u32`. There is no control
flow to break, so the mutants are sub-expression edits: which bit-count intrinsic, the sign of the subtraction,
the sign of the -1, the width of the intermediate, and what happens at zero.

# Why this harness classifies three ways, which the others do not

`bin` is `pub const fn` and `bin_is_const_callable` uses its result in a `static` array length, a `const`
binding, and an array-type position. A wrong *value* therefore surfaces as a compile error rather than a test
failure, and the naive classifier reads a compile error as BAD-MUT (invalid mutant). Measured on the first
sweep: 12 of 20 mutants were reported invalid that way while actually being caught. This harness separates them,
because "the battery caught it at compile time" and "the mutant is not expressible" are different facts:

    KILLED-RUNTIME   the tests ran and at least one failed.
    KILLED-CONST     compile failed inside the test file: `bin`'s value reached a const-evaluated position and
                     disagreed with a pinned golden. Caught by the battery, just earlier than a test run.
    KILLED-NOTCONST  compile failed in arena.rs because the mutant body cannot run in a `const fn`. This is what
                     `const` buys: it kills spellings (`Ord::max`/`min`, `Option::unwrap_or`, unsigned
                     underflow at zero) that would otherwise be legal and silently different. Not a test gap.
    SURVIVED         compiled and passed. If the name is not [equiv], that is a real gap in the battery.

Every mutant landing in KILLED-CONST or KILLED-NOTCONST is re-run a second time against a test file with the
const oracles neutered (`bin_is_const_callable` rewritten to read values at runtime), so the output also answers
what the first pass cannot: would the *runtime* battery catch this too? Measured on the landed battery: every
mutant is runtime-caught except `bin: drop const` (killed only by the const oracle, which is the point of that
test) and the documented equivalences. So the const oracle is a second independent path, not a substitute for
assertions.

Mutant names marked [equiv] are expected to survive because they compute identical values on this target; the
surviving line is the proof of a claim in the doc comment, and it is kept so a target change flips it to KILLED.
"""
import re
import subprocess
import sys

EXTRA = sys.argv[1:]
PATH = "fibmalloc-core/src/arena.rs"
TEST = "fibmalloc-core/src/arena_test.rs"
FILTERS = ["bin_"]

# Coordinates are discovered, not hardcoded. The first version of this harness pinned a [LO, HI] line range,
# and that broke twice in one session: editing the doc comment shifted the body, and the range's lower bound
# included the in-body comment, so the `u32::BITS` mutant matched prose instead of code and was reported as a
# survivor. Anchoring on the unique text of the signature and the body means a stale coordinate fails loudly
# at startup rather than silently mutating a comment.
SIG = "    pub const fn bin(size: usize) -> u32 {"
BODY = "        ((usize::BITS - size.leading_zeros()) as i32 - 1) as u32"
# The bit_width half of the body on its own, so the equivalence between the spelled-out form and the intrinsic
# can be tested without touching the -1.
BITWIDTH = "(usize::BITS - size.leading_zeros())"


# `bin_is_const_callable` with the const positions turned into runtime reads. Nothing else in the file is
# touched, so this is a minimal probe of "what does the runtime battery alone see".
NEUTER = [
    ("    static POWERS: [u32; 8] = [", "    let powers: [u32; 8] = ["),
    ("    const ZERO: u32 = ArenaState::bin(0);", "    let zero: u32 = ArenaState::bin(0);"),
    ("    assert_eq!(POWERS, [0, 1, 2, 3, 4, 5, 6, 7]);", "    assert_eq!(powers, [0, 1, 2, 3, 4, 5, 6, 7]);"),
    ("    assert_eq!(ZERO, u32::MAX);", "    assert_eq!(zero, u32::MAX);"),
    ("    const _: [u8; ArenaState::bin(1024) as usize + 1] = [0; 11];",
     "    let probe: usize = ArenaState::bin(1024) as usize + 1;\n    assert_eq!(probe, 11);"),
]

MUTANTS = [
    # ================================ bit_width, spelled or intrinsic ================================
    # `usize::bit_width` is the same value as the spelled-out form on every input. This is the mutant that
    # proves deviation 3 is a doc-only cost rather than a behaviour change: it must SURVIVE. Clippy's
    # incompatible_msrv did reject the intrinsic at the old 1.95 pin (const-stable only since 1.97), but the
    # pin is 1.102 now, so the form stands on fidelity to the C++ line and the micron table alone.
    ("[equiv] bin: intrinsic bit_width instead of the identity", BITWIDTH, "size.bit_width()"),
    # The identity written backwards. Not equivalent: 64 - lz is bit_width, lz - 64 is its negation.
    ("bin: leading_zeros minus BITS", BITWIDTH, "(size.leading_zeros() - usize::BITS)"),
    # Dropping the BITS term entirely inverts the whole function: bin becomes -lz - 1.
    ("bin: drop the BITS term", BODY, "        (size.leading_zeros() as i32 - 1) as u32"),
    # 32-bit BITS on a 64-bit target shifts every bin down by 32. `usize::BITS` has type u32, so this stays
    # type-correct and actually tests values rather than dying on a mismatch; anchoring on the whole
    # expression avoids matching the prose mention of BITS elsewhere in the file.
    ("bin: u32::BITS not usize::BITS", BODY, "        ((u32::BITS - size.leading_zeros()) as i32 - 1) as u32"),
    # Adding instead of subtracting the zero-count.
    ("bin: add leading_zeros", BITWIDTH, "(usize::BITS + size.leading_zeros())"),

    # ================================ wrong intrinsic ================================
    # All four bit-count intrinsics are one keystroke apart, and the spelled-out form hides none of them.
    ("bin: count_ones not leading_zeros", "size.leading_zeros()", "size.count_ones()"),
    ("bin: trailing_zeros not leading_zeros", "size.leading_zeros()", "size.trailing_zeros()"),
    ("bin: count_zeros not leading_zeros", "size.leading_zeros()", "size.count_zeros()"),
    # The leading/trailing swap is the classic error and must die at every input except powers of two.

    # ================================ the -1 ================================
    ("bin: drop the -1", BODY, "        (usize::BITS - size.leading_zeros()) as i32 as u32"),
    ("bin: +1 instead of -1", BODY, "        ((usize::BITS - size.leading_zeros()) as i32 + 1) as u32"),
    # Unsigned route to the same number. Equivalent, so it survives; kept because it is the first edit a
    # reviewer reaches for, and because the doc's claim that the *signed* intermediate is what makes zero
    # defined is only meaningful if the unsigned route computes the same thing.
    ("[equiv] bin: u32 wrapping_sub, no signed intermediate", BODY,
     "        (usize::BITS - size.leading_zeros()).wrapping_sub(1)"),
    ("[equiv] bin: saturating_sub on the signed intermediate", BODY,
     "        ((usize::BITS - size.leading_zeros()) as i32).saturating_sub(1) as u32"),
    # Plain u32 subtraction underflows at size = 0 (bit_width(0) is 0). Different behaviour from the C++, so it
    # must die, and it dies at const-eval because bin_is_const_callable evaluates bin(0).
    ("bin: unsigned subtract (underflows at 0)", BODY,
     "        ((usize::BITS - size.leading_zeros()) - 1) as u32"),
    # Widening the intermediate to usize does the same thing one type later.
    ("bin: usize intermediate (underflows at 0)", BODY,
     "        (usize::BITS - size.leading_zeros()) as usize - 1"),

    # ================================ widths ================================
    # Narrowing the argument agrees below 2^32 and is wrong above, so only the full 64-exponent sweep catches
    # it. This is the mutant that justifies bin_exact_powers_of_two_hit_their_own_exponent iterating all 64.
    ("bin: narrow size to u32 first", "size.leading_zeros()", "(size as u32).leading_zeros()"),
    # Narrowing the result to u8 keeps 0..=63 exact and turns the -1 into 255, so only the zero case notices.
    ("bin: narrow result through u8", " as i32 - 1) as u32", " as i32 - 1) as u8 as u32"),
    # Returning usize: right values, wrong type, i.e. the deviation that `unsigned` is 32-bit.
    ("bin: return usize", SIG, "    pub const fn bin(size: usize) -> usize {"),

    # ================================ the zero case (deviation 1) ================================
    ("bin: zero clamps to bin 0", BODY,
     "        if size == 0 { 0 } else { ((usize::BITS - size.leading_zeros()) as i32 - 1) as u32 }"),
    ("bin: zero returns 1", BODY,
     "        if size == 0 { 1 } else { ((usize::BITS - size.leading_zeros()) as i32 - 1) as u32 }"),
    # max(0) changes only zero, leaving every real bin alone, so it is a single-input mutant. It is also not
    # const-callable, because Ord is not a const trait, which is itself a finding worth recording.
    ("bin: clamp the result up to 0", BODY,
     "        ((usize::BITS - size.leading_zeros()) as i32 - 1).max(0) as u32"),
    # min() against the table width would make the out-of-bounds index silently in-bounds. That is exactly the
    # deviation-1 argument: a clamp hides a caller error instead of surfacing it.
    ("bin: clamp to the direct_cache bound", BODY,
     "        ((usize::BITS - size.leading_zeros()) as i32 - 1).min(DIRECT_CACHE_BINS as i32 - 1) as u32"),

    # ================================ the rejected ilog2 spellings ================================
    # ilog2(0) panics where log2_floor(0) is u32::MAX. The doc claims the port deliberately avoids this; these
    # two mutants are the evidence that the claim is testable rather than rhetorical.
    ("bin: ilog2 spelling (panics at 0)", BODY, "        size.ilog2()"),
    ("bin: checked_ilog2 unwrap_or", BODY, "        size.checked_ilog2().unwrap_or(u32::MAX)"),
    # const-callable and MSRV-clean, but wrong at zero (map_or on a None that never comes) - actually
    # checked_ilog2(0) is None so map_or gives u32::MAX, i.e. correct. Kept as an equivalence probe.
    ("bin: checked_ilog2 map_or", BODY, "        size.checked_ilog2().map_or(u32::MAX, |x| x)"),

    # ================================ not a log at all ================================
    # Treating the size as a count of units the way `whole` does, rather than a raw byte count.
    ("bin: divide by FIB_UNIT first", "size.leading_zeros()", "(size / FIB_UNIT).leading_zeros()"),
    # ceil(log2) instead of floor.
    ("bin: ceil instead of floor", BODY,
     "        ((usize::BITS - (size - 1).leading_zeros()) as i32) as u32"),
    # Dropping const is the other half of the const-fn claim, and the only mutant the runtime battery cannot see.
    ("bin: drop const", SIG, "    pub fn bin(size: usize) -> u32 {"),
]


def write(path, text):
    open(path, "w").write(text)


def apply_mut(orig, old, new, occ=0):
    """Return (line, error). Mutations may only land on the signature line or the body line."""
    lines = orig.split("\n")
    hits = [i for i in range(len(lines)) if old in lines[i]]
    allowed = {i for i, l in enumerate(lines) if l == SIG or l == BODY}
    hits = [i for i in hits if i in allowed]
    if len(hits) <= occ:
        return None, f"want occurrence {occ} of {old!r} on bin's signature/body line, found {len(hits)}"
    idx = hits[occ]
    lines[idx] = lines[idx].replace(old, new, 1)
    write(PATH, "\n".join(lines))
    return idx + 1, None


def run_tests():
    r = subprocess.run(
        ["cargo", "test", "-p", "fibmalloc-core", "--lib", *EXTRA, "--", *FILTERS],
        capture_output=True, text=True,
    )
    return r.stdout + r.stderr


def classify(out):
    """One of KILLED-RUNTIME / KILLED-CONST / KILLED-NOTCONST / SURVIVED / NO-OUTPUT, plus a detail."""
    summary = [l for l in out.split("\n") if l.startswith("test result:")]
    if summary:
        if all("ok." in l for l in summary):
            return "SURVIVED", "tests ran, all ok"
        return "KILLED-RUNTIME", f"{out.count(' ... FAILED')} test(s) failed"
    files = set(re.findall(r"--> (?:\S*/)?([\w.-]+\.rs)", out))
    codes = re.findall(r"^(error\[E\d+\][^\n]*)", out, re.M)
    detail = "; ".join(codes[:2]) if codes else "no error code parsed"
    if "arena.rs" in files or "lib.rs" in files:
        return "KILLED-NOTCONST", detail
    if "arena_test.rs" in files:
        return "KILLED-CONST", detail
    return "NO-OUTPUT", detail


def main():
    aorig = open(PATH).read()
    torig = open(TEST).read()
    # Fail before sweeping, not after twenty mutants, if `bin` has moved or changed shape.
    for anchor, label in ((SIG, "signature"), (BODY, "body")):
        n = sum(1 for l in aorig.split("\n") if l == anchor)
        if n != 1:
            print(f"ABORT: expected exactly one line equal to bin's {label}, found {n}: {anchor!r}")
            return 2
    neutered = torig
    for old, new in NEUTER:
        if old not in neutered:
            print(f"ABORT: neuter anchor not found in {TEST}: {old!r}")
            return 2
        neutered = neutered.replace(old, new, 1)

    killed = survived = unknown = 0
    rows = []
    for entry in MUTANTS:
        name, old, new = entry[0], entry[1], entry[2]
        occ = entry[3] if len(entry) > 3 else 0
        line, err = apply_mut(aorig, old, new, occ)
        if line is None:
            print(f"INVALID  {name}: {err}")
            write(PATH, aorig)
            unknown += 1
            continue

        status, detail = classify(run_tests())
        runtime = ""
        if status in ("KILLED-CONST", "KILLED-NOTCONST"):
            write(TEST, neutered)
            rstatus, rdetail = classify(run_tests())
            write(TEST, torig)
            runtime = f" | runtime alone: {rstatus} ({rdetail})"

        equiv = name.startswith("[equiv]")
        if status == "SURVIVED":
            survived += 1
            flag = "expected" if equiv else "GAP"
        elif status.startswith("KILLED"):
            killed += 1
            flag = "UNEXPECTED KILL" if equiv else ""
        else:
            unknown += 1
            flag = "UNCLASSIFIED"
        rows.append((status, name, runtime, flag))
        print(f"{status:15s} {name} (arena.rs:{line}) {detail}{runtime} {flag}".rstrip())
        write(PATH, aorig)

    a_same = open(PATH).read() == aorig
    t_same = open(TEST).read() == torig
    print(f"\nkilled={killed} survived={survived} unclassified={unknown} "
          f"restored={'yes both' if a_same and t_same else 'NO'}")
    print("kill paths:", {s: sum(1 for r in rows if r[0] == s)
                          for s in ("KILLED-RUNTIME", "KILLED-CONST", "KILLED-NOTCONST", "SURVIVED")})
    gaps = [r for r in rows if "GAP" in r[3] or "UNEXPECTED" in r[3] or "UNCLASSIFIED" in r[3]]
    if gaps:
        print("needs attention:")
        for g in gaps:
            print(f"  {g[0]:15s} {g[1]}")
    return 0 if (a_same and t_same and unknown == 0) else 1


sys.exit(main())

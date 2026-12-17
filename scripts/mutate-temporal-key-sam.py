#!/usr/bin/env python3
"""Mutation harness for `ArenaState::temporal_key` (upstream arena.hpp:687-694).

Why this harness exists
----------------------
`temporal_key` dispatches a byte size across three bands into one flat `last_temporal[143]` array. The
interesting failure modes are all boundary errors - a moved `<`/`<=`, a dropped `+ offset`, a wrong table
field - and a boundary error can still return an *in-range* index, so a test that only checks
`key < LAST_TEMPORAL_LEN` would not notice. This file proves the battery in `arena_test.rs` actually
distinguishes the three bands instead of merely surviving them.

Classification is two-way here, unlike scripts/mutate-bin-sam.py. `bin` is `pub const fn` and the test
file feeds it to const-evaluated positions, so a wrong `bin` can abort at compile time, which needs
KILLED-CONST and KILLED-NOTCONST buckets plus a neutered second pass to prove runtime coverage.
`temporal_key` reads two `static` tables, so it cannot be a `const fn` at all (the same limit recorded at
runs.rs:112) and no test of it can reach const evaluation. Every kill is therefore a runtime kill, and a
compile failure means the mutant is genuinely invalid rather than killed early. So:

    KILLED-RUNTIME   the tests ran and at least one failed.
    SURVIVED         compiled and passed. A survivor not labelled [equiv] is a real gap.
    BAD-MUT          compile failed, so the edit was not a legal mutant. Counted, and expected to be 0:
                     every mutant below is written to type-check.

Coordinates are discovered, not hardcoded. mutate-whole-sam.py pins a [LO, HI] line range and that range
silently goes stale the moment `whole`'s doc comment grows, which is the bug class recorded in
docs-sam/fibmalloc-arena-lane-sam.md: a stale range can let a mutant "modify a comment" and report a false
survivor. This harness instead finds `temporal_key` by the exact text of its signature line, takes the
method body up to its closing brace, and refuses to apply a mutation to any line that is a comment. The
startup check aborts the whole sweep if the signature is not found exactly once.

Equivalence labels
------------------
Names prefixed `[equiv]` compute identical values on *this* profile, because FIB_DIAGNOSTIC is 0
(config.rs:120) or because the guard they weaken is never the discriminator. They are kept rather than
deleted: the surviving line is the measured proof of a claim made in the doc comment, and if a future
profile sets a non-zero diagnostic reserve the label flips to a real gap and says so.

Usage: python3 scripts/mutate-temporal-key-sam.py [--all-features]

Measured result on this profile: 26 mutants, `killed=22 survived=4 bad=0 restored=yes`, exit 0. All four
survivors carry the `[equiv]` label and none is an unlabelled gap. Two edits initially scored BAD-MUT and
were fixed rather than deleted, which is worth recording because both are general harness bug classes:

- the floor-for-ceiling mutant replaced `div_ceil(FIB_UNIT)]` with `/ FIB_UNIT]`, which dropped the leading
  dot and produced the syntax error `./ FIB_UNIT]`. It looked like an invalid mutant but was a malformed
  edit; the corrected string kills. A short anchor that straddles a token boundary is the trap.
- the wrong-field mutant read `.tier`, but `ClassEntry` has only `cls` and `magazine` (runs.rs:93-98), so it
  was not a mutant at all. Replaced by `.magazine` plus a unit-granularity bucket index, both of which kill.
"""
import re
import subprocess
import sys

EXTRA = sys.argv[1:]  # e.g. --all-features, to sweep the diagnostic/hot shape too
PATH = "fibmalloc-core/src/arena.rs"
TEST = "fibmalloc-core/src/arena_test.rs"
FILTERS = ["temporal_key"]

SIG = "    pub fn temporal_key(&self, n: usize) -> u32 {"


def method_span(lines):
    """(start, end) indices of temporal_key's body, signature line through closing brace."""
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
    """Mutate only inside temporal_key, only on code lines. Return (line, error)."""
    lines = orig.split("\n")
    span = method_span(lines)
    if span is None:
        return None, "could not locate temporal_key's body"
    lo, hi = span
    hits = [
        i
        for i in range(lo, hi + 1)
        if old in lines[i] and is_code(lines, i)
    ]
    if len(hits) <= occ:
        return None, f"want occurrence {occ} of {old!r} in temporal_key lines {lo + 1}-{hi + 1}, found {len(hits)}"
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
    """One of KILLED-RUNTIME / SURVIVED / BAD-MUT / NO-OUTPUT, plus a detail."""
    summary = [l for l in out.split("\n") if l.startswith("test result:")]
    if summary:
        if all("ok." in l for l in summary):
            return "SURVIVED", "tests ran, all ok"
        return "KILLED-RUNTIME", f"{out.count(' ... FAILED')} test(s) failed"
    codes = re.findall(r"^(error\[E\d+\][^\n]*)", out, re.M)
    detail = "; ".join(codes[:2]) if codes else "no error code parsed"
    return "BAD-MUT", detail


MUTANTS = [
    # ============================ band split: n < FIB_UNIT ==============================
    # :689 inclusive instead of strict. `n == FIB_UNIT` then takes the class arm, where the C++ and the
    # table intend the rank arm. temporal_key_band_edges_are_exact names this exact neighbour.
    ("tk: unit test inclusive", "        if n < FIB_UNIT {", "        if n <= FIB_UNIT {"),
    # Off by one in the other direction: one unit short of the boundary joins the rank band early.
    ("tk: unit test one short", "        if n < FIB_UNIT {", "        if n < FIB_UNIT - 1 {"),
    # Band test dropped entirely, so every size reads the class table. Large n runs off the 128-entry table.
    ("tk: no class band", "        if n < FIB_UNIT {", "        if false {"),
    # Bands inverted: small sizes take the rank arm and a size at or above the unit reads the class table,
    # where (n - 1) / 32 runs past its 128 entries. Distinct from `no class band`, which never reads it.
    ("tk: bands swapped", "        if n < FIB_UNIT {", "        if n >= FIB_UNIT {"),

    # =========================== class arm: index and field =============================
    # `(n - 1) / 32` is the bucket for a 1-based byte count. `n / 32` shifts every bucket by one, so
    # n = 32 asks for class 2 rather than class 1.
    ("tk: bucket index off by one", "CLASSES_BY_SIZE[(n - 1) / 32].cls", "CLASSES_BY_SIZE[n / 32].cls"),
    # Same value on this profile for the bucket boundaries that are powers of two, but not for n = 33..64,
    # which is why it kills: kept here as the inverse proof of the `- 1`.
    ("tk: no minus one at n=32 boundary", "CLASSES_BY_SIZE[(n - 1) / 32].cls",
     "CLASSES_BY_SIZE[(n + 31) / 32].cls"),
    # `magazine` is a different field of the same entry (25 buckets, not 129) and would collapse classes that
    # share a capacity. `ClassEntry` has exactly these two fields (runs.rs:93-98), so a third field name is a
    # compile error rather than a mutant; an earlier revision of this list had one and scored BAD-MUT.
    ("tk: class field is magazine", "CLASSES_BY_SIZE[(n - 1) / 32].cls",
     "CLASSES_BY_SIZE[(n - 1) / 32].magazine"),
    # The bucket granularity is 32 bytes, not one unit. Indexing by units collapses the whole class band to
    # bucket 0, so every small size reports class 1.
    ("tk: class bucket uses unit size", "CLASSES_BY_SIZE[(n - 1) / 32].cls",
     "CLASSES_BY_SIZE[(n - 1) / FIB_UNIT].cls"),
    # A linear bucket count instead of the table: 544 would say 17, the table says 18.
    ("tk: linear bucket not table lookup", "u32::from(crate::runs::CLASSES_BY_SIZE[(n - 1) / 32].cls)",
     "((n + 31) / 32) as u32"),

    # ============================ rank arm: the guard's bound ===========================
    # :692 exclusive instead of inclusive. The size `direct_limit - diagnostic` itself moves to the spare
    # arm, so a rank-142 key appears where 138 is correct. temporal_key_band_edges_are_exact pins it.
    ("tk: limit test exclusive", "} else if n <= crate::config::FIB_DIRECT_LIMIT - crate::config::FIB_DIAGNOSTIC {",
     "} else if n < crate::config::FIB_DIRECT_LIMIT - crate::config::FIB_DIAGNOSTIC {"),
    # Limit widened past the table: the index can pass RANKS's 512 entries. This is the mutant the
    # no-extra-clamp argument (deviation 2) exists to be about, so it has to die.
    ("tk: limit guard too wide", "} else if n <= crate::config::FIB_DIRECT_LIMIT - crate::config::FIB_DIAGNOSTIC {",
     "} else if n <= usize::MAX / 2 {"),
    # Guard removed: oversize requests index RANKS past the table instead of taking the spare arm.
    ("tk: no spare arm", "} else if n <= crate::config::FIB_DIRECT_LIMIT - crate::config::FIB_DIAGNOSTIC {",
     "} else if true {"),
    # Measured equivalence. FIB_DIAGNOSTIC is 0 here, so subtracting it or adding it are the same bound.
    # Flips to KILLED-RUNTIME on a profile where the diagnostic reserve is non-zero, which is the whole
    # reason the label is on this line rather than the mutant being deleted.
    ("[equiv] tk: limit adds diagnostic", "} else if n <= crate::config::FIB_DIRECT_LIMIT - crate::config::FIB_DIAGNOSTIC {",
     "} else if n <= crate::config::FIB_DIRECT_LIMIT + crate::config::FIB_DIAGNOSTIC {"),

    # ============================= rank arm: the table read =============================
    # div_ceil is the ceiling in `__fib_ranks.entries[(n + d + u - 1) / u]`. A floor moves every
    # non-multiple of the unit down one rank.
    ("tk: rank index floors", "RANKS[(n + crate::config::FIB_DIAGNOSTIC).div_ceil(FIB_UNIT)]",
     "RANKS[(n + crate::config::FIB_DIAGNOSTIC) / FIB_UNIT]"),
    # Rank read from the sizes table instead of the ranks table: same length problem, different values.
    ("tk: rank from sizes not ranks", "crate::topology::RANKS[(n + crate::config::FIB_DIAGNOSTIC).div_ceil(FIB_UNIT)]",
     "crate::topology::TOPOLOGY.sizes[(n + crate::config::FIB_DIAGNOSTIC).div_ceil(FIB_UNIT)]"),
    # The diagnostic offset inside the index. Equivalent while FIB_DIAGNOSTIC is 0.
    ("[equiv] tk: rank index ignores diagnostic", "crate::topology::RANKS[(n + crate::config::FIB_DIAGNOSTIC).div_ceil(FIB_UNIT)]",
     "crate::topology::RANKS[n.div_ceil(FIB_UNIT)]"),
    # Deviation 2's argument is that this index can never need a clamp. Add the clamp anyway: it is a
    # tautology on every size the guard admits, so it must survive, and that survivor is the proof.
    ("[equiv] tk: dead min clamp on rank index", "crate::topology::RANKS[(n + crate::config::FIB_DIAGNOSTIC).div_ceil(FIB_UNIT)]",
     "crate::topology::RANKS[(n + crate::config::FIB_DIAGNOSTIC).div_ceil(FIB_UNIT).min(crate::config::FIB_UNITS)]"),

    # ============================== the offset arithmetic ===============================
    # Dropping the `+ __fib_classes` offset overlaps the rank band onto the class band, which is exactly
    # what temporal_key_bands_are_disjoint's per-index collision check measures.
    ("tk: rank arm has no classes offset", "(FIB_CLASSES + usize::from(rank)) as u32",
     "usize::from(rank) as u32"),
    ("tk: classes offset is one too big", "(FIB_CLASSES + usize::from(rank)) as u32",
     "(FIB_CLASSES + usize::from(rank) + 1) as u32"),
    # Rank instead of the class count as the offset: a one-element shift of the whole band.
    ("tk: offset is RANK_COUNT not FIB_CLASSES", "(FIB_CLASSES + usize::from(rank)) as u32",
     "(RANK_COUNT + usize::from(rank)) as u32"),

    # ================================= the spare arm ====================================
    # The spare must be `FIB_CLASSES + RANK_COUNT`, which is LAST_TEMPORAL_LEN - 1. One short collides with
    # the rank band's unreachable rank 13; one long indexes past the array.
    ("tk: spare is one short", "(FIB_CLASSES + RANK_COUNT) as u32", "(FIB_CLASSES + RANK_COUNT - 1) as u32"),
    ("tk: spare is one past the array", "(FIB_CLASSES + RANK_COUNT) as u32", "(LAST_TEMPORAL_LEN) as u32"),
    # The spare arm reads the table instead of returning the constant, so it varies with n.
    ("tk: spare recomputes from rank", "(FIB_CLASSES + RANK_COUNT) as u32",
     "(FIB_CLASSES + usize::from(crate::topology::RANKS[FIB_UNITS])) as u32"),

    # ============================== the zero contract ===================================
    # Deviation 1 is a contract, not a value. Removing the assert leaves temporal_key(0) to wrap and then
    # panic on the index, which is the wrong mechanism and loses the caller's name from the message.
    ("tk: drop the zero debug_assert", '        debug_assert!(n != 0, "temporal_key(0): the caller must reject an empty request first");',
     "        let _ = n;"),
    # Condition inverted: rejects every legal small size and accepts zero.
    ("tk: zero assert inverted", "debug_assert!(n != 0,", "debug_assert!(n == 0 && n != 0,"),
    # Deviation 1's guard is only a contract, so it carries no value of its own: rewriting `(n - 1)` as
    # `n.wrapping_sub(1)` changes nothing observable. The debug_assert already fires first for n = 0, and
    # for every other n the subtract cannot overflow. Kept as the inverse proof that the assert, not the
    # arithmetic, is what defines temporal_key(0).
    ("[equiv] tk: wrapping class index", "CLASSES_BY_SIZE[(n - 1) / 32].cls",
     "CLASSES_BY_SIZE[(n.wrapping_sub(1)) / 32].cls"),
]


def main():
    orig = open(PATH).read()
    if sum(1 for l in orig.split("\n") if l == SIG) != 1:
        print(f"ABORT: expected exactly one line equal to temporal_key's signature, found "
              f"{sum(1 for l in orig.split(chr(10)) if l == SIG)}")
        return 2
    if method_span(orig.split("\n")) is None:
        print("ABORT: could not locate temporal_key's closing brace")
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

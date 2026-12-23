#!/usr/bin/env python3
"""Generate `fibmalloc-sam-tools/src/mutate_rounds.rs` from the retired `scripts/mutate-*.py` harnesses.

Why generated rather than hand-copied: twelve harnesses hold 332 mutants, and each anchor is a whitespace-exact
substring of `arena.rs`. One mistyped space turns a mutant into one that matches nothing, which is precisely the
defect every one of those scripts was written to prevent, since a stale anchor does not fail loudly, it edits
prose and reports a false survivor. So the anchors are read out of the scripts with `ast` and emitted verbatim,
and each script's pinned `[LO, HI]` range is re-resolved right now into the signature line the Rust engine
discovers at run time.

The generator does not just transcribe. For every mutant it applies the same scope and anchor test the Rust
engine applies (unique signature, brace-balanced body, code-line only, occurrence index) and aborts on the first
mismatch. That is what makes the emitted catalogue mean "332 mutants are applicable against today's source"
rather than "332 entries were copied out of Python".

Read the report it prints, not the ~2500 lines it writes.
"""

import ast
import subprocess
import pathlib
import re
import sys

REPO = pathlib.Path(__file__).resolve().parent.parent
SCRIPTS = REPO / "scripts"
PROBES = REPO / "probes-sam"
ARENA = REPO / "fibmalloc-core/src/arena.rs"
TEST = REPO / "fibmalloc-core/src/arena_test.rs"
# The catalogue moved to the sibling tools crate when the Phase 4 tooling was split out of the library, and
# this script's `OUT` was not retargeted with it. It named `fibmalloc-core/src/tools/mutate_rounds.rs`, a path
# that does not exist, so the regeneration two places told the reader to run raised FileNotFoundError at the
# final write, after all the reading and verification had already succeeded. `REPO` is this script's parent's
# parent (rs-fibmalloc), so the live catalogue is one level further out, in the sibling crate.
TOOLS = REPO.parent / "fibmalloc-sam-tools"
OUT = TOOLS / "src/mutate_rounds.rs"

if not OUT.parent.is_dir():
    # Fail before the ~15s of scanning rather than after it, and say which of the two layouts was expected,
    # because a renamed sibling is otherwise indistinguishable from a missing one.
    sys.exit(
        f"FAIL: no catalogue directory at {OUT.parent}. This script assumes the workspace layout "
        f"rs-fibmalloc-wrkspc/{{rs-fibmalloc,fibmalloc-sam-tools}}; set up from {REPO} or pass --out."
    )

ARENA_REL = "fibmalloc-core/src/arena.rs"
TEST_REL = "fibmalloc-core/src/arena_test.rs"

arena_text = ""
arena_lines = []
test_text = ""
test_lines = []
TEXTS = {}

# The retired harnesses replace a statement with a comment reading `// mutated: ...` (23 distinct spellings across
# the twelve scripts, all sharing that prefix), and they rewrite `arena.rs` in place between mutants rather than in
# a scratch copy. So a sweep in any lane is visible here as those markers, and resolving anchors against a body
# that is deliberately wrong would encode a mutation as the catalogue's anchor. Rather than fail on a collision,
# the loader waits for a quiet window: no marker, and identical bytes across two reads a half-second apart. It
# gives up loudly after a deadline, because a generator that silently waits forever looks like a hung build.
MUTATED_MARK = "// mutated:"
QUIET_WAIT_SECONDS = 900


def load_sources(wait=QUIET_WAIT_SECONDS):
    """Fill the module's source globals from a stable, unmutated tree, or abort with the reason."""
    import time

    global arena_text, arena_lines, test_text, test_lines, TEXTS
    deadline = time.time() + wait
    last_reason = ""
    while True:
        try:
            a = ARENA.read_bytes()
            t = TEST.read_bytes()
            time.sleep(0.5)
            a2 = ARENA.read_bytes()
            t2 = TEST.read_bytes()
        except OSError as e:
            sys.exit(f"FAIL: cannot read the sources to catalogue them: {e}")
        if a != a2 or t != t2:
            last_reason = "bytes moved between two reads, so another lane is editing"
        else:
            try:
                astr, tstr = a.decode(), t.decode()
            except UnicodeDecodeError:
                # A read can land between a truncation and a rewrite by a sweep writing in place.
                last_reason = "a source read as invalid UTF-8, i.e. caught mid-write"
            else:
                if MUTATED_MARK in astr:
                    last_reason = (
                        f"arena.rs contains {MUTATED_MARK!r}, so a mutation sweep is mid-flight"
                    )
                elif MUTATED_MARK in tstr:
                    last_reason = f"arena_test.rs contains {MUTATED_MARK!r}"
                else:
                    arena_text = astr
                    arena_lines = astr.split("\n")
                    test_text = tstr
                    test_lines = tstr.split("\n")
                    TEXTS = {"arena": (arena_text, arena_lines), "test": (test_text, test_lines)}
                    return last_reason
        if time.time() >= deadline:
            sys.exit(
                f"FAIL: no quiet window after {wait}s ({last_reason}). The generator needs the tree to be "
                "unmutated and not being edited. Let the other sweep finish, or take a lease with "
                "scripts/locks-sam.sh lease before running a sweep of your own."
            )
        time.sleep(2.0)


# ---------------------------------------------------------------------------
# the checks, mirroring fibmalloc-core/src/tools/mutate.rs
# ---------------------------------------------------------------------------


def is_code(line):
    """Same rule as `is_code_line`: a mutant may not be paid for by editing prose."""
    s = line.strip()
    return bool(s) and not s.startswith("//") and not s.startswith("/*")


def strip_quoted(l):
    """Drop comment tails and quoted runs, so a brace inside a string cannot balance a real one."""
    out = []
    q = None
    i = 0
    while i < len(l):
        ch = l[i]
        if q:
            if ch == "\\":
                i += 2
                continue
            if ch == q:
                q = None
            i += 1
            continue
        if ch == "/" and i + 1 < len(l) and l[i + 1] == "/":
            break
        if ch == "#":
            break  # a shebang or attribute byte-string is not a brace source in this file
        if ch in "\"'":
            q = ch
            i += 1
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def block_close(lines, start):
    """0-based line holding the brace that closes the block opened on line `start`."""
    depth = 0
    for i in range(start, len(lines)):
        for ch in strip_quoted(lines[i]):
            if ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
                if depth == 0:
                    return i
    sys.exit(f"FAIL: unterminated block starting at line {start + 1}")


def find_sig(sig, key="arena"):
    """0-based index of the unique line equal to `sig` once trimmed, mirroring `fn_span`."""
    _, lines = TEXTS[key]
    want = sig.strip()
    hits = [i for i, l in enumerate(lines) if l.strip() == want]
    if len(hits) != 1:
        sys.exit(f"FAIL: signature {want!r} matched {len(hits)} lines {hits}")
    return hits[0]


def sig_text(sig, key="arena"):
    """The signature as it reads in the file right now, so the emitted Rust anchors on current text."""
    _, lines = TEXTS[key]
    return lines[find_sig(sig, key)].strip()


def fn_sig(name, key="arena"):
    """The unique signature line defining `name`, used to replace a retired pinned line range by its anchor."""
    _, lines = TEXTS[key]
    hits = [
        l.strip()
        for l in lines
        if re.match(
            r"^\s*(pub(\((crate|super)\))?\s+)?(const\s+)?(unsafe\s+)?fn\s+%s\s*[<(]" % re.escape(name), l
        )
    ]
    if len(hits) != 1:
        sys.exit(f"FAIL: {name} has {len(hits)} signature lines in {key}: {hits}")
    return hits[0]


def scope(sig, until=None, key="arena"):
    """0-based inclusive (first, last) line range of a scope, both ends found by signature."""
    a = find_sig(sig, key)
    b = a if until is None else find_sig(until, key)
    _, lines = TEXTS[key]
    return (a, block_close(lines, b))


def span_bytes(text, lines, offs, lo, hi):
    """The byte window of a scope, up to and including the closing brace's line, as `apply_in_span` computes it."""
    return offs[lo], (offs[hi + 1] if hi + 1 < len(offs) else len(text))


def hits_like_engine(text, lines, offs, lo, hi, old, key):
    """Byte offsets and line numbers where `old` is applicable, using the engine's rule verbatim.

    Single-line anchors are substrings of one code line (so a line holding the token twice counts once, which
    is what every scripted harness did). Multi-line anchors are byte splices whose start is a line boundary,
    whose first line is code, and which cannot run past the scope's closing-brace line.
    """
    win_start, win_end = span_bytes(text, lines, offs, lo, hi)
    starts = {offs[i]: i for i in range(lo, hi + 1)}
    hits = []
    if "\n" in old:
        from_ = win_start
        while True:
            rel = text.find(old, from_, win_end)
            if rel < 0:
                break
            at = rel
            from_ = at + 1
            ln = starts.get(at)
            if ln is None or not is_code(lines[ln]):
                continue
            if at + len(old) > win_end:
                continue
            hits.append((at, ln))
    else:
        for i in range(lo, hi + 1):
            if not is_code(lines[i]):
                continue
            rel = lines[i].find(old)
            if rel >= 0:
                hits.append((offs[i] + rel, i))
    return hits


def fit_anchor(text, lines, offs, lo, hi, old, new, key):
    """Shrink a block anchor to its in-scope core, or return None if that cannot be done faithfully.

    The U3a probe matched raw substrings over the whole file, so M21's anchor reads `...true }` plus the next
    blank line and the first words of `park`'s doc comment, purely to make the match unique. A scoped engine may
    not touch bytes outside its scope, so the overhang is trimmed. Trimming is faithful only when the removed
    bytes are identical in `old` and `new`, since then the splice leaves them in the file untouched, and the
    result is checked by re-deriving the whole edited file both ways. Candidates are tried a whole line at a time
    (a partial line would leave a stranded fragment) and smallest-first, so an anchor stays as long as it can.
    """
    ref_at = text.find(old)
    if ref_at < 0:
        return None
    ref = text[:ref_at] + new + text[ref_at + len(old) :]
    if old == new:
        return None
    o_lines = old.split("\n")
    n_lines = new.split("\n")
    if len(o_lines) != len(n_lines):
        return None  # a block anchor that changes line count cannot be trimmed line-wise and stay equal
    for drop in range(1, len(o_lines)):
        for head in range(drop + 1):
            tail = drop - head
            if o_lines[:head] != n_lines[:head]:
                continue
            if tail and o_lines[len(o_lines) - tail :] != n_lines[len(n_lines) - tail :]:
                continue
            o = "\n".join(o_lines[head : len(o_lines) - tail])
            n = "\n".join(n_lines[head : len(n_lines) - tail])
            for at, _ in hits_like_engine(text, lines, offs, lo, hi, o, key):
                if text[:at] + n + text[at + len(o) :] == ref:
                    return o, n
    return None


def in_scope(old, new, lo, hi, occ, key="arena", who=""):
    """The engine's applicability test, run here so a stale anchor fails at generation time.

    Returns (1-based line, hit count, (old, new) to emit). The emitted pair differs from the script's pair only
    through `fit_anchor`, which is proved behaviour-preserving before it is used.
    """
    text, lines = TEXTS[key]
    offs = line_offsets(text)
    hits = hits_like_engine(text, lines, offs, lo, hi, old, key)
    out_old, out_new = old, new
    if not hits and "\n" in old:
        fit = fit_anchor(text, lines, offs, lo, hi, old, new, key)
        if fit:
            out_old, out_new = fit
            hits = hits_like_engine(text, lines, offs, lo, hi, out_old, key)
    if not hits:
        sys.exit(
            f"FAIL: {who}: anchor {old[:80]!r} not applicable on a code line within lines {lo + 1}-{hi + 1} "
            f"of {key}"
        )
    if len(hits) <= occ:
        sys.exit(
            f"FAIL: {who}: occurrence {occ} of {old[:80]!r} absent from lines {lo + 1}-{hi + 1} of {key}; "
            f"found {len(hits)} at {[h + 1 for _, h in hits]}"
        )
    return hits[occ][1] + 1, len(hits), (out_old, out_new)


def line_offsets(text):
    """Byte offset at which each line starts, mirroring the engine's `line_offsets_ref`."""
    offs = [0]
    for i, b in enumerate(text):
        if b == "\n":
            offs.append(i + 1)
    return offs


def rust_str(s):
    """Emit a Rust string literal. Raw form for multi-line anchors, so the indentation stays readable.

    The delimiter is exactly three hashes by owner directive (23 Dec 2026): `r###" ... "###`, never `r"` or
    `r#"`. Three is also what the catalogue's own anchors need, because the embedded Rust snippets carry `r"`
    and `r#"` inside their text. A snippet that contained a three-hash closer would need more, which is why the
    collision loop is kept rather than a bare constant.
    """
    if "\n" in s:
        hashes = "###"
        while f'"{hashes}' in s or f"{hashes}|" in s:
            hashes += "#"
        return f"r{hashes}\"{s}\"{hashes}"
    return '"%s"' % s.replace("\\", "\\\\").replace('"', '\\"')


# ---------------------------------------------------------------------------
# reading a harness
# ---------------------------------------------------------------------------


def read_script(path):
    """Module-level literals of a harness, plus its MUTANTS list with names resolved to their values."""
    tree = ast.parse(path.read_text())
    consts = {}
    for n in tree.body:
        if isinstance(n, ast.Assign) and len(n.targets) == 1 and isinstance(n.targets[0], ast.Name):
            try:
                consts[n.targets[0].id] = ast.literal_eval(n.value)
            except Exception:
                pass

    def ev(node):
        if isinstance(node, ast.Constant):
            return node.value
        if isinstance(node, ast.Name):
            if node.id in consts:
                return consts[node.id]
            sys.exit(f"FAIL: {path.name} references non-literal {node.id}")
        sys.exit(f"FAIL: {path.name} anchor is a computed expression: {ast.unparse(node)[:60]}")

    for n in tree.body:
        if isinstance(n, ast.Assign) and any(isinstance(x, ast.Name) and x.id == "MUTANTS" for x in n.targets):
            return consts, [tuple(ev(s) for s in e.elts) for e in n.value.elts]
    sys.exit(f"FAIL: {path.name} has no MUTANTS list")


LABEL = re.compile(r"^\[(equiv|compile)\]\s*")


def parse_name(name):
    """Split the retired scripts' `[label] prefix: description` convention into parts."""
    equiv = compile_ = False
    clean = name
    while True:
        m = LABEL.match(clean)
        if not m:
            break
        equiv |= m.group(1) == "equiv"
        compile_ |= m.group(1) == "compile"
        clean = clean[m.end():]
    return clean.strip(), equiv, compile_


def prefix_of(name):
    """The scope a retired name claims: `ex: ...` and `[compile] ex: ...` both claim `ex`."""
    return parse_name(name)[0].split(":")[0].strip()


# ---------------------------------------------------------------------------
# rounds
# ---------------------------------------------------------------------------

# Sources are read here, not at import, because the round definitions below resolve against them as soon as this
# module runs. `load_sources` blocks until the tree is quiet, so an import during another lane's sweep waits
# rather than emitting a catalogue of mutant anchors.
load_sources()

ROUNDS = []
REPORT = []


def T(key, sig, until=None, file="arena"):
    return dict(key=key, sig=sig, until=until, file=file)


def add_round(
    name,
    script,
    filters,
    classify,
    targets,
    entries,
    expect,
    neuter=None,
    note="",
    shape="name-old-new-occ",
):
    """Verify every mutant against current source, then record the round.

    `entries` is `[(tuple, target_key)]`. The target key comes from wherever that particular script chose to
    write the scope, and the shapes differ: most used `(name, old, new[, occ])`, `narrow` put the scope in
    element 1, and the U3a probe used `(id, fn, desc, old, new)`. `shape` says which, so the mapping is stated
    next to the round it describes instead of being guessed from the data.
    """
    if len(entries) != expect:
        sys.exit(f"FAIL: round {name}: read {len(entries)} mutants, expected {expect}")
    rows = []
    for tup, key in entries:
        if len(tup) < 3:
            sys.exit(f"FAIL: round {name}: {len(tup)}-element mutant tuple {tup!r}")
        if shape == "id-fn-desc-old-new":
            raw = f"{tup[0]}: {tup[2]}"
            old, new, occ = tup[3], tup[4], 0
        elif shape == "name-scope-old-new":
            raw, old, new, occ = tup[0], tup[2], tup[3], 0
        else:
            raw = tup[0]
            old, new = tup[1], tup[2]
            occ = tup[3] if len(tup) > 3 else 0
        if not isinstance(old, str) or not isinstance(new, str) or not isinstance(occ, int):
            sys.exit(f"FAIL: round {name}: bad element types in {tup!r}")
        if not isinstance(raw, str):
            sys.exit(f"FAIL: round {name}: non-string name in {tup!r}")
        clean, equiv, compile_ = parse_name(raw)
        t = next((x for x in targets if x["key"] == key), None)
        if t is None:
            sys.exit(f"FAIL: round {name}: mutant {raw!r} names unknown target {key!r}")
        lo, hi = scope(t["sig"], t.get("until"), t["file"])
        line, nhits, (out_old, out_new) = in_scope(old, new, lo, hi, occ, t["file"], f"{name}:{raw}")
        rows.append(
            dict(
                name=clean,
                raw=raw,
                target=key,
                old=out_old,
                new=out_new,
                occ=occ,
                equiv=equiv,
                compile=compile_,
                line=line,
                hits=nhits,
                trimmed=(out_old, out_new) != (old, new),
            )
        )
    ROUNDS.append(
        dict(
            name=name,
            script=script,
            filters=filters,
            classify=classify,
            targets=targets,
            mutants=rows,
            neuter=neuter,
            note=note,
        )
    )
    REPORT.append(
        dict(
            name=name,
            n=len(rows),
            equiv=sum(1 for r in rows if r["equiv"]),
            compile=sum(1 for r in rows if r["compile"]),
            ambiguous=sum(1 for r in rows if r["hits"] > 1 and r["occ"] == 0),
            trimmed=sum(1 for r in rows if r["trimmed"]),
            filters=" ".join(filters) or "(whole battery)",
        )
    )


CLASSIFY = {
    "Runtime": "Classify::Runtime",
    "WithCompile": "Classify::WithCompile",
    "ConstAware": "Classify::ConstAware",
}


# ---- rounds that already anchored on a signature ----

bc, bm = read_script(SCRIPTS / "mutate-bin-sam.py")
add_round(
    "bin",
    "mutate-bin-sam.py",
    bc["FILTERS"],
    "ConstAware",
    [T("bin", bc["SIG"])],
    [(m, "bin") for m in bm],
    27,
    neuter=dict(file="test", edits=bc["NEUTER"]),
    note="the only const fn round. KILLED-CONST means the test file's const positions caught it; KILLED-NOTCONST "
    "means the body stopped being const-callable, which is a different claim about a different mechanism. The "
    "confirming pass rewrites those const positions as runtime reads to ask whether the runtime battery would "
    "also have caught it, which the first pass cannot answer.",
)

ec, em = read_script(SCRIPTS / "mutate-extent-sam.py")
add_round(
    "extent",
    "mutate-extent-sam.py",
    ec["FILTERS"],
    "WithCompile",
    [T("ex", ec["SIGS"]["ex"]), T("rs", ec["SIGS"]["rs"])],
    [(m, prefix_of(m[0])) for m in em],
    52,
    note="two scopes because `run_at_shared` is a deliberate copy of `run_at`'s body; splitting them is what makes "
    "the copy's shared-window branch sweepable rather than shadowed. The two `[compile]` rows say that narrowing "
    "with the wrong helper does not typecheck, which is a finding about the design and so stays visible instead "
    "of being filed as an invalid edit.",
)

nc, nmm = read_script(SCRIPTS / "mutate-narrow-sam.py")
add_round(
    "narrow",
    "mutate-narrow-sam.py",
    nc["FILTERS"],
    "WithCompile",
    [T("wo", nc["WINDOW_SIG"]), T("do", nc["DIRECT_SIG"])],
    [(m, {"window": "wo", "direct": "do"}[m[1]]) for m in nmm],
    26,
    shape="name-scope-old-new",
    note="the script carried its scope as a second tuple element (`WIN`/`DIR`) rather than in the name, so the "
    "mapping is spelled out here. Its header records a pinned range producing false survivors twice in one "
    "session, which is why both bodies are found by signature.",
)

rc, rmm = read_script(SCRIPTS / "mutate-run-at-sam.py")
add_round(
    "run_at",
    "mutate-run-at-sam.py",
    rc["FILTERS"],
    "Runtime",
    [T("ra", rc["SIG"])],
    [(m, "ra") for m in rmm],
    18,
    note="module-anchored filter, because a test that merely names run_at in a message would otherwise stand in "
    "for one that calls it.",
)

tc, tmm = read_script(SCRIPTS / "mutate-temporal-key-sam.py")
add_round(
    "temporal_key",
    "mutate-temporal-key-sam.py",
    tc["FILTERS"],
    "Runtime",
    [T("tk", tc["SIG"])],
    [(m, "tk") for m in tmm],
    26,
    note="the labelled equivalences are the measured proof of the band-boundary claims made in prose. Keeping "
    "them rather than deleting them means a profile change that voids a claim surfaces as an unexpected kill.",
)

# ---- rounds that pinned a line range: both ends re-resolved to signatures ----

evc, evm = read_script(SCRIPTS / "mutate-evict-sam.py")
add_round(
    "evict",
    "mutate-evict-sam.py",
    ["evict_"],
    "Runtime",
    [T("evict", fn_sig("evict"))],
    [(m, "evict") for m in evm],
    23,
    note="pinned 2365-2615, which had already drifted onto a doc-comment line. `if found {` and "
    "`&& *slot == Some(p)` each occur twice, here and in `release_run`, which is the bug that script's own "
    "header records: unscoped first-occurrence replacement edited the wrong function and reported a meaningless "
    "survivor. The occurrence index disambiguates inside the scope.",
)

cc, cm = read_script(SCRIPTS / "mutate-reclaim-sam.py")
add_round(
    "reclaim",
    "mutate-reclaim-sam.py",
    ["reclaim_for_"],
    "Runtime",
    [T("reclaim", fn_sig("reclaim_for"))],
    [(m, "reclaim") for m in cm],
    17,
    note="pinned 2661-2730 over `reclaim_for`: the two budgets, the four-term eligibility filter, the "
    "`can_reclaim` gate, the extent clamp, and the evict-before-release order.",
)

sc, sm = read_script(SCRIPTS / "mutate-reserve-sam.py")
add_round(
    "reserve",
    "mutate-reserve-sam.py",
    ["reserve_run_"],
    "Runtime",
    [T("reserve", fn_sig("reserve_run"))],
    [(m, "reserve") for m in sm],
    28,
    note="pinned 2808-3031. The equivalence rows say the rank floor and the node-rank substitution are equal on "
    "this profile's topology, which is a claim about the table, not about the code.",
)

wc, wm = read_script(SCRIPTS / "mutate-whole-sam.py")
add_round(
    "whole",
    "mutate-whole-sam.py",
    wc["FILTERS"],
    "Runtime",
    [T("whole", fn_sig("whole"))],
    [(m, "whole") for m in wm],
    44,
    note="pinned 3561-3704. `len` versus `capacity` is the interesting pair here: capacity is assigned from "
    "bytes, so they differ only under FIB_DIAGNOSTIC, and the labelled equivalences are what record that on this "
    "profile they do not.",
)

nsc, nsm = read_script(SCRIPTS / "mutate-new-small-sam.py")
add_round(
    "new_small",
    "mutate-new-small-sam.py",
    nsc["FILTERS"],
    "Runtime",
    [T("pub", fn_sig("publish_run")), T("small", fn_sig("new_small"))],
    [(m, prefix_of(m[0])) for m in nsm],
    46,
    note="pinned 3317-3567, which spans `publish_run` through `new_small`. Split into two scopes so each mutant "
    "is measured against the function its name claims, rather than against any line in between.",
)

pc, pm = read_script(SCRIPTS / "mutate-take-parked-sam.py")
add_round(
    "take_parked",
    "mutate-take-parked-sam.py",
    pc["FILTERS"],
    "Runtime",
    [T("chain", fn_sig("release_run_for"), fn_sig("take_parked"))],
    [(m, "chain") for m in pm],
    40,
    note="pinned 3061-3315, `release_run_for` through `take_parked`'s closing brace, kept as one chain scope "
    "because the mutants move a run between the free and parked lists across all four functions. Four filters in "
    "one pass because libtest ORs them.",
)

uc, um = read_script(PROBES / "mutate-u3a-sam.py")
add_round(
    "u3a",
    "probes-sam/mutate-u3a-sam.py",
    [],
    "Runtime",
    [
        T("unlink_run", fn_sig("unlink_run")),
        T("list_run", fn_sig("list_run")),
        T("park", fn_sig("park")),
        T("can_reclaim", fn_sig("can_reclaim")),
    ],
    [(m, m[1]) for m in um],
    30,
    shape="id-fn-desc-old-new",
    note="the retired probe passed no filter, so it re-ran the whole lib battery per mutant and cost 30 full "
    "builds, and its only scope guard was `ORIG.count(old) != 1` over the whole file. Its tuple named the "
    "function, which becomes the target here. Its block anchors, which delete a guard together with its line "
    "break, are the reason the engine has a block anchor shape at all.",
)


# ---------------------------------------------------------------------------
# emit
# ---------------------------------------------------------------------------


def wrap(text, width=92):
    """Wrap a note to comment width on word boundaries, so the emitted provenance reads as prose."""
    words = text.split()
    out = []
    line = ""
    for wd in words:
        if line and len(line) + 1 + len(wd) > width:
            out.append(line)
            line = wd
        else:
            line = f"{line} {wd}".strip()
    if line:
        out.append(line)
    return out


def emit():
    L = []
    w = L.append
    total = sum(len(r["mutants"]) for r in ROUNDS)
    equiv_total = sum(1 for r in ROUNDS for m in r["mutants"] if m["equiv"])
    compile_total = sum(1 for r in ROUNDS for m in r["mutants"] if m["compile"])
    w("// The mutant catalogue, ported from the retired `scripts/mutate-*.py` harnesses.")
    w("//")
    w("// Generated by `scripts/gen-mutate-rounds-sam.py`, and gated by `tests/mutate_gate_sam.rs` rather than by")
    w("// trust. Every anchor below was checked against the current `arena.rs` when this file was written, and the")
    w("// gate re-checks every scope and anchor on every run. The ordering matters: a hand-maintained list of")
    w("// whitespace-exact anchors is exactly the artefact that rots silently, and a stale anchor does not fail")
    w("// loudly, it edits prose and reports a false survivor. So the anchors' source of truth is the Python")
    w("// history, carried here verbatim, and the coordinates' source of truth is the Rust engine, which")
    w("// discovers them from the signatures named in each scope. Regenerate after bulk edits to `arena.rs`; the")
    w("// gate says so if you forget.")
    w("//")
    w(f"// {total} mutants over {len(ROUNDS)} rounds: {equiv_total} labelled equivalences, {compile_total}")
    w("// compile-labelled. Each round's comment names the retired harness it came from and why its scope is")
    w("// what it is, which is the part a generated file normally loses.")
    w("//")
    w("// Like `mutate.rs`, this is compiled by `#[path]` into the gate and not into the library: it is data about")
    w("// the repository, and `fibmalloc-core` ships `no_std`.")
    w("")
    w("use super::mutate::{Classify, FileSpec, Mutant, Neuter, Round, Target};")
    w("")
    w("/// `fibmalloc-core/src/arena.rs`: the file every round edits.")
    w("const ARENA: FileSpec = FileSpec {")
    w('    key: "arena",')
    w(f"    path: {rust_str(ARENA_REL)},")
    w("};")
    w("")
    w("/// `fibmalloc-core/src/arena_test.rs`: edited only by the `bin` round's confirming pass.")
    w("const TEST: FileSpec = FileSpec {")
    w('    key: "test",')
    w(f"    path: {rust_str(TEST_REL)},")
    w("};")
    w("")
    for r in ROUNDS:
        n = len(r["mutants"])
        eq = sum(1 for m in r["mutants"] if m["equiv"])
        co = sum(1 for m in r["mutants"] if m["compile"])
        w("// ===========================================================================")
        w(f"// round {r['name']}: {n} mutants, {eq} equivalences, {co} compile-labelled, from {r['script']}")
        for line in wrap(r["note"]):
            w(f"// {line}")
        w("// ===========================================================================")
        w("")
        upper = r["name"].upper()
        uses_test = any(t["file"] == "test" for t in r["targets"]) or bool(
            r["neuter"] and r["neuter"]["file"] == "test"
        )
        if uses_test:
            w(f"const {upper}_FILES: &[FileSpec] = &[ARENA, TEST];")
        else:
            w(f"const {upper}_FILES: &[FileSpec] = &[ARENA];")
        w("")
        w(f"const {upper}_TARGETS: &[Target] = &[")
        for t in r["targets"]:
            fidx = 1 if t["file"] == "test" else 0
            ctor = "chain" if t.get("until") else "body"
            sig = sig_text(t["sig"], t["file"])
            w(f"    Target::{ctor}({rust_str(t['key'])}, {fidx}, {rust_str(sig)},")
            if t.get("until"):
                w(f"        {rust_str(sig_text(t['until'], t['file']))}")
            w("    ),")
        w("];")
        w("")
        w(f"const {upper}_MUTANTS: &[Mutant] = &[")
        for m in r["mutants"]:
            mods = ""
            if m["occ"]:
                mods += f".occ({m['occ']})"
            if m["equiv"]:
                mods += ".equiv()"
            if m["compile"]:
                mods += ".compile()"
            if m["trimmed"]:
                # The retired harness matched a raw substring that reached outside its function. `fit_anchor`
                # proved the shared overhang is inert, so the catalogue keeps only the in-scope core; saying so
                # here means a reader comparing against the Python does not think an anchor was mistranscribed.
                w(
                    f"    // anchor narrowed to fit its scope (the script's overhang was identical in old and new)"
                )
            w("    Mutant::new(")
            w(f"        {rust_str(m['name'])},")
            w(f"        {rust_str(m['target'])},")
            w(f"        {rust_str(m['old'])},")
            w(f"        {rust_str(m['new'])},")
            w(f"    ){mods},")
        w("];")
        w("")
        if r["neuter"]:
            w(f"/// Rewrites the const oracles in `arena_test.rs` as runtime reads, for the `bin` round's second")
            w("/// pass. Each pair is applied exactly once; a missing anchor is an error rather than a no-op,")
            w("/// because a half-applied patch would answer a different question than the one it claims to.")
            w(f"const {upper}_NEUTER: Neuter = Neuter {{")
            w(f"    file: {1 if r['neuter']['file'] == 'test' else 0},")
            w("    edits: &[")
            for a, b in r["neuter"]["edits"]:
                w(f"        ({rust_str(a)},")
                w(f"            {rust_str(b)}),")
            w("    ],")
            w("};")
            w("")
        w(f"/// The {r['name']} round, ported from {r['script']}.")
        w(f"pub static {upper}: Round = Round {{")
        w(f"    name: {rust_str(r['name'])},")
        w(f"    files: {upper}_FILES,")
        w(f"    targets: {upper}_TARGETS,")
        w(f"    filters: &[{', '.join(rust_str(f) for f in r['filters'])}],")
        w(f"    classify: {CLASSIFY[r['classify']]},")
        w(f"    neuter: {'None' if not r['neuter'] else 'Some(' + upper + '_NEUTER)'},")
        w(f"    mutants: {upper}_MUTANTS,")
        w("};")
        w("")
    w("// ===========================================================================")
    w("// catalogue")
    w("// ===========================================================================")
    w("")
    w("/// Every round, in unit order. A full sweep iterates this.")
    w("pub fn all() -> Vec<&'static Round> {")
    w("    vec![")
    for r in ROUNDS:
        w(f"        &{r['name'].upper()},")
    w("    ]")
    w("}")
    w("")
    w("/// Mutants in the catalogue. The gate asserts it has not shrunk, because the easy way to make a")
    w("/// mutation harness green is to delete the mutants it cannot kill.")
    w(f"pub const TOTAL: usize = {total};")
    w("")
    w("/// Labelled equivalences, i.e. survivors that are expected rather than gaps.")
    w(f"pub const EQUIVALENCES: usize = {equiv_total};")
    w("")
    w("/// Mutants expected to be rejected by the type system rather than by a test.")
    w(f"pub const COMPILE_LABELLED: usize = {compile_total};")
    OUT.write_text("\n".join(L) + "\n")
    # Format our own output so the tools crate's `gate_fmt` does not report drift for a file the emitter wrote.
    # This must NOT be passed the library's rustfmt.toml: that sets `use_small_heuristics = Max`, which the
    # tools crate has no equivalent of, so formatting the catalogue with it collapses 2834 lines to 2702 and
    # every re-run shows a diff that is pure line-wrapping rather than evidence about the mutants. The tools
    # crate is formatted with rustfmt's own defaults, which is what a bare `rustfmt --edition 2024` gives.
    subprocess.run(["rustfmt", "--edition", "2024", str(OUT)], check=True)
    return total


if __name__ == "__main__":
    total = emit()
    # relative_to(REPO) would raise: OUT is in the sibling crate, so it is not under REPO.
    print(f"wrote {OUT}: {total} mutants over {len(ROUNDS)} rounds")
    print()
    print(f"{'round':13s} {'n':>3s} {'eq':>3s} {'cmp':>4s} {'multi-hit':>9s} {'trimmed':>7s}  filters")
    for r in REPORT:
        print(
            f"{r['name']:13s} {r['n']:3d} {r['equiv']:3d} {r['compile']:4d} {r['ambiguous']:9d} "
            f"{r['trimmed']:7d}  {r['filters']}"
        )
    print()
    print(
        f"totals: mutants={total} equivalences={sum(x['equiv'] for x in REPORT)} "
        f"compile={sum(x['compile'] for x in REPORT)}"
    )

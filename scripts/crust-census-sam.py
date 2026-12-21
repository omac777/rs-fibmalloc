#!/usr/bin/env python3
"""Crust call-site census for the API-crust RTM (section 6).

Method, so a later recount is comparable:
  1. strip full-line comments and trailing `//` comments from each test file;
  2. match `.name(` for each crust entry, plus `Arena::name(`/`ArenaState::name(`/`Self::name(`;
  3. for `push`/`pop`, classify the receiver: only a receiver that is bound to an `Arena`
     (via `= Arena::new()` / `= Arena::boot_with(...)` / a `&mut Arena` parameter) counts as a
     crust site. `Vec`/`HashSet`/`MpscFreeQueue` receivers are excluded and reported separately,
     because `live.push(...)` inside UC-01 is bookkeeping, not a crust promise being exercised.
  4. `tests/mpsc_test.rs` is excluded wholesale (its push/pop are `MpscFreeQueue`).

Usage: python3 crust-census-sam.py [repo_root]
"""
import re
import sys
import os
import collections

CRUST = [
    "new", "boot", "allocate", "push", "pop", "ts_pop", "resize", "release_spare",
    "size_of_alloc", "shared_size_of_alloc", "present", "is_valid_block",
    "has_provenance", "total_usage", "total_usage_of_class", "available_buffer",
    "class_limits",
]

# crates/tests that live at scenario altitude (fibmalloc-core/tests/*.rs) vs unit (src/arena_test.rs)
def strip_comments(text):
    out = []
    for line in text.split("\n"):
        s = line.strip()
        if s.startswith("//") or s.startswith("///") or s.startswith("//!"):
            out.append("")
            continue
        # drop trailing // comment, but not inside a string literal (crude but adequate:
        # these files never put `//` inside a string except in messages, which we accept)
        i = line.find("//")
        if i != -1 and '"' not in line[:i]:
            line = line[:i]
        out.append(line)
    return "\n".join(out)


def arena_receivers(text):
    """Names bound to an Arena value in this file (`let a = Arena::new()`, `let mut b = Arena::new()`)."""
    names = set()
    for m in re.finditer(r"let\s+(?:mut\s+)?(\w+)\s*=\s*(?:&mut\s+)?Arena::", text):
        names.add(m.group(1))
    for m in re.finditer(r"fn\s+\w+\s*\([^)]*\b(\w+)\s*:\s*&mut?\s+Arena\b", text, re.S):
        names.add(m.group(1))
    # ArenaState is part of the crust surface too: `let mut st = ArenaState::new()`
    for m in re.finditer(r"let\s+(?:mut\s+)?(\w+)\s*=\s*ArenaState::", text):
        names.add(m.group(1))
    return names | {"self"}


def classify(text, name, recv_names):
    crust = 0
    other = collections.Counter()
    for m in re.finditer(r"([A-Za-z_][\w.]*)\.%s\(" % re.escape(name), text):
        recv = m.group(1)
        parts = recv.split(".")
        # an Arena receiver, or any field path hanging off one (`a.state.size_of_alloc`, `self.state.pop`)
        if parts[0] in recv_names or "state" in parts or "gate" in parts:
            crust += 1
        else:
            other[recv] += 1
    for m in re.finditer(r"(?:Arena|ArenaState|Self)::%s\(" % re.escape(name), text):
        crust += 1
    return crust, other


def main():
    root = sys.argv[1] if len(sys.argv) > 1 else "."
    tdir = os.path.join(root, "fibmalloc-core/tests")
    scen_files = sorted(
        os.path.join(tdir, f)
        for f in os.listdir(tdir)
        if f.endswith(".rs") and f != "mpsc_test.rs"
    )
    unit_file = os.path.join(root, "fibmalloc-core/src/arena_test.rs")
    rows = {}
    excluded = collections.Counter()
    for path in scen_files + [unit_file]:
        raw = open(path).read()
        text = strip_comments(raw)
        recv = arena_receivers(text)
        tag = "scen" if "tests" in path else "unit"
        for name in CRUST:
            c, o = classify(text, name, recv)
            if tag == "scen" and "arena_test" not in path:
                rows.setdefault(name, {"scen": 0, "unit": 0, "files": collections.Counter()})
                rows[name]["scen"] += c
                for f, n in o.items():
                    if name in ("push", "pop"):
                        excluded["%s.%s(non-arena,%s)" % (os.path.basename(path), name, f)] += n
            else:
                rows.setdefault(name, {"scen": 0, "unit": 0, "files": collections.Counter()})
                rows[name]["unit"] += c
    print("entry".ljust(24), "unit", "scen")
    for name in CRUST:
        r = rows.get(name, {"scen": 0, "unit": 0})
        print(name.ljust(24), str(r["unit"]).rjust(4), str(r["scen"]).rjust(5))
    print("\nnon-Arena push/pop receivers excluded from the scenario column:")
    for k, v in sorted(excluded.items()):
        print("   ", k, v)


if __name__ == "__main__":
    main()

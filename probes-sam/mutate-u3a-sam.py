"""Mutation battery for the landed U3a code (lane blob 6b74e9a2 / commit c7c93da).

Each mutant is one exact string replacement inside fibmalloc-core/src/arena.rs applied to a scratch
copy tree. A mutant is CAUGHT if the lib test binary reports at least one failure; SURVIVED means the
tests are vacuous with respect to that behaviour. Equivalent means the replacement is not a behaviour
change (recorded, not counted against the tests).
"""

import re
import subprocess
import sys
import pathlib

SRC = pathlib.Path("fibmalloc-core/src/arena.rs")
ORIG = SRC.read_text()

# (id, target fn, description, old, new)
MUTANTS = [
    ("M01", "unlink_run", "drop the !listed idempotence guard",
     "        if !r.listed {\n            // [arena-unlink-run-1].\n            return false;\n        }\n", ""),
    ("M02", "unlink_run", "guard exists but reports true when it did nothing",
     "        if !r.listed {\n            // [arena-unlink-run-1].\n            return false;\n        }",
     "        if !r.listed {\n            // [arena-unlink-run-1].\n            return true;\n        }"),
    ("M03", "unlink_run", "head case writes prev instead of next",
     "            None => self.active[usize::from(r.cls)] = next,",
     "            None => self.active[usize::from(r.cls)] = prev,"),
    ("M04", "unlink_run", "successor back-pointer set to next instead of prev",
     "            unsafe { n.as_mut().prev = prev };",
     "            unsafe { n.as_mut().prev = next };"),
    ("M05", "unlink_run", "leave r.next stale after unlink",
     "        r.prev = None;\n        r.next = None;\n        r.listed = false;\n        true",
     "        r.prev = None;\n        r.listed = false;\n        true"),
    ("M06", "unlink_run", "head case takes successor from prev instead of next",
     "            None => self.active[usize::from(r.cls)] = next,\n        }",
     "            None => self.active[usize::from(r.cls)] = r.prev,\n        }"),
    ("M07", "list_run", "skip the old head's back-pointer",
     "        if let Some(mut n) = r.next {\n            unsafe { n.as_mut().prev = Some(NonNull::from(&mut *r)) };\n        }",
     "        if false {\n            let _ = r.next;\n        }"),
    ("M08", "list_run", "do not set the head anchor",
     "        self.active[usize::from(r.cls)] = Some(NonNull::from(&mut *r));\n        r.listed = true;",
     "        r.listed = true;"),
    ("M09", "list_run", "append at tail instead of head (next chain kept, anchor not overwritten)",
     "        r.next = self.active[usize::from(r.cls)];",
     "        r.next = None;"),
    ("M10", "list_run", "forget the listed bit",
     "        self.active[usize::from(r.cls)] = Some(NonNull::from(&mut *r));\n        r.listed = true;",
     "        self.active[usize::from(r.cls)] = Some(NonNull::from(&mut *r));"),
    ("M11", "list_run", "index by rank instead of class",
     "        r.next = self.active[usize::from(r.cls)];",
     "        r.next = self.active[usize::from(r.rank) % FIB_CLASSES];"),
    ("M12", "list_run", "drop the cls bound so a corrupt class indexes out of range",
     "        if usize::from(r.cls) >= FIB_CLASSES {\n            return;\n        }", ""),
    ("M13", "can_reclaim", "drop the node == 0 skip",
     "            if r.node == 0 {\n                continue;\n            }", ""),
    ("M14", "can_reclaim", "inverte the node skip into a block",
     "            if r.node == 0 {\n                continue;\n            }",
     "            if r.node == 0 {\n                return false;\n            }"),
    ("M15", "can_reclaim", "quarantine becomes a rank-level flag, not identity",
     "                    .is_some_and(|q| q.as_ptr() == core::ptr::from_ref(r).cast_mut());",
     "                    .is_some();"),
    ("M16", "can_reclaim", "ignore temporal",
     "            if r.temporal || r.retired != 0 || quarantined {",
     "            if r.retired != 0 || quarantined {"),
    ("M17", "can_reclaim", "ignore retired",
     "            if r.temporal || r.retired != 0 || quarantined {",
     "            if r.temporal || quarantined {"),
    ("M18", "can_reclaim", "ignore quarantine",
     "            if r.temporal || r.retired != 0 || quarantined {",
     "            if r.temporal || r.retired != 0 {"),
    ("M19", "can_reclaim", "replace the per-slot scan with a used == 0 test",
     "            if r.used != 0 {\n                let slots = usize::from(r.slots).min(crate::config::RUN_SLOTS);\n                for slot in 0..slots {\n                    if r.has(slot) {\n                        return false;\n                    }\n                }\n            }",
     "            if r.used != 0 {\n                return false;\n            }"),
    ("M20", "can_reclaim", "scan one slot too few",
     "                for slot in 0..slots {",
     "                for slot in 1..slots {"),
    ("M21", "can_reclaim", "empty range becomes not-reclaimable",
     "        }\n        true\n    }\n\n    /// Push a run onto the front",
     "        }\n        false\n    }\n\n    /// Push a run onto the front"),
    ("M22", "park", "write prev as well as next",
     "        r.next = self.parked[rank];",
     "        r.next = self.parked[rank];\n        r.prev = self.parked[rank];"),
    ("M23", "park", "skip the count increment",
     "        self.parked_count[rank] = self.parked_count[rank].saturating_add(1);", ""),
    ("M24", "park", "do not publish the head",
     "        self.parked[rank] = Some(NonNull::from(&mut *r));", ""),
    ("M25", "park", "forget the parked bit",
     "        r.parked = true;\n        true", "        true"),
    ("M26", "park", "set listed instead of parked",
     "        r.parked = true;\n        true", "        r.listed = true;\n        true"),
    ("M27", "park", "drop the rank bound",
     "        if rank >= RANK_COUNT {\n            debug_assert!(\n                false,\n                \"park: rank {} is outside the {RANK_COUNT}-entry parked arrays\",\n                r.rank\n            );\n            return false;\n        }", ""),
    ("M28", "park", "report success but refuse (return false after linking)",
     "        r.parked = true;\n        true", "        r.parked = true;\n        false"),
    # deliberately equivalent, to prove the battery distinguishes:
    ("E01", "park", "EQUIVALENT: wrapping_add vs saturating (256-entry list cannot reach u32::MAX)",
     "        self.parked_count[rank] = self.parked_count[rank].saturating_add(1);",
     "        self.parked_count[rank] = self.parked_count[rank].wrapping_add(1);"),
    ("E02", "can_reclaim", "EQUIVALENT: min(FIB_CLASSES-1) is a no-op while cls <= 128",
     "            if crate::config::CLASS_DEMAND[usize::from(r.cls).min(FIB_CLASSES - 1)] != 0 {",
     "            if crate::config::CLASS_DEMAND[usize::from(r.cls).min(128)] != 0 {"),
]


PROFILE = sys.argv[1] if len(sys.argv) > 1 else "debug"


def run_tests():
    cmd = ["cargo", "test", "-p", "fibmalloc-core", "--lib"]
    if PROFILE == "release":
        cmd.append("--release")
    p = subprocess.run(
        cmd,
        capture_output=True, text=True, timeout=1200,
    )
    out = p.stdout + p.stderr
    m = re.search(r"test result: \w+\.\s+(\d+) passed;\s+(\d+) failed", out)
    failed = int(m.group(2)) if m else -1
    names = re.findall(r"test arena::arena_test::(\w+) \.\.\. FAILED", out)
    if failed == -1 and ("error[" in out or "error:" in out):
        return "COMPILE_ERROR", [l for l in out.splitlines() if l.startswith("error")][:2]
    return failed, names


results = []
for mid, fn, desc, old, new in MUTANTS:
    if ORIG.count(old) != 1:
        results.append((mid, fn, desc, "BAD_PATTERN", [f"matches={ORIG.count(old)}"]))
        continue
    SRC.write_text(ORIG.replace(old, new, 1))
    failed, names = run_tests()
    results.append((mid, fn, desc, failed, names))
    tag = "COMPILE_ERROR" if failed == "COMPILE_ERROR" else ("caught" if (isinstance(failed, int) and failed > 0) else "SURVIVED")
    print(f"{mid} {fn:12s} {tag:14s} {desc}", flush=True)
    if tag == "caught":
        print(f"      by: {', '.join(sorted(set(names)))}", flush=True)
    SRC.write_text(ORIG)

caught = sum(1 for r in results if isinstance(r[3], int) and r[3] > 0)
survived = [r[0] for r in results if r[3] == 0]
badpat = [r[0] for r in results if r[3] in ("COMPILE_ERROR", "BAD_PATTERN")]
print(f"\nSUMMARY: {len(MUTANTS)} mutants, caught={caught}, survived={survived}, "
      f"compile_error_or_badpattern={badpat}")
sys.exit(0)

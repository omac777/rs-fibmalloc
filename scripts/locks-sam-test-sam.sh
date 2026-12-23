#!/usr/bin/env bash
# Board semantics suite for scripts/locks-sam.sh.
#
# Why this file exists: locks-sam.sh is the fence every lane depends on, and it has no unit tests. Its rules are
# asserted in prose across three documents and enforced by bash conditionals nobody runs except by accident. When
# the one-file rule was replaced by the one-ball rule, the only way to know the change kept the protection and
# dropped only the friction was to exercise both against a real git repository.
#
# Why it is shell and not a Rust gate: the board reads `git rev-parse` and writes TSV under a repository's git
# common dir. Driving it from a Rust test would mean shelling out anyway, and would need the same throwaway repo.
# This is the cheaper honest harness, and the repo's own scripts are already the thing under test.
#
# It builds its OWN throwaway repository under a temp dir and removes it at the end. It never touches the board
# tables of the repository it lives in, so running it while a real claim is held is safe.
set -u

here=$(cd "$(dirname "$0")" && pwd)
subject=$here/locks-sam.sh
[ -f "$subject" ] || { echo "board tests: cannot find $subject" >&2; exit 2; }

work=$(mktemp -d "${TMPDIR:-/tmp}/fib-board-tests-sam.XXXXXX") || exit 2
cleanup() { rm -rf "$work"; }
trap cleanup EXIT

mkdir -p "$work/repo/scripts"
cp "$subject" "$work/repo/scripts/locks-sam.sh"
chmod +x "$work/repo/scripts/locks-sam.sh"
cd "$work/repo" || exit 2
git init -q .
git config user.email board@tests.invalid
git config user.name board-tests
for f in a b c d e f g; do echo "pub fn ${f}() {}" > "$f.rs"; done
# The ceiling-dependent tests need a set and a commit far wider than any bound this tool has ever had, so the
# fixture has more than twenty claimable files. They are tracked from the start so `land`'s attribution check is
# satisfied for them.
for i in $(seq 1 20); do echo "pub fn wide_$i() {}" > "wide$i.rs"; done
git add -A >/dev/null
git commit -qm "fixture" >/dev/null
# The suite commits fixtures of its own; without this, `land` sees a dirty tree the way it would in real work.
L=scripts/locks-sam.sh

pass=0
fail=0

ck() { # ck <label> <expect: ok|denied> <cmd...>  -- asserts only the exit status
  local label=$1
  local expect=$2
  shift 2
  local out rc
  out=$("$@" 2>&1)
  rc=$?
  if [ "$expect" = ok ] && [ "$rc" -eq 0 ]; then
    pass=$((pass + 1))
    echo "  ok   [$label] rc=0"
  elif [ "$expect" = denied ] && [ "$rc" -ne 0 ]; then
    pass=$((pass + 1))
    echo "  ok   [$label] rc=$rc (refused, as intended)"
  else
    fail=$((fail + 1))
    echo "  FAIL [$label] rc=$rc expected=$expect"
    printf '%s\n' "$out" | sed 's/^/         /'
  fi
}

ckout() { # ckout <label> <needle> <cmd...>  -- asserts the needle appears in the output
  local label=$1
  local needle=$2
  shift 2
  local out
  out=$("$@" 2>&1)
  if printf '%s\n' "$out" | grep -qF -- "$needle"; then
    pass=$((pass + 1))
    echo "  ok   [$label] printed: $needle"
  else
    fail=$((fail + 1))
    echo "  FAIL [$label] did not print: $needle"
    printf '%s\n' "$out" | sed 's/^/         /'
  fi
}

reset() {
  local d
  d=$(git rev-parse --git-common-dir)/fiblocks-sam
  rm -f "$d/table.tsv" "$d/lease.tsv"
}

echo "== 1. no arguments prints the usage block, not prose from the rules above =="
# The help used to be `sed -n '22,34p'`, a hardcoded line range into a file that is routinely edited. The rules
# section grew, the usage block moved, and bare invocation started printing commentary. A lane that reads bare
# output as an empty board then reads the wrong kind of nothing, which is a documented failure in this repo.
ckout help-prints-commands '#   scripts/locks-sam.sh list' bash "$L"
ckout help-prints-no-rules 'no rules prose' bash -c "bash $L 2>&1 | grep -q 'ONE BALL' || echo 'no rules prose'"
ck help-nonzero denied bash "$L"

echo "== 2. the first acquire takes the ball =="
reset
ck acquire-a ok env OWNER=laneA bash "$L" acquire a.rs "note a"

echo "== 3. the same holder may extend the ball to a set =="
# This is the change. Under one-file-per-worker the second acquire was DENIED, so a unit that spans engine,
# gate test, and prose could not be held as a unit, and the lane edited the unclaimable files unclaimed.
ck acquire-b ok env OWNER=laneA bash "$L" acquire b.rs "note b"
ck acquire-c ok env OWNER=laneA bash "$L" acquire c.rs "note c"
ckout reacquire-idempotent 'already holds a.rs' env OWNER=laneA bash "$L" acquire a.rs

echo "== 4. another lane is denied the ball, even on a file nobody claimed =="
# The protection must not weaken when the cap lifts: the old code denied a *path*, the new code denies a *lane*.
ck laneB-denied denied env OWNER=laneB bash "$L" acquire d.rs
ckout laneB-message 'holds the ball' env OWNER=laneB bash "$L" acquire d.rs

echo "== 5. SET_MAX still caps the holder's set, and the default bound is 1000 =="
ck acquire-d ok env OWNER=laneA bash "$L" acquire d.rs
ck set-full denied env OWNER=laneA FIBMALLOC_LOCKS_SET_MAX=4 bash "$L" acquire e.rs
ckout set-full-message 'the set is full' env OWNER=laneA FIBMALLOC_LOCKS_SET_MAX=4 bash "$L" acquire e.rs
ck default-allows-e ok env OWNER=laneA bash "$L" acquire e.rs
# The property the user asked for: the bound is 1000, so a set of twenty files still gets granted. A denial here
# would mean a smaller cap survived somewhere in the script, which is exactly what was removed.
ckout default-is-1000 'set_max=1000' env OWNER=laneA bash "$L" list
for i in $(seq 1 15); do
  if env OWNER=laneA bash "$L" acquire "wide$i.rs" >/dev/null 2>&1; then
    pass=$((pass + 1))
  else
    fail=$((fail + 1)); echo "  FAIL [set-clipped-below-1000] denied wide$i.rs, so a bound under 1000 is live"
  fi
done
# The loop above is the counter, one pass per granted claim. This line is a summary, printed with a bare `note:`
# prefix rather than `ok [label]` so it cannot be mistaken for an assertion that passed on its own.
echo "  note: claimed $((5 + 15)) files in one set at the 1000 ceiling"

echo "== 6. list names the ball holder, not only a count =="
ckout list-ball 'ball=laneA' env OWNER=laneC bash "$L" list

echo "== 7. releasing one path keeps the ball; releasing all returns it =="
env OWNER=laneA bash "$L" release a.rs >/dev/null
ckout still-held 'ball=laneA' env OWNER=laneB bash "$L" list
env OWNER=laneA bash "$L" release >/dev/null
ckout ball-back 'no claims held' env OWNER=laneB bash "$L" list
ck laneB-takes-ball ok env OWNER=laneB bash "$L" acquire a.rs "laneB after handback"

echo "== 8. a bound that is read by arithmetic must not be able to disable its own guard =="
# Both SET_MAX and LAND_MAX_FILES feed `[ -gt ]`. On a parse error that test exits non-zero, which reads as
# "not over the limit", so a junk value would silently switch the guard off. board_num falls back to the default.
# Every needle here is the 1000 bound or a value distinct from it, so no assertion can be satisfied by the
# default masking a broken override or by a leftover smaller cap.
ckout junk-uses-default 'set_max=1000' bash -c "env OWNER=x FIBMALLOC_LOCKS_SET_MAX=abc bash $L list"
ckout huge-clamps 'set_max=1000' bash -c "env OWNER=x FIBMALLOC_LOCKS_SET_MAX=99999999999999999999 bash $L list"
ckout padded-not-octal 'set_max=42' bash -c "env OWNER=x FIBMALLOC_LOCKS_SET_MAX=00000000000000000000042 bash $L list"
ckout padded-nine 'set_max=9' bash -c "env OWNER=x FIBMALLOC_LOCKS_SET_MAX=0009 bash $L list"
# Four-digit bounds are the new shape, so test both sides of the ceiling: 999 is a live lowering, 1001 must
# clamp to 1000 rather than reach `[ -gt ]` as a value the script never stated.
ckout below-ceiling-honoured 'set_max=999' bash -c "env OWNER=x FIBMALLOC_LOCKS_SET_MAX=999 bash $L list"
ckout past-ceiling-clamps 'set_max=1000' bash -c "env OWNER=x FIBMALLOC_LOCKS_SET_MAX=1001 bash $L list"
# A padded value over the ceiling is the case the zero-strip exists for: 20 digits that mean 1500 must clamp to
# 1000, not pass through as a bound the script never stated.
ckout padded-over-ceiling-clamps 'set_max=1000' bash -c "env OWNER=x FIBMALLOC_LOCKS_SET_MAX=000000000000000000001500 bash $L list"

echo "== 9. land accepts a twenty-file-scale commit with no --sweep and no lease =="
reset
env OWNER=laneA bash "$L" acquire wide1.rs >/dev/null
for i in $(seq 1 12); do printf '// touched\n' >>"wide$i.rs"; done
git add -A >/dev/null
git commit -qm "twelve-file unit" >/dev/null
# Twelve changed files, which is more than any bound this tool has previously stated, so a pass here measures the
# 1000 ceiling and not the fixture being small. No --sweep and no lease are given on purpose: the only reason
# this land is allowed is that the bound is now 1000.
ck land-wide-ok ok env OWNER=laneA bash "$L" land wide1.rs

echo "== 10. the ceiling still fires when lowered, and --sweep still overrides it =="
reset
env OWNER=laneA bash "$L" acquire b.rs >/dev/null
printf '// again\n' >>b.rs
git add -A >/dev/null
git commit -qm "one file again" >/dev/null
ckout low-ceiling-refused 'over the 0-file sweep ceiling' env OWNER=laneA FIBMALLOC_LOCKS_LAND_MAX=0 bash "$L" land b.rs
ckout refused-keeps-claim 'claims=1' env OWNER=laneA bash "$L" list
ckout sweep-override 'SWEEP OVERRIDE' env OWNER=laneA FIBMALLOC_LOCKS_LAND_MAX=0 bash "$L" land b.rs --sweep "fixture: the reason path must still work"

echo "== 11. attribution still refuses a path that was never committed =="
# Under last-toucher selection this check can no longer fire for a tracked path, because the commit it names is by
# definition one that touched the file. What it still catches is the untracked case: a lane claims a brand-new file
# and tries to land it without committing. That is worth refusing, since the ledger would otherwise certify a commit
# that does not contain the work. An earlier version of this test landed a *tracked* file whose newest commit did not
# name it and expected a refusal - the exact behaviour section 14 deliberately changed, so it now lands instead.
reset
env OWNER=laneA bash "$L" acquire newuntracked.rs >/dev/null
echo "pub fn new_thing() {}" > newuntracked.rs
ckout attribution-refused 'does not touch' env OWNER=laneA bash "$L" land newuntracked.rs
git checkout -q -- . 2>/dev/null; rm -f newuntracked.rs
env OWNER=laneA bash "$L" release >/dev/null

echo "== 11b. land refuses a path that still differs from the commit it names =="
# Found by doing it: AGENTS.md was landed against a commit made minutes earlier, then edited twice more and landed
# again. The attribution check passed because that commit did name the file, so the ledger said "landed" while the
# bytes that do the work were uncommitted. A claim recorded as finished is more misleading than a claim still held.
reset
env OWNER=laneA bash "$L" acquire e.rs >/dev/null
# HEAD must already name e.rs, or the attribution check fires first and never reaches cleanliness. That is exactly
# the real shape: AGENTS.md had a commit naming it, and then newer edits on top. The content has to actually change
# here, because `git commit` on an unchanged file creates nothing and leaves HEAD naming a different path - which is
# the first draft of this fixture, and it failed for that reason.
echo "pub fn e() { first_version }" > e.rs
git add e.rs
git commit -qm "fixture: e.rs first version"
echo "pub fn e() { changed_after_the_commit }" > e.rs
ckout dirty-refused 'differs from' env OWNER=laneA bash "$L" land e.rs
ckout dirty-keeps-claim 'claims=1' env OWNER=laneA bash "$L" list
# Staged but uncommitted is the same hazard, caught by the second half of the condition.
git add e.rs
ckout staged-refused 'differs from' env OWNER=laneA bash "$L" land e.rs
# Committing it is the whole fix; the land then goes through.
git commit -qm "fixture: e.rs landed version"
ck land-after-commit ok env OWNER=laneA bash "$L" land e.rs
# release stays permissive: dropping a claim with dirt in the tree is legitimate, and hiding that dirt behind a
# refusal would push lanes to discard work rather than announce it.
reset
env OWNER=laneA bash "$L" acquire f.rs >/dev/null
echo "pub fn f() { abandoned dirty }" > f.rs
ck release-allows-dirt ok env OWNER=laneA bash "$L" release f.rs
# Restore the tree. The suite runs in order, and the lease test below asserts a *clean* tree is grantable, so
# leaving deliberate dirt here would make that test fail for the wrong reason. An earlier draft of this block did
# exactly that and the failure was in the fixture, not the code.
git checkout -q -- f.rs

echo "== 12. a lease is still refused while the ball is held, and granted once it is free =="
reset
env OWNER=laneA bash "$L" acquire a.rs >/dev/null
ckout lease-blocked 'LEASE REFUSED' env OWNER=laneB bash "$L" lease 2 "fixture: another lane holds the ball"
env OWNER=laneA bash "$L" release >/dev/null
ck lease-granted ok env OWNER=laneB bash "$L" lease 2 "fixture: tree is drained"
ck lease-acquire ok env OWNER=laneB bash "$L" acquire b.rs "under lease"
ckout lease-visible 'SWEEPING: laneB' env OWNER=laneC bash "$L" lease
env OWNER=laneB bash "$L" unlease >/dev/null
ckout unleased 'SWEEPING: none' env OWNER=laneC bash "$L" lease

echo "== 13. a mid-sweep foreign claim cannot wedge the sweep by holding the ball =="
# Granting a lease proves every other lane drained. If a claim appears after that, denying the holder its next
# file would let a late claimer stop the very sweep that exists to halt them, so the holder checks exact paths.
env OWNER=laneB bash "$L" lease 2 "fixture: sweep keeps going" >/dev/null
printf 'laneC\tc.rs\t%s\tlate claim\tworktree-c\n' "$(date -u +%FT%TZ)" >>"$(git rev-parse --git-common-dir)/fiblocks-sam/table.tsv"
ck sweep-holder-unblocked ok env OWNER=laneB bash "$L" acquire d.rs "second sweep file"
ckout late-claim-still-blocked 'even under' env OWNER=laneB bash "$L" acquire c.rs
env OWNER=laneB bash "$L" unlease >/dev/null
env OWNER=laneC bash "$L" release c.rs >/dev/null

echo "== 14. land names the last commit that touched the path, not HEAD =="
# Hit twice in one session, on mutate.rs and AGENTS.md. Committing a batch in groups means HEAD has usually moved
# on by the time the first group is landed, and a HEAD-only rule refuses that land. The refusal is not harmless: it
# pushes the lane to `release`, which drops the ledger entry for work that really did land. So a lane can commit
# g.rs, then commit h.rs, and still land g.rs against g.rs's own commit.
reset
env OWNER=laneA bash "$L" acquire g.rs >/dev/null
echo "pub fn g() { first }" > g.rs
git add g.rs
git commit -qm "fixture: g.rs in its own commit"
g_full=$(git rev-parse HEAD)
g_first=$(git rev-parse --short HEAD)
echo "pub fn h() { second }" > h.rs
git add h.rs
git commit -qm "fixture: h.rs, HEAD moves past g.rs"
ck land-older-commit ok env OWNER=laneA bash "$L" land g.rs
# The ledger line is what matters, so assert on the history file rather than on a message that can be reworded.
# Note this must be the ONLY land of g.rs in the run, because a successful land releases the claim.
g_landed=$(grep -F "	LAND	" "$(git rev-parse --git-common-dir)/fiblocks-sam/history.log" | grep -F '	g.rs	' | tail -1)
printf '%s\n' "$g_landed" | grep -qF "$g_full" \
  && { pass=$((pass + 1)); echo "  ok   [ledger-names-g-commit] $g_first not HEAD"; } \
  || { fail=$((fail + 1)); echo "  FAIL [ledger-names-g-commit] expected $g_full in: $g_landed"; }
# Version soundness must survive the relaxation: an older commit may be named ONLY while the path still equals it.
# Re-claim g.rs, dirty it after its commit while HEAD points elsewhere, and the land still has to refuse.
env OWNER=laneA bash "$L" acquire g.rs >/dev/null
echo "pub fn g() { uncommitted_after_landing }" > g.rs
ckout dirty-older-refused 'differs from' env OWNER=laneA bash "$L" land g.rs
# And the refusal must keep the claim, so the sequence cannot silently degrade into an unlogged release.
ckout dirty-older-keeps-claim 'g.rs' env OWNER=laneA bash "$L" list
git checkout -q -- g.rs
env OWNER=laneA bash "$L" release >/dev/null

echo
echo "board: pass=$pass fail=$fail"
[ "$fail" -eq 0 ]


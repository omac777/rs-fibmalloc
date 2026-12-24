#!/usr/bin/env bash
# Run every fibmalloc gate in sequence and record pass/fail from real output, never from assumption.
#
# Stages: test, clippy, release, clippy-cold, doc, fmt, linker-evidence, linker-banner, footprint, feature-run,
# quote/citation, bare, orphan, pins, coordination, gate_tests, gate_clippy, gate_fmt. A stage logs separately so a failure names itself.
#
# Cargo verbosity goes AFTER the subcommand: `cargo test -v`, not `cargo -v test`. run_stage keeps that
# order for every stage it runs; cargo accepts either position, measured, so the trailing form is convention.
#
# The linker policy is proven three ways here:
#   1. `-C linker=clang` and `-fuse-ld=wild` are grepped out of rustc's own printed command line. Under plain
#      cargo this shows the real driver, clang, because cargo execs the configured linker directly and there
#      is no timing wrapper substituting itself in front of it. The banner stage below is still the backstop.
#   2. The footprint stage proves the built rlib carries one copy of each topology table, reading every codegen
#      object in the archive rather than one, which is what lets it see a duplication across codegen units.
#   3. The linker-banner stage reads the backend straight out of the linked unit-test executable's .comment
#      section, which is the only evidence that survives a wrapper and cannot be faked by a config file.
# The first two stages use plain `cargo` on purpose, and both delete their target dir first: a populated dir
# is a cache hit that prints no rustc command line at all, which would make a zero count look like a
# violation (or make a clean clippy run look like a pass when nothing was linted).
set -uo pipefail

# PROJECT_DIR defaults to the script's own parent, which is correct in-tree and wrong for a copy run from
# scratch. Overriding it is what makes "copy the runner and execute the copy" a usable workaround for editing a
# live script (lesson 23): without it the copy resolves its own scratch directory, every stage then fails to
# find the workspace, and the run reports a wall of nonzero rc that looks like real breakage. FIB_ROOT lets a
# caller say which tree to gate; the default preserves every existing invocation.
PROJECT_DIR=${FIB_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}
cd "$PROJECT_DIR" || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
# CARGO names the tool binary, and it is plain cargo. mitts is no longer used: it is not a ready drop-in
# replacement for cargo, so nothing here depends on a patched build of it. Overridable for a wrapper script.
CARGO=${CARGO:-cargo}
command -v "$CARGO" >/dev/null 2>&1 || { echo "error: CARGO='$CARGO' not found or not executable" >&2; exit 2; }
# No shared CAS directory is configured, because cargo keeps its artifacts in CARGO_TARGET_DIR below.
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/mnt/rust-ramdisk/target-fibmalloc-sam}
# JOBS bounds cargo's parallelism. This board also runs the user's web server, so the default is 4 rather than
# the 8 earlier revisions used. A definitive full pass is still `JOBS=8 scripts/run-gates-sam.sh`.
JOBS=${JOBS:-4}
# Citation checks are advisory by default: the citation stages report findings without failing, and a run asks for
# enforcement by exporting FIBMALLOC_CITATION_STRICT with a non-empty value. The predicate lives in the screen
# binaries themselves (`fibmalloc_sam_tools::citation_advisory`) and in the tooling crate's own drift assertions, so
# this script does not re-derive it: it only reads back what the tool chose to withhold. Set the opt-in for a
# deliberate traceability repair pass. What no mode forgives is every exit 2 (bad option, undiscoverable repo,
# missing fixture, vacuous screen), so a broken checker still stops the pipeline: see the ADVICE arms below.

SCRATCH=${SCRATCH:-/home/fedora/.jcode/scratch}
SUMMARY=$SCRATCH/fib-gates-sam.log
# Where the tooling suite records citation assertions it declined to enforce. Separate from $SUMMARY because it is
# written from inside libtest, and separate from $GATE_LOG because a passing test's output never reaches a log.
CITE_DEV_LOG=$SCRATCH/fib-citation-advisory-sam.log
: > "$CITE_DEV_LOG"
: > "$SUMMARY"
say() { echo "$@" | tee -a "$SUMMARY"; }

# Nothing has to precede cargo on PATH any more. Under mitts the tool substituted *itself* as the linker
# driver when it wrapped a link to measure it, and it found itself by PATH lookup rather than via $MITTS, so
# the installed 0.5.23@7924bb7 silently took over the link step from the patched 0.5.23@0376616 and the
# riscv64 link fixes never reached the test binaries. Cargo has no such indirection: see PATH set above.
say "=== build tool PATH resolves to: $(command -v cargo) ==="
say "=== linker driver on PATH: $(command -v clang) ($(clang --version 2>/dev/null | head -1)) ==="

say "=== fibmalloc gates start $(date -Is) ==="
say "=== tool: $CARGO ($("$CARGO" --version 2>/dev/null | head -1)) ==="
say "=== target: $CARGO_TARGET_DIR ==="

LAST_RC=0
run_stage() {
  name=$1; shift
  log=$SCRATCH/fib-$name-sam.log
  local sub=$1; shift
  say "--- $name: $CARGO $sub -v $* (log: $log)"
  local start=$SECONDS
  "$CARGO" "$sub" -v "$@" > "$log" 2>&1
  local rc=$?
  local dur=$((SECONDS - start))
  local errs warns
  # `grep -c` prints 0 AND exits non-zero when it finds nothing, so `|| echo 0` would append a second zero.
  # `|| true` keeps the count that grep already printed while not tripping the surrounding assignment.
  errs=$(grep -cE '^error' "$log" 2>/dev/null || true)
  warns=$(sed -e 's/\x1b\[[0-9;]*m//g' "$log" | grep -cE '^warning' 2>/dev/null || true)
  errs=${errs:-0}; warns=${warns:-0}
  local verdict
  verdict=$(sed -e 's/\x1b\[[0-9;]*m//g' "$log" | grep -E "Finished|test result:|^error" | tail -1 | tr -s ' ')
  say "    $name -> rc=$rc ${dur}s errors=$errs warnings=$warns |$verdict"
  printf 'JCODE_PROGRESS {"message":"%s rc=%s %ss errs=%s","percent":null}\n' "$name" "$rc" "$dur" "$errs"
  LAST_RC=$rc
  return $rc
}

# Where the tooling crate lives: used by the footprint, citation, and bare stages, each of which builds a binary
# from `fibmalloc-sam-tools` and execs it. It sits with the helpers, before the first stage that calls it, because
# bash requires a function to be defined before its first use and the footprint stage runs before the others.
# FIB_TOOLS lets a lane or a CI job name it directly; failing that the workspace sibling is tried first, because
# that is the layout the crate is developed in, and then every ancestor, because linked worktrees vary in depth.
#
# The walk matters: mutate-head-sam and mutate-verify-sam are worktrees of the library with no tooling crate
# beside or above them, so an unfindable crate is the normal case on a lane, not an error. Treating it as a
# violation would redden every lane's tool stages for an absence the lane cannot help.
find_tools() {
  if [ -n "${FIB_TOOLS:-}" ]; then
    [ -f "$FIB_TOOLS/Cargo.toml" ] && echo "$FIB_TOOLS" && return 0
    return 1
  fi
  local d=$PROJECT_DIR
  while [ -n "$d" ] && [ "$d" != "/" ]; do
    if [ -f "$d/fibmalloc-sam-tools/Cargo.toml" ]; then
      echo "$d/fibmalloc-sam-tools"
      return 0
    fi
    if [ -f "$d/../fibmalloc-sam-tools/Cargo.toml" ]; then
      echo "$d/../fibmalloc-sam-tools"
      return 0
    fi
    d=$(dirname "$d")
  done
  return 1
}

# --test-threads=1 matches the board convention and keeps output deterministic for the evidence log.
# `--workspace` is explicit on every stage rather than left to the default. The workspace now has three members
# (core, facade, abi) and no `default-members`, so a bare invocation would cover only the current package and a
# gate that silently narrows its own scope is worse than one that fails.
run_stage test test --workspace --all-targets -j $JOBS -- --test-threads=1
TEST_RC=$LAST_RC
# Summed across every test binary, not `head -1`: with three members the log carries one `test result:` line per
# binary, so a first-line count would report only the first crate and read as a shrinking suite when the board
# grows. Same awk the feature and gate stages below already use.
TESTS=$(sed -e 's/\x1b\[[0-9;]*m//g' "$SCRATCH/fib-test-sam.log" | awk -F'[ ;]+' '/^test result:/{for(i=1;i<=NF;i++){if($i=="passed")p+=$(i-1);if($i=="failed")f+=$(i-1);if($i=="ignored")g+=$(i-1)}}END{print p+0" passed; "f+0" failed; "g+0" ignored"}')
say "    test counts: ${TESTS:-none parsed}"

# `-D warnings` here too, not just in the cold pass below. Without it the stage happily prints `warnings=10` and
# returns 0, so the count in the log reads like a metric rather than a verdict and a regression can go unnoticed
# until an unrelated cold run happens. The cold pass is still needed: it is the one that proves the lint ran.
run_stage clippy clippy --workspace --all-targets -j $JOBS -- -D warnings
CLIPPY_RC=$LAST_RC

run_stage release build --workspace --release -j $JOBS
RELEASE_RC=$LAST_RC

# Clippy can report "nothing linted" when every unit is a cache hit, which is not evidence that the lint ran.
# Re-check cold in a throwaway target dir so the "0 warnings" claim is real rather than inferred.
COLD_LOG=$SCRATCH/fib-clippy-cold-sam.log
say "--- clippy-cold: cargo clippy in a fresh target dir so the lint provably runs (log: $COLD_LOG)"
# Deleting the dir is mandatory. Pointing CARGO_TARGET_DIR at a populated dir is NOT cold: it reuses prior
# fingerprints and can print zero `Checking` lines, which makes rc=0 mean "nothing ran" rather than "clean".
rm -rf "$SCRATCH/fibclippy-cold-sam"
# `--workspace` is load-bearing, not decoration: run without it and cargo lints only the current package, so a
# lint failure in a member crate would leave this stage green while proving nothing about that member.
CARGO_TARGET_DIR=$SCRATCH/fibclippy-cold-sam cargo clippy --workspace --all-targets -j $JOBS -- -D warnings > "$COLD_LOG" 2>&1
COLD_RC=$?
cold_linted=$(grep -cE "^ *Checking " "$COLD_LOG" 2>/dev/null || true); cold_linted=${cold_linted:-0}
say "    clippy-cold -> rc=$COLD_RC units_checked=$cold_linted"
if [ "$cold_linted" -eq 0 ]; then
  say "    CLIPPY-COLD: VIOLATION, nothing was checked, so a clean result proves nothing"
  COLD_RC=1
fi

# Documentation must build clean too: intra-doc links to private items are the common failure here.
DOC_LOG=$SCRATCH/fib-doc-sam.log
say "--- doc: cargo doc --workspace --no-deps (log: $DOC_LOG)"
CARGO_TARGET_DIR=$SCRATCH/fibdoc-sam cargo doc --workspace --no-deps > "$DOC_LOG" 2>&1
DOC_RC=$?
# No exclusions. `cargo doc` exits 0 even when it emits warnings, so the exit code proves nothing and the
# warning count is the real check. A manifest warning counts as a failure too: it is a defect in a tracked
# file, and a gate that filters out the warnings it currently expects has no way to notice the next one.
#
# Unlike clippy, this stage does not need a cold target dir, and that was tested rather than assumed: with a
# populated dir, `cargo doc` prints no `Documenting` line yet still replays a source warning, so the count is
# not lost to the cache. It gets its own throwaway dir only to keep build products out of the shared one.
#
# rustdoc closes with a roll-up, `warning: ... generated 9 warnings`, that is itself a line-initial `warning`.
# A bare `grep -cE '^warning'` therefore counts it as a tenth warning for nine real ones, which is what the
# retired shell reported (`source_warnings=10` on a nine-warning log). Excluding it here is a deliberate
# divergence recorded under the section 2.3 exception clause: the invariant is "no source doc warning", and a
# count that includes rustdoc's own summary can never reach zero even for a warning-free build.
doc_warns=$(grep -E '^warning' "$DOC_LOG" | grep -cvE '^warning: .* generated [0-9]+ warnings?$' || true)
say "    doc -> rc=$DOC_RC source_warnings=$doc_warns"
if [ "${doc_warns:-0}" -gt 0 ]; then
  say "    DOC: VIOLATION, crate source produced doc warnings"
  grep -E "^warning" -A 4 "$DOC_LOG" | head -20 | sed -e 's/^/      /' | tee -a "$SUMMARY"
  DOC_RC=1
fi

# rustfmt: not a gate in this family of projects, but a drift check, so a reformat is a separate deliberate
# commit rather than noise inside a functional one.
FMT_RC=0
if ! cargo fmt -p fibmalloc-core -- --check > "$SCRATCH/fib-fmt-sam.log" 2>&1; then
  say "    fmt: DRIFT, cargo fmt --check is not clean (not fatal)"
  FMT_RC=1
else
  say "    fmt: clean"
fi

# Prove no gcc driver reached rustc, and that wild was selected via clang's -fuse-ld. Fail closed: an empty
# grep must never read as a pass.
#
# The driver record only exists if rustc actually RAN. When every stage above is a cache hit, cargo reuses
# artifacts and prints no rustc command line at all, so a zero count is an absence of evidence rather than
# evidence of a gcc fallback. A populated target dir is the only cache in play now, since there is no shared
# CAS directory to restore from, so wiping CARGO_TARGET_DIR for this stage is sufficient to force a compile.
# This stage therefore uses plain cargo with a fresh target dir, which must invoke rustc. `cargo build -v` prints the full
# compiler command line, and it still honours .cargo/config.toml, so the linker flags it shows are the ones
# the real build uses. Same reason the clippy-cold check above uses cargo.
LINK_LOG=$SCRATCH/fib-linker-sam.log
say "--- linker-evidence: cold verbose cargo build so rustc's command line is provably printed (log: $LINK_LOG)"
# Same reason as clippy-cold: a stale dir yields a cache hit that prints no rustc argv at all, and then
# clang_n=0 reads as a VIOLATION even when the real build is clang+wild. Wipe it so this stage always runs.
rm -rf "$SCRATCH/fiblinker-sam"
if CARGO_TARGET_DIR=$SCRATCH/fiblinker-sam cargo build --workspace --release -j $JOBS -v > "$LINK_LOG" 2>&1; then
  LINK_BUILD_RC=0
else
  LINK_BUILD_RC=1
fi
grep -ohE -- '-C linker=[^ `"]+|-fuse-ld=[^ `"]+' "$LINK_LOG" 2>/dev/null | sort | uniq -c | sed -e 's/^/      /' | tee -a "$SUMMARY"

clang_n=$(grep -ohE -- '-C linker=clang' "$LINK_LOG" $SCRATCH/fib-test-sam.log 2>/dev/null | wc -l)
gcc_n=$(grep -ohE -- '-C linker=(cc|gcc|g\+\+)' "$LINK_LOG" $SCRATCH/fib-test-sam.log 2>/dev/null | wc -l)
wild_n=$(grep -ohE -- '-fuse-ld=wild' "$LINK_LOG" $SCRATCH/fib-test-sam.log 2>/dev/null | wc -l)
say "    -C linker=clang=$clang_n  -fuse-ld=wild=$wild_n  gcc-family=$gcc_n  cold_build_rc=$LINK_BUILD_RC"
if [ "$LINK_BUILD_RC" -ne 0 ]; then
  say "    LINKER: VIOLATION, the cold evidence build failed"
  NOGCC_RC=1
elif [ "$gcc_n" -gt 0 ]; then
  say "    NO-GCC: VIOLATION, $gcc_n gcc-driver invocation(s) present"
  NOGCC_RC=1
elif [ "$clang_n" -eq 0 ] || [ "$wild_n" -eq 0 ]; then
  say "    LINKER: VIOLATION, rustc ran but neither clang driver nor wild backend appears in its arguments"
  NOGCC_RC=1
else
  say "    LINKER: clang driver + wild backend confirmed in $clang_n rustc invocation(s)"
  NOGCC_RC=0
fi

# Linker proof from the artifact itself, not only from command lines. `cargo test` links a real executable, so
# its .comment section carries the backend's own banner. This closes a gap the argv grep cannot: rustc's
# command line shows the DRIVER, which is clang, and clang then selects the backend with -fuse-ld=wild.
# Only the output binary records which linker actually wrote it, so this stage stays even under plain cargo.
#
# A note on what is NOT a violation: .comment also carries `GCC: (GNU) ...` producer strings. Those come from
# the distro's prebuilt crt objects and libc startup files, which were compiled by GCC long before this build.
# They are evidence about a compiler, not about our linker, so this check deliberately does not grep for the
# absence of "GCC". It greps for the absence of a GNU ld / lld BANNER, which is what a GCC-family or LLVM
# linker would write. Confirmed on this artifact: the linker line is `Linker: Wild`, and zero GNU-ld/lld
# banners are present.
say "--- linker-banner: read the backend out of the linked test executable's .comment"
LINK_EXE=$(ls -t "$CARGO_TARGET_DIR"/debug/deps/*_unit_test "$CARGO_TARGET_DIR"/debug/deps/fibmalloc_core-* 2>/dev/null \
  | grep -vE "\.(d|o)$" | head -1)
BANNER_RC=0
if [ -z "$LINK_EXE" ] || [ ! -x "$LINK_EXE" ]; then
  say "    LINKER-BANNER: VIOLATION, no linked test executable found in $CARGO_TARGET_DIR/debug/deps"
  BANNER_RC=1
else
  say "    artifact: $LINK_EXE"
  COMMENT=$(llvm-readelf --string-dump=.comment "$LINK_EXE" 2>/dev/null)
  if echo "$COMMENT" | grep -qE "Linker: Wild"; then
    say "    banner: $(echo "$COMMENT" | grep -oE 'Linker: [^"]+' | head -1)"
  else
    say "    LINKER-BANNER: VIOLATION, no 'Linker: Wild' banner in the artifact's .comment"
    BANNER_RC=1
  fi
  if echo "$COMMENT" | grep -qiE "GNU ld|lld|[Ee]lfrd|gold"; then
    say "    LINKER-BANNER: VIOLATION, a non-wild linker banner is present"
    echo "$COMMENT" | grep -iE "GNU ld|lld|gold" | head -3 | sed -e 's/^/      /'
    BANNER_RC=1
  fi
fi

# Table footprint: a single emitted copy per static, at the size the structure it derives from requires, which
# is what makes `static` rather than `const` observable. A `const` item is inlined at every use site, so getting
# the choice wrong multiplies read-only data; no unit test can see it because within one translation unit the
# compiler may merge either way. Only the linked artifact is evidence, so this stage reads the artifact.
#
# PORTED 2026-12-19: this stage execs `fib-topology-sam` in place of `scripts/check-topology-footprint-sam.sh`.
# The switch also fixes a false failure, not just the language: the script extracted the archive and inspected
# only the first `*-cgu.0.rcgu.o`, while this build emits the four tables into the *other* codegen unit, so it
# saw zero copies of all four and reported FAIL on an unchanged build. Scanning every member is the only reading
# that can also catch a table duplicated *across* codegen units, which is precisely the defect the gate exists
# for. Parity is pinned against raw ELF ground truth rather than against the retired script's own output: see
# `topology_single_object_scan_misses_tables_the_whole_archive_finds_sam`.
FOOT_LOG=$SCRATCH/fib-footprint-sam.log
TOPO_BIN=$CARGO_TARGET_DIR/release/fib-topology-sam
TOPO_SRC=$(find_tools || true)
TOPO_BUILD=$SCRATCH/fib-topology-build-sam.log
# Three outcomes, kept distinct and all of them loud. Unlike the citation and bare stages, an absent tooling crate
# is a violation rather than a skip here: the script this replaces needed only `ar` and an objdump from PATH, so
# every lane ran this gate and got a verdict. Making absence a skip would silently drop coverage that each lane
# previously had, which is the checked-nothing bug the citation stage was hardened against.
RLIB_PATH=$CARGO_TARGET_DIR/release/libfibmalloc_core.rlib
say "--- footprint: fib-topology-sam \"$RLIB_PATH\" (log: $FOOT_LOG)"
if [ -z "$TOPO_SRC" ]; then
  : > "$FOOT_LOG"
  FOOT_RC=1
  say "    footprint -> VIOLATION, no fibmalloc-sam-tools beside $PROJECT_DIR or above it; NO footprint was checked."
  say "      export FIB_TOOLS=/path/to/fibmalloc-sam-tools and re-run; a footprint gate that cannot run is not a pass."
  printf '%s\n' "FOOTPRINT ABORTED: tooling crate fibmalloc-sam-tools not found from $PROJECT_DIR" >> "$SUMMARY"
elif cargo build --release --offline --manifest-path "$TOPO_SRC/Cargo.toml" --bin fib-topology-sam \
    -j $JOBS > "$TOPO_BUILD" 2>&1 && [ -x "$TOPO_BIN" ]; then
  FIBMALLOC_REPO="$PROJECT_DIR" "$TOPO_BIN" "$RLIB_PATH" > "$FOOT_LOG" 2>&1
  FOOT_RC=$?
  if [ "$FOOT_RC" -eq 0 ]; then
    say "    footprint -> ok $(tail -1 "$FOOT_LOG")"
  elif [ "$FOOT_RC" -ge 128 ]; then
    # A checker killed by a signal finished nothing; its findings are unknown rather than clean or violated.
    say "    footprint -> ABORTED, the checker died on signal $((FOOT_RC - 128)) (rc=$FOOT_RC); NO conclusion."
    printf '%s\n' "FOOTPRINT ABORTED: fib-topology-sam killed by signal $((FOOT_RC - 128))" >> "$SUMMARY"
    FOOT_RC=1
  elif [ "$FOOT_RC" -eq 2 ]; then
    # rc 2 is "the gate could not run": no readable rlib, or a scan that proved nothing. The script exited 1 for
    # an absent artifact, so the port keeps that severity rather than downgrading an unmeasured gate to a pass.
    say "    footprint -> VIOLATION, the gate could not measure the artifact (rc=2); NO footprint was checked."
    tail -4 "$FOOT_LOG" | sed -e 's/^/      /' | tee -a "$SUMMARY"
  else
    say "    footprint -> VIOLATION, a topology table is missing, duplicated, or the wrong size"
    sed -e 's/^/      /' "$FOOT_LOG" | tee -a "$SUMMARY"
  fi
else
  : > "$FOOT_LOG"
  FOOT_RC=1
  say "    footprint -> VIOLATION, fib-topology-sam could not be built; NO footprint was checked."
  tail -12 "$TOPO_BUILD" | sed -e 's/^/      /' | tee -a "$SUMMARY"
  printf '%s\n' "FOOTPRINT ABORTED: fib-topology-sam build failed, $TOPO_BIN missing" >> "$SUMMARY"
fi

# Non-default feature profiles. `run-batch` selects a different magazine TYPE (`__fib_magazine<true>`'s batch
# specialisation), so it changes struct sizes and could break a build without affecting the default one at all.
# Every stage above runs with default features only, so nothing else would notice. Uses plain cargo with its own
# throwaway dir so a reused artifact cannot stand in for a compile, which would prove nothing about the profile.
FEAT_LOG=$SCRATCH/fib-features-sam.log
say "--- feature-run-batch: cargo test --all-features, which selects the batch magazine type (log: $FEAT_LOG)"
rm -rf "$SCRATCH/fibfeatures-sam"
FEAT_RC=0
# `--no-fail-fast` for the same reason the gate_tests stage carries it: cargo stops starting test binaries after
# the first target fails, so one batch-profile failure hides the verdict of every suite behind it and the summary
# below counts a partial sweep. The binary guard catches what the flag cannot, an incomplete run that clears a
# naive total, so both are needed. `--workspace` here is `fibmalloc-core` alone (this script runs from its own
# root, line 28), and that crate has three test targets plus a doc-test, hence a floor of four.
if CARGO_TARGET_DIR=$SCRATCH/fibfeatures-sam cargo test --workspace --offline --all-features --no-fail-fast -j $JOBS \
    -- --test-threads=1 > "$FEAT_LOG" 2>&1; then
  FEAT_RC=0
else
  FEAT_RC=1
fi
FEAT_SUM=$(sed -e 's/\x1b\[[0-9;]*m//g' "$FEAT_LOG" | awk -F'[ ;]+' '/^test result:/{for(i=1;i<=NF;i++){if($i=="passed")p+=$(i-1);if($i=="failed")f+=$(i-1)}}END{print p+0" "f+0}')
feat_pass=${FEAT_SUM% *}
feat_fail=${FEAT_SUM#* }
feat_bins=$(sed -e 's/\x1b\[[0-9;]*m//g' "$FEAT_LOG" | grep -cE '^test result:')
feat_bins=${feat_bins:-0}
say "    feature run-batch -> rc=$FEAT_RC passed=${feat_pass:-0} failed=${feat_fail:-0} binaries=$feat_bins"
if [ "$FEAT_RC" -ge 128 ]; then
  say "    FEATURE: VIOLATION, --all-features died on signal $((FEAT_RC - 128)) (rc=$FEAT_RC); NO conclusion."
  printf '%s\n' "FEATURE RUN ABORTED: signal $((FEAT_RC - 128))" >> "$SUMMARY"
  FEAT_RC=1
elif [ "$FEAT_RC" -ne 0 ]; then
  if [ "${feat_pass:-0}" -eq 0 ] && [ "${feat_fail:-0}" -eq 0 ]; then
    # Nothing ran at all: the batch profile failed to compile, which is a different finding from a test failing
    # in it. "0 failed" must not be read as "the profile is clean".
    say "    FEATURE: VIOLATION, --all-features did not build, so NO test ran (rc=$FEAT_RC)"
    grep -E '^(error|error\[)' "$FEAT_LOG" | head -12 | sed -e 's/^/      /' | tee -a "$SUMMARY"
  else
    say "    FEATURE: VIOLATION, --all-features failed ($feat_fail failed of $feat_pass passing)"
    grep -E '^(test .* FAILED|failures:|error\[|error:)' "$FEAT_LOG" | head -20 | sed -e 's/^/      /' | tee -a "$SUMMARY"
  fi
  FEAT_RC=1
elif [ "$feat_bins" -lt 4 ]; then
  # Fewer than four result lines means a target never started, so the pass count describes a partial sweep.
  say "    FEATURE: VIOLATION, only $feat_bins of 4 test binaries ran under --all-features"
  printf '%s\n' "FEATURE RUN PARTIAL: $feat_bins of 4 binaries ran" >> "$SUMMARY"
  FEAT_RC=1
elif [ "${feat_fail:-0}" -ne 0 ]; then
  # Unreachable while cargo's exit code tracks the failure count, but the stage's verdict is the counter, not
  # the rc, so the counter is checked on its own terms rather than inferred from rc==0.
  say "    FEATURE: VIOLATION, $feat_fail failed under --all-features despite rc=0"
  FEAT_RC=1
fi

# Doc citations: phase 4 shipped three documents whose file:line references were false against the tree they
# described, including one citing line 490 of a 162-line file. Each was a one-second check nobody ran, so it is
# now a stage. Exit 2 means the vendored upstream tree is absent, which is a skip, not a failure: a clone without
# fibmalloc-upstream-sam cannot be blamed for citations it has no way to resolve.
#
# A skip must not look like a pass. Until now it did exactly that: exit 2 set CITE_RC=0 and the assertion line
# printed `citations=0`, identical to a real green, while zero citations had been checked. That was not
# hypothetical - the upstream path was resolved as `$root/../../fibmalloc-upstream-sam`, which is right for the
# main checkout and wrong for every linked worktree one level shallower, so every lane's citations stage had
# been silently skipping and reporting success. The checker now searches ancestors for the tree, and the count of
# citations actually examined is carried as citations_checked in both summary lines, so a skip reads
# `citations=0 citations_checked=0` and a real clean pass reads `citations=0 citations_checked=<N>`.
# No value of <N> is quoted here. It depends on both the tree and the scan scope, and the docs cite the sources
# being edited, so a literal number in a comment is a stale claim waiting to be believed. Read it from the stage.

# PORTED 2026-12-19: both citation stages now exec `fib-quote-sam` instead of
# `scripts/check-citations-sam.sh`. The port was proven equivalent before the switch, not after: `--full` over the
# whole tree is byte-identical to the shell's merged 2>&1 log, `--selftest` is byte-identical to `SELFTEST=1` on the
# same fixture, and the counters greped below agree with the shell's on the same tree. No totals are quoted here,
# for the reason given just above: they move with the docs being screened. See
# docs-sam/fibmalloc-harness-port-sam.md 2.2 and the workspace HANDOFF-quote-sam.md.
#
# The binary is the tools crate's, and this crate is a separate workspace, so `cargo build -p` from here cannot see
# it: --manifest-path names it explicitly. FIBMALLOC_REPO is pinned to $PROJECT_DIR rather than left to discovery,
# because the library resolves the repository from FIBMALLOC_REPO, then CARGO_MANIFEST_DIR's sibling, then the cwd,
# and a stale CARGO_MANIFEST_DIR in the environment would silently screen a different checkout than this runner's.
QUOTE_BIN=$CARGO_TARGET_DIR/release/fib-quote-sam
# `find_tools`, used here and by the footprint and bare stages, is defined with the other helpers at the top of
# this file: bash needs a function defined before its first call, and the footprint stage runs before this one.
QUOTE_SRC=$(find_tools || true)
QUOTE_CITE=$SCRATCH/fib-quote-build-sam.log
say "--- quote-build: cargo build --release --bin fib-quote-sam (log: $QUOTE_CITE)"
# --offline, as the other cargo stages use: this board is often without network, every dependency of the tools
# crate is already in the local registry, and a build that reaches for the network on a cached tree is a stage
# that fails for a reason unrelated to the code under test.
# Three outcomes, kept distinct: no tooling crate anywhere (normal on a lane, a skip), a crate that failed to
# build (a real defect, and a violation), and a build that produced no binary.
# QUOTE_STAGE_RC is what both citation stages take when they cannot run: 2 cleared to 0 for a missing tooling
# crate (a skip, already recorded in $SUMMARY above), 1 for a build failure (a violation that must stop the
# pipeline). Collapsing the two would either hide a broken build on a lane or turn every lane red.
QUOTE_AVAILABLE=0
QUOTE_STAGE_RC=0
if [ -z "$QUOTE_SRC" ]; then
  # Two different absences, and the remedy differs, so they are reported differently. An explicit FIB_TOOLS that
  # does not name a crate is a mistake in the caller's environment and the fix is to correct that variable; a
  # tree that simply has no tooling crate beside or above it is the normal shape of a library worktree, where no
  # value of FIB_TOOLS is wrong and the path has to be supplied. Printing the second message for the first case
  # sends a reader to look for a missing crate that is present.
  if [ -n "${FIB_TOOLS:-}" ]; then
    say "    quote-build -> NOT AVAILABLE, FIB_TOOLS=$FIB_TOOLS has no Cargo.toml."
    say "      the variable was set explicitly and is honoured rather than searched around; point it at the"
    say "      fibmalloc-sam-tools crate or unset it to use discovery."
    printf '%s\n' "CITATIONS SKIPPED: FIB_TOOLS=$FIB_TOOLS does not name a cargo crate" >> "$SUMMARY"
  else
    say "    quote-build -> NOT AVAILABLE, no fibmalloc-sam-tools beside $PROJECT_DIR or above it."
    say "      the screen is a separate crate; a library worktree without it cannot run it."
    say "      export FIB_TOOLS=/path/to/fibmalloc-sam-tools and re-run, or run the gates from the workspace root."
    printf '%s\n' "CITATIONS SKIPPED: tooling crate fibmalloc-sam-tools not found from $PROJECT_DIR" >> "$SUMMARY"
  fi
  QUOTE_STAGE_RC=2
elif cargo build --release --offline --manifest-path "$QUOTE_SRC/Cargo.toml" --bin fib-quote-sam \
    -j $JOBS > "$QUOTE_CITE" 2>&1 && [ -x "$QUOTE_BIN" ]; then
  say "    quote-build -> ok $QUOTE_BIN"
  QUOTE_AVAILABLE=1
else
  say "    quote-build -> VIOLATION, the citation screen could not be built; NO citation was checked."
  tail -12 "$QUOTE_CITE" | sed -e 's/^/      /' | tee -a "$SUMMARY"
  printf '%s\n' "CITATIONS ABORTED: fib-quote-sam build failed, $QUOTE_BIN missing" >> "$SUMMARY"
  QUOTE_STAGE_RC=1
fi

# Both stages read the same rc 2, which now means two different things, so it is split by the message the tool
# wrote rather than by the number. `upstream tree not found` is the genuine skip the branch was written for. The
# rest are vacuity: the screen ran and found nothing it could check, which `is_vacuous` refuses to call a pass.
# Clearing those to 0 here would reproduce, one level up, the exact defect the port was hardened against.
# Reads the stage's log on stdin so a whole-tree log is not slurped into a shell variable.
cite_skip_reason() {
  if grep -Fq "upstream tree not found" 2>/dev/null; then
    echo upstream
  else
    echo vacuous
  fi
}

CITEST_LOG=$SCRATCH/fib-cite-selftest-sam.log
say "--- citation selftest: does the quote screen actually catch a fabrication? (log: $CITEST_LOG)"
if [ "$QUOTE_AVAILABLE" -eq 0 ]; then
  : > "$CITEST_LOG"
  if [ "$QUOTE_STAGE_RC" -eq 2 ]; then
    say "    citation selftest -> SKIPPED with the citations stage, screen unavailable."
  else
    say "    citation selftest -> NOT RUN, the screen failed to build."
  fi
  CITEST_RC=$QUOTE_STAGE_RC
  CITEST_RAN=0
else
  FIBMALLOC_REPO="$PROJECT_DIR" "$QUOTE_BIN" --selftest > "$CITEST_LOG" 2>&1
  CITEST_RC=$?
  CITEST_RAN=1
fi
if [ "$CITEST_RAN" -eq 0 ]; then
  # Already reported above, with the reason. Asserting a violation here would blame the screen for behaviour it
  # never exhibited, which is a statement about a run that never happened.
  if [ "$CITEST_RC" -eq 2 ]; then
    CITEST_RC=0
  fi
elif [ "$CITEST_RC" -eq 0 ]; then
  say "    citation selftest -> ok $(tail -1 "$CITEST_LOG")"
elif [ "$CITEST_RC" -eq 2 ] && [ "$(cite_skip_reason < "$CITEST_LOG")" = upstream ]; then
  say "    citation selftest -> SKIPPED with the citations stage, upstream tree absent."
  CITEST_RC=0
  CITEST_RAN=0
else
  say "    citation selftest -> VIOLATION, the quote screen no longer behaves as documented"
  tail -6 "$CITEST_LOG" | sed -e 's/^/      /' | tee -a "$SUMMARY"
fi

# RETIRED 2026-12-17: the cited-line drift stage. It compared each cited line's text against a per-citation
# blame baseline, which sounds precise and was not. Its own header admitted two limits: only the FIRST citation
# on a line is read, and the bare `:NNN` continuation form is not collected at all. This corpus uses the
# continuation form constantly (`runs.rs:513`, `:516`), so a repair pass that shifted a range's start but not
# its end, or a cluster whose second number was stale, reported `drifted=0` while the prose was wrong. The gate
# was green at exactly the moment it was introducing defects: it scored my own bulk coordinate repair as clean
# and then needed hand-auditing to find nine broken clusters it had never looked at. A check that cannot see
# most of the construct it guards is worse than none, because it manufactures confidence. The replacement is a
# Rust citation audit in `fibmalloc-core/tests` that parses whole clusters, range starts and continuations
# included, and reports the coordinates a citation should now hold rather than just flagging one as wrong.
CITE_LOG=$SCRATCH/fib-citations-sam.log
say "--- citations: fib-quote-sam --full (log: $CITE_LOG)"
CITE_RAN=1
if [ "$QUOTE_AVAILABLE" -eq 0 ]; then
  : > "$CITE_LOG"
  CITE_RC=$QUOTE_STAGE_RC
  CITE_CHECKED=0
  CITE_MISMATCH=0
  CITE_RAN=0
else
  # --full, not the bare invocation. A bare run prints only the summary line, so the `grep -E '^QUOTE_MISMATCH'`
  # below and the QUOTE_MISMATCH/OUT_OF_RANGE verdicts in the `rc >= 128` and violation arms would find nothing,
  # and a log that names no offending line reads as "the counts moved but nobody can say where".
  FIBMALLOC_REPO="$PROJECT_DIR" "$QUOTE_BIN" --full > "$CITE_LOG" 2>&1
  CITE_RC=$?
fi
CITE_CHECKED=$(tail -1 "$CITE_LOG" | grep -oE '[0-9]+ citations' | grep -oE '[0-9]+' || true)
CITE_CHECKED=${CITE_CHECKED:-0}
CITE_MISMATCH=$(tail -1 "$CITE_LOG" | grep -oE 'quote_mismatch=[0-9]+' | grep -oE '[0-9]+' || true)
CITE_MISMATCH=${CITE_MISMATCH:-0}
if [ "$CITE_RC" -eq 0 ] && grep -qF 'check-citations: ADVISORY' "$CITE_LOG" 2>/dev/null; then
  # The stage is green because the screen withheld its verdict, not because the tree is clean. Saying `ok` here
  # would make an advisory run indistinguishable from a real pass in the one log a later reader trusts, which is
  # the defect the citations_checked field exists to prevent, one level up. The findings are named instead.
  say "    citations -> REPORTED (advisory), $(tail -1 "$CITE_LOG")"
  say "      findings are reported, not enforced: advisory is the default (set FIBMALLOC_CITATION_STRICT=1)."
  grep -E '^OUT_OF_RANGE' "$CITE_LOG" | head -10 | sed -e 's/^/      /'
  grep -E '^QUOTE_MISMATCH' "$CITE_LOG" | head -12 | sed -e 's/^/      /'
  printf '%s\n' "CITATIONS ADVISORY: findings reported, not enforced (advisory default; FIBMALLOC_CITATION_STRICT=1 enforces)" >> "$SUMMARY"
elif [ "$CITE_RC" -eq 0 ]; then
  say "    citations -> ok $(tail -1 "$CITE_LOG")"
  if [ "$CITE_MISMATCH" -ne 0 ]; then
    say "    quotes -> $CITE_MISMATCH backticked identifier(s) not on or near the cited line (informational)."
    grep -E "^QUOTE_MISMATCH" "$CITE_LOG" | head -12 | sed -e 's/^/      /'
  fi
elif [ "$CITE_RAN" -eq 0 ]; then
  # The screen could not run at all, which the quote-build stage already reported with its own remedy line.
  # Stating it again here keeps the stage's own line from reading as a silent pass in a log that is grep'd by eye.
  # A skip (rc 2, no crate on a lane) clears to 0; a build failure (rc 1) stays and fails the pipeline.
  if [ "$CITE_RC" -eq 2 ]; then
    say "    citations -> SKIPPED with quote-build, screen unavailable; NO citation was checked."
    CITE_RC=0
  else
    say "    citations -> NOT RUN, the screen failed to build; NO citation was checked."
  fi
elif [ "$CITE_RC" -eq 2 ]; then
  # One number, two meanings. The shell script could only reach 2 for an absent upstream or an empty document
  # list; the port also reaches it when the corpus yielded nothing it could compare, and that is a statement about
  # the corpus, not about the tree. Reporting the UPSTREAM remedy for it would send a reader off to fix a
  # directory that is already there, which is how a vacuous screen stays unfixed.
  if [ "$(cite_skip_reason < "$CITE_LOG")" = upstream ]; then
    say "    citations -> SKIPPED, vendored upstream tree absent; NO citation was checked."
    say "      export UPSTREAM=/path/to/fibmalloc-upstream-sam and re-run; citations=0 with 0 checked is not a pass."
    printf '%s\n' "CITATIONS SKIPPED: upstream tree not found from $PROJECT_DIR" >> "$SUMMARY"
    CITE_RC=0
  else
    say "    citations -> VACUOUS, the screen ran and compared nothing; this is not a pass."
    say "      $(tail -1 "$CITE_LOG")"
    printf '%s\n' "CITATIONS VACUOUS: no citation or span was available to check under $PROJECT_DIR" >> "$SUMMARY"
    CITE_RC=1
  fi
elif [ "$CITE_RC" -ge 128 ]; then
  # A stage that was killed is not a stage that found violations. The else arm below mapped every nonzero
  # rc except 2 onto "out-of-range citation(s)", and a signal death returns 128+signum, so rc=137 (SIGKILL)
  # was reported as a citation failure. Chicken hit this under a full gate run and got sent looking for
  # OUT_OF_RANGE lines that did not exist: the log had none, and citations_checked printed 0 because tail -1
  # of the log caught an UNVENDORED notice instead of the summary line. Reported as its own failure mode so
  # the remedy (re-run, or reduce concurrency) is obvious rather than a phantom citation hunt.
  sig=$((CITE_RC - 128))
  say "    citations -> ABORTED, the checker died on signal $sig (rc=$CITE_RC); NO conclusion about citations."
  say "      the stage did not finish; its findings are unknown, not clean and not violated. Re-run it alone."
  grep -E "^OUT_OF_RANGE|^QUOTE_MISMATCH" "$CITE_LOG" | head -6 | sed -e 's/^/      /'
  printf '%s\n' "CITATIONS ABORTED: checker killed by signal $sig (rc=$CITE_RC) after $CITE_CHECKED citations" >> "$SUMMARY"
  CITE_RC=1
else
  say "    citations -> VIOLATION, out-of-range citation(s)"
  grep -E "^OUT_OF_RANGE" "$CITE_LOG" | head -10 | sed -e 's/^/      /' | tee -a "$SUMMARY"
  tail -1 "$CITE_LOG" | sed -e 's/^/      /' | tee -a "$SUMMARY"
  CITE_RC=1
fi

BARE_LOG=$SCRATCH/fib-bare-citations-sam.log
say "--- bare citations: fib-bare-sam (log: $BARE_LOG)"
# PORTED 2026-12-19: this stage execs `fib-bare-sam` in place of the shell checker, exactly as the two citation
# stages exec `fib-quote-sam`. The shell's tokenizer held at most one coordinate per token and examined only the
# first cluster on a line, so a stale number in the tail of a multi-coordinate cluster was invisible to it. The port
# reads every cluster and every span coordinate, so its citation count is a strict superset of the shell's (6270
# against 6257 on the captured tree) while its fatal `range_fail` count agrees exactly - pinned by
# `cli_default_sweep_satisfies_the_runner_contract_sam` against the shell's own captured log in
# `fibmalloc-sam-tools/tests/data/bare-shell-sam.log`. Existence only, as before: neither tool can say the cited
# line still *says* what the prose claims, which is lesson 30a's point.
BARE_BIN=$CARGO_TARGET_DIR/release/fib-bare-sam
BARE_SRC=$(find_tools || true)
BARE_BUILD=$SCRATCH/fib-bare-build-sam.log
# Absent tooling crate is the normal shape of a library worktree, so it skips; a crate that fails to build is a
# defect, so it is a violation. Collapsing the two would hide a broken build or redden every lane for an absence.
BARE_AVAILABLE=0
if [ -z "$BARE_SRC" ]; then
  : > "$BARE_LOG"
  BARE_RC=0
  say "    bare citations -> NOT AVAILABLE, no fibmalloc-sam-tools beside $PROJECT_DIR or above it."
  printf '%s\n' "BARE CITATIONS SKIPPED: tooling crate fibmalloc-sam-tools not found from $PROJECT_DIR" >> "$SUMMARY"
elif cargo build --release --offline --manifest-path "$BARE_SRC/Cargo.toml" --bin fib-bare-sam \
    -j $JOBS > "$BARE_BUILD" 2>&1 && [ -x "$BARE_BIN" ]; then
  BARE_AVAILABLE=1
  FIBMALLOC_REPO="$PROJECT_DIR" "$BARE_BIN" > "$BARE_LOG" 2>&1
  BARE_RC=$?
else
  : > "$BARE_LOG"
  BARE_RC=1
  say "    bare citations -> VIOLATION, fib-bare-sam could not be built; NO citation was checked."
  tail -12 "$BARE_BUILD" | sed -e 's/^/      /' | tee -a "$SUMMARY"
  printf '%s\n' "BARE CITATIONS ABORTED: fib-bare-sam build failed, $BARE_BIN missing" >> "$SUMMARY"
fi
# Denominators, not just a verdict: `bare_citations=0` on its own cannot tell "44 files, 6270 citations, none
# stale" from "the scanner matched nothing". Same reasoning as citations_checked above.
BARE_CHECKED=$(tail -1 "$BARE_LOG" | grep -oE '[0-9]+ citation\(s\)' | grep -oE '[0-9]+' || true)
BARE_CHECKED=${BARE_CHECKED:-0}
BARE_FILES=$(tail -1 "$BARE_LOG" | grep -oE '[0-9]+ file\(s\) scanned' | grep -oE '[0-9]+' || true)
BARE_FILES=${BARE_FILES:-0}
if [ "$BARE_AVAILABLE" -ne 1 ]; then
  : # already reported above: the skip left BARE_RC 0, a failed build left it 1
elif [ "$BARE_RC" -eq 0 ] && grep -qF 'check-bare-citations: ADVISORY' "$BARE_LOG" 2>/dev/null; then
  # Same rule as the citations stage: a forgiven verdict is reported as forgiven, never as ok.
  say "    bare citations -> REPORTED (advisory), $(tail -1 "$BARE_LOG")"
  say "      findings are reported, not enforced: advisory is the default (set FIBMALLOC_CITATION_STRICT=1)."
  grep -E '^RANGE_FAIL' "$BARE_LOG" | head -10 | sed -e 's/^/      /'
  printf '%s\n' "BARE CITATIONS ADVISORY: findings reported, not enforced (advisory default; FIBMALLOC_CITATION_STRICT=1 enforces)" >> "$SUMMARY"
elif [ "$BARE_RC" -eq 0 ]; then
  say "    bare citations -> ok $(tail -1 "$BARE_LOG")"
elif [ "$BARE_RC" -eq 2 ]; then
  # Exit 2 from the binary means the environment or the scanner, not the code: upstream missing, or a sweep that
  # opened files and found zero citations. Loud skip, same shape as citations above.
  say "    bare citations -> SKIPPED, rc=2; NO bare citation was range-checked."
  tail -2 "$BARE_LOG" | sed -e 's/^/      /'
  printf '%s\n' "BARE CITATIONS SKIPPED: rc=2 with $BARE_FILES files scanned and $BARE_CHECKED citations" >> "$SUMMARY"
  BARE_RC=0
elif [ "$BARE_RC" -ge 128 ]; then
  sig=$((BARE_RC - 128))
  say "    bare citations -> ABORTED, the checker died on signal $sig (rc=$BARE_RC); NO conclusion."
  printf '%s\n' "BARE CITATIONS ABORTED: signal $sig after $BARE_CHECKED citations" >> "$SUMMARY"
  BARE_RC=1
else
  say "    bare citations -> VIOLATION, citation(s) pointing past every file they could mean"
  grep -E "^RANGE_FAIL" "$BARE_LOG" | head -10 | sed -e 's/^/      /' | tee -a "$SUMMARY"
  tail -1 "$BARE_LOG" | sed -e 's/^/      /' | tee -a "$SUMMARY"
  BARE_RC=1
fi

# Module reachability: a file that no `mod` declaration names is a file rustc never opens, and a
# "check passed" result says absolutely nothing about it. Phase 4 nearly shipped a 976-line arena.rs on
# exactly that basis - the lane reported 0 errors in 3.08s and was telling the truth, while lib.rs had no
# `pub mod arena;`, so the compiler had not read one line of the file. Reachable means declared by name
# (`mod x;`) or by path (`#[path = "x_test.rs"]`), the latter being this crate's test-module convention.
orphans=()
for f in fibmalloc-core/src/*.rs; do
  base=$(basename "$f" .rs)
  [ "$base" = lib ] && continue
  if grep -qE "^[[:space:]]*(pub(\([^)]*\))?[[:space:]]+)?mod[[:space:]]+${base}[[:space:]]*;" fibmalloc-core/src/*.rs 2>/dev/null; then
    continue
  fi
  if grep -qE "path[[:space:]]*=[[:space:]]*\"[^\"]*${base}\.rs\"" fibmalloc-core/src/*.rs 2>/dev/null; then
    continue
  fi
  orphans+=("$base")
done
ORPHAN_RC=0
if [ "${#orphans[@]}" -gt 0 ]; then
  printf '%s\n' "${orphans[@]}" > "$SCRATCH/fib-orphan-sam.log"
  say "    orphan-modules -> VIOLATION, not reachable from lib.rs: ${orphans[*]}"
  say "      rustc never compiled these, so every green stage above is silent about that code."
  say "      declare \`pub mod <name>;\` in fibmalloc-core/src/lib.rs, or delete the file."
  ORPHAN_RC=1
else
  say "    orphan-modules -> ok, every file in fibmalloc-core/src is in the module graph"
fi

# Content pins for cited files. The citations stage above proves a cited line NUMBER is in range; it cannot
# prove the line still says what the prose quotes, because it only ever knows the file exists. That gap is
# not theoretical: refreshing probes-sam/arena-wip-sam.rs from 823 to 1048 lines left every `:780-782`
# citation in range while deleting the assertion those citations quote, and the pipeline stayed green. For a
# pinned upstream header a bounds test is enough (the tree is checked out at a fixed commit); for a file under
# active edit it is not, so those files get a line-count pin in scripts/pins-sam.txt and a mismatch is fatal.
PINS=$PROJECT_DIR/scripts/pins-sam.txt
PINS_RC=0
if [ -f "$PINS" ]; then
  drifted=""
  while read -r pfile pcount _; do
    case "$pfile" in ''|'#'*) continue;; esac
    if [ ! -f "$PROJECT_DIR/$pfile" ]; then
      drifted="$drifted $pfile(missing,was:$pcount)"
      continue
    fi
    actual=$(wc -l < "$PROJECT_DIR/$pfile" | tr -d ' ')
    [ "$actual" = "$pcount" ] || drifted="$drifted $pfile($pcount->$actual)"
  done < "$PINS"
  if [ -n "$drifted" ]; then
    say "    pins -> VIOLATION, cited file content shifted:$drifted"
    say "      a citation into these files names a line range. The range is probably still in bounds and"
    say "      now quotes different text, which the citations stage cannot detect. Re-read every doc that"
    say "      cites the file (grep docs-sam for the basename) before updating scripts/pins-sam.txt."
    PINS_RC=1
  else
    say "    pins -> ok, $(grep -cvE '^\s*(#|$)' "$PINS") cited files match their pinned line counts"
  fi
else
  say "    pins -> ok, no pins manifest (scripts/pins-sam.txt absent)"
fi

# Coordination: lanes work in separate git worktrees on one repo, so git cannot see that two of them are editing
# the same file at the same time. That is not hypothetical: the arena lane reported fixing citations in a doc the
# coordinator was editing at that moment, and reported line numbers that existed only in its own uncommitted copy.
# A content gate cannot catch either, because the state is gone by the time any gate runs. So the state is made
# durable in scripts/locks-sam.sh and pasted here, in the same literal line a lane must produce to be believed.
LOCKS=$PROJECT_DIR/scripts/locks-sam.sh
LOCKS_RC=0; COLLISIONS=0; STALE_LANES=0; LOCKS_RAN=0
if [ -x "$LOCKS" ] || [ -f "$LOCKS" ]; then
  say "--- coordination: scripts/locks-sam.sh board (one ball: only one lane claims at a time, set up to SET_MAX)"
  BOARD_LOG=$SCRATCH/fib-board-sam.log
  bash "$LOCKS" board > "$BOARD_LOG" 2>&1; BOARD_RC=$?
  sed -e 's/^/      /' "$BOARD_LOG" | tail -8
  # Absence of the summary line means the stage never measured anything, which is a failure rather than a pass:
  # a coordination field of 0 taken from a board that errored is the checked-nothing bug wearing a new coat.
  if grep -q 'collisions=' "$BOARD_LOG"; then
    LOCKS_RAN=1
    COLLISIONS=$(grep -oE 'collisions=[0-9]+' "$BOARD_LOG" | tail -1 | grep -oE '[0-9]+$' || true)
    COLLISIONS=${COLLISIONS:-0}
    STALE_LANES=$(grep -oE 'stale_lanes=[0-9]+' "$BOARD_LOG" | tail -1 | grep -oE '[0-9]+$' || true)
    STALE_LANES=${STALE_LANES:-0}
    if [ "$COLLISIONS" -ne 0 ]; then
      say "    coordination -> VIOLATION, $COLLISIONS file(s) dirty in more than one lane at once"
      grep -E '^(COLLISION|UNCLAIMED-COLLISION)' "$BOARD_LOG" | sed -e 's/^/      /' | tee -a "$SUMMARY"
      LOCKS_RC=1
    else
      say "    coordination -> ok, no file claimed or dirtied by two lanes (stale_lanes=$STALE_LANES)"
    fi
  else
    say "    coordination -> VIOLATION, board produced no summary line (rc=$BOARD_RC), collisions unknown"
    tail -4 "$BOARD_LOG" | sed -e 's/^/      /' | tee -a "$SUMMARY"
    LOCKS_RC=1
  fi
else
  # A register that is not installed cannot enforce anything, so this must not read as clean.
  say "    coordination -> VIOLATION, scripts/locks-sam.sh absent, no lane-claim information available"
  LOCKS_RC=1
fi

# The gate suites themselves. `test --workspace` above resolves the *library* workspace (`fibmalloc-core`), because
# this script cd's into $PROJECT_DIR; the gate tests live in `fibmalloc-sam-tools`, which is a sibling of the library
# rather than a member of its workspace, so nothing in the pipeline ran them. That made every retirement proof in
# this harness optional: the 16 topology tests that are the sole durable evidence the shell footprint checker was
# replaced rather than deleted were executed only when a person remembered to run them.
GATE_LOG=$SCRATCH/fib-gate-tests-sam.log
say "--- gate_tests: cargo test on the tooling crate (log: $GATE_LOG)"
GATES_SRC=$(find_tools || true)
GATES_RAN=0
GATES_RC=0
GATE_PASSED=0
GATE_FAILED=0
if [ -z "$GATES_SRC" ]; then
  : > "$GATE_LOG"
  # Absence is a violation here, not a skip, exactly as in the footprint stage: this stage exists to prove the
  # retirement checks still run, and a stage that silently reports 0 would recreate the checked-nothing bug.
  GATES_RC=1
  say "    gate_tests -> VIOLATION, no fibmalloc-sam-tools beside $PROJECT_DIR or above it; NO gate suite ran."
  printf '%s\n' "GATE SUITES ABORTED: tooling crate fibmalloc-sam-tools not found from $PROJECT_DIR" >> "$SUMMARY"
else
  # `gate_drift_against_head_sam` is the one test excluded, and deliberately. It compares every cited line in the
  # working tree against its blob at HEAD, so it fails on any uncommitted edit that changes a cited line's content,
  # which is the ordinary state of a lane that is mid-repair. Making it fatal would mean the only way to pass the
  # gate that validates an edit is to make the edit first. It is not a weak test: run it explicitly before
  # committing, where HEAD==tree makes it compare every coordinate rather than none.
  GATES_RAN=1
  # Truncate before the run so a previous sweep's declines cannot be counted against this one, and hand the path to
  # the suite through the environment: `citation_guard` appends each declined assertion there precisely because
  # libtest swallows a passing test's stdout.
  : > "$CITE_DEV_LOG"
  FIBMALLOC_REPO="$PROJECT_DIR" FIBMALLOC_RLIB="$RLIB_PATH" FIBMALLOC_CITATION_DEV_LOG="$CITE_DEV_LOG" \
    cargo test --offline --release --no-fail-fast --manifest-path "$GATES_SRC/Cargo.toml" -j $JOBS \
      -- --skip gate_drift_against_head_sam > "$GATE_LOG" 2>&1
  GATES_RC=$?
  # Denominator, so `gate_tests=0` cannot be read as a pass when the filter matched nothing.
  GATE_SUM=$(sed -e 's/\x1b\[[0-9;]*m//g' "$GATE_LOG" | awk -F'[ ;]+' '/^test result:/{for(i=1;i<=NF;i++){if($i=="passed")p+=$(i-1);if($i=="failed")f+=$(i-1)}}END{print p+0" "f+0}')
  GATE_PASSED=${GATE_SUM% *}
  GATE_FAILED=${GATE_SUM#* }
  # How many gate binaries actually executed. cargo stops at the first failing test target unless asked
  # otherwise, so a suite that fails can mask the suites behind it: the first such run reported 202 passing
  # and simply never ran runner_gate_sam or topology_gate_sam. Counting targets catches that at any total.
  GATE_BINS=$(sed -e 's/\x1b\[[0-9;]*m//g' "$GATE_LOG" | grep -oE 'Running +tests/[a-z_]+_gate_sam\.rs' | tr -d ' ' | sort -u | wc -l)
  GATE_BINS=${GATE_BINS:-0}
  if [ "$GATES_RC" -ge 128 ]; then
    # A killed suite finished nothing; its findings are unknown rather than clean.
    say "    gate_tests -> ABORTED, cargo test died on signal $((GATES_RC - 128)) (rc=$GATES_RC); NO conclusion."
    printf '%s\n' "GATE SUITES ABORTED: cargo test killed by signal $((GATES_RC - 128))" >> "$SUMMARY"
    GATES_RC=1
  elif [ "$GATES_RC" -ne 0 ]; then
    if [ "$GATE_PASSED" -eq 0 ] && [ "$GATE_FAILED" -eq 0 ]; then
      # rc!=0 with no test results at all means the crate never built, which is a different finding from a
      # suite failing: nothing was tested, so "0 failed" must not be read as a clean sweep.
      say "    gate_tests -> VIOLATION, the tooling crate did not build, so NO suite ran (rc=$GATES_RC)"
      grep -E '^(error|error\[)' "$GATE_LOG" | head -12 | sed -e 's/^/      /' | tee -a "$SUMMARY"
    else
      say "    gate_tests -> VIOLATION, a gate suite failed ($GATE_FAILED failed of $GATE_PASSED passing)"
      grep -E '^(test .* FAILED|failures:|error\[|error:)' "$GATE_LOG" | head -20 | sed -e 's/^/      /' | tee -a "$SUMMARY"
    fi
    GATES_RC=1
  elif [ "$GATE_BINS" -lt 7 ]; then
    # Seven gate suites exist. Fewer than seven ran, so the count below describes a partial sweep even if it
    # is large enough to clear the floor, and a partial sweep is not evidence about the suites it skipped.
    say "    gate_tests -> VIOLATION, only $GATE_BINS of 7 gate binaries ran (fail-fast or a build error masked the rest)"
    printf '%s\n' "GATE SUITES PARTIAL: $GATE_BINS of 7 binaries ran" >> "$SUMMARY"
    GATES_RC=1
  elif [ "${GATE_PASSED:-0}" -lt 200 ]; then
    # The suites total over 240 tests. A run that reports far fewer means a filter or a compile skip quietly
    # narrowed the scope, which is the checked-nothing failure mode this harness keeps having to relearn.
    say "    gate_tests -> VIOLATION, only $GATE_PASSED test(s) passed; expected the full suite set"
    printf '%s\n' "GATE SUITES SUSPECT: only $GATE_PASSED passed" >> "$SUMMARY"
    GATES_RC=1
  else
    say "    gate_tests -> ok, $GATE_PASSED passed, $GATE_FAILED failed, $GATE_BINS/7 binaries (drift-vs-HEAD excluded by design)"
    # The suite can be green because `citation_guard` declined assertions rather than because they held, which is
    # the default now: a citation finding is not fatal unless the run exports FIBMALLOC_CITATION_STRICT. That is
    # what lets a lane edit prose without a stale coordinate failing its own test run, so a plain `ok` here would
    # be the false-green this harness keeps relearning. The count comes from FIBMALLOC_CITATION_DEV_LOG, not from
    # $GATE_LOG: libtest captures a passing test's stdout and replays it only for a failure, so grepping the cargo
    # log finds nothing and reads as clean. The PIPELINE_COMPLETE fields are left alone, pinned byte for byte.
    if [ -s "$CITE_DEV_LOG" ]; then
      # Count records, not lines: an assert_eq! failure message is multi-line, so `wc -l` would report one declined
      # assertion as several and the number would be wrong in the direction that looks worse rather than better.
      GATE_ADVISORY=$(grep -c '^ADVISORY \[' "$CITE_DEV_LOG")
      GATE_ADVISORY=${GATE_ADVISORY:-0}
      say "      advisory: $GATE_ADVISORY citation assertion(s) were reported and not enforced (advisory is the default)"
      # One line per record, so a multi-line assert message cannot be shown truncated mid-count the way `head -8`
      # over raw lines would do.
      grep '^ADVISORY \[' "$CITE_DEV_LOG" | head -8 | sed -e 's/^/      /'
      printf '%s\n' "GATE SUITES ADVISORY: $GATE_ADVISORY citation assertion(s) declined, not enforced" >> "$SUMMARY"
    fi
  fi
fi

# Lint and format for the same crate, because G12 is all three: nothing gated the suites, and nothing linted or
# formatted the crate they live in. `clippy --workspace` above stops at fibmalloc-core for the same structural
# reason `test --workspace` did, and `fmt -p fibmalloc-core` names that package explicitly.
GCLIPPY_LOG=$SCRATCH/fib-gate-clippy-sam.log
GCLIPPY_RAN=0
GATE_CLIPPY=0
say "--- gate_clippy: cargo clippy on the tooling crate in a fresh target dir (log: $GCLIPPY_LOG)"
if [ -z "$GATES_SRC" ]; then
  : > "$GCLIPPY_LOG"
  GATE_CLIPPY=1
  say "    gate_clippy -> VIOLATION, no tooling crate found, so nothing could be linted."
else
  # Cold, for the reason documented at the clippy-cold stage above: a populated target dir replays fingerprints
  # and can print zero `Checking` lines, which makes rc=0 mean "nothing ran" instead of "clean".
  GCLIPPY_RAN=1
  rm -rf "$SCRATCH/fibgateclippy-sam"
  CARGO_TARGET_DIR=$SCRATCH/fibgateclippy-sam \
    cargo clippy --offline --release --manifest-path "$GATES_SRC/Cargo.toml" --all-targets -j $JOBS \
      -- -D warnings > "$GCLIPPY_LOG" 2>&1
  GATE_CLIPPY=$?
  GCLIPPY_UNITS=$(grep -cE '^ *Checking ' "$GCLIPPY_LOG" 2>/dev/null || true)
  GCLIPPY_UNITS=${GCLIPPY_UNITS:-0}
  if [ "$GCLIPPY_UNITS" -eq 0 ]; then
    say "    gate_clippy -> VIOLATION, nothing was checked, so a clean result proves nothing"
    GATE_CLIPPY=1
  elif [ "$GATE_CLIPPY" -ne 0 ]; then
    say "    gate_clippy -> VIOLATION, rc=$GATE_CLIPPY units_checked=$GCLIPPY_UNITS"
    grep -E '^(warning|error)' "$GCLIPPY_LOG" | head -12 | sed -e 's/^/      /' | tee -a "$SUMMARY"
  else
    say "    gate_clippy -> ok, units_checked=$GCLIPPY_UNITS"
  fi
fi

# A drift check, not a gate, mirroring the fmt stage above: a reformat belongs in its own deliberate commit. Kept
# out of the fatal list for that reason, and reported separately so the core fmt field still means the core crate.
# An absent tooling crate leaves this at 0, which reads as "not run" rather than "clean": gate_tests_ran and
# gate_clippy_ran carry the absence, and both gate the verdict, so no log can mistake the two states.
say "--- gate_fmt: cargo fmt --check on the tooling crate (not fatal)"
GATE_FMT=0
if [ -n "$GATES_SRC" ]; then
  if ! cargo fmt --manifest-path "$GATES_SRC/Cargo.toml" -- --check > "$SCRATCH/fib-gate-fmt-sam.log" 2>&1; then
    say "    gate_fmt: DRIFT, cargo fmt --check is not clean (not fatal)"
    # Routed through `say`, not piped straight to tee: a raw pipeline ends with whatever terminator the joiner
    # leaves, and an unterminated line lets the next thing printed run onto it. The assertions line did exactly
    # that before this was fixed. `paste -sd` joins with a space and still terminates the last line.
    GATE_FMT_FILES=$(grep -oE '[a-z_0-9]+\.rs' "$SCRATCH/fib-gate-fmt-sam.log" | sort -u | head -6 | paste -sd' ' -)
    say "      files: $GATE_FMT_FILES"
    GATE_FMT=1
  else
    say "    gate_fmt: clean"
  fi
fi

# `citations` keeps its old meaning (the stage's return code) so anything already parsing it still works, and
# `citations_checked` is the new field that makes a skip visible: 0 alongside citations=0 means nothing was
# verified, which is the state every lane was previously reporting as green.
say "=== assertions: no-gcc/wild=$NOGCC_RC clippy-cold=$COLD_RC doc=$DOC_RC features=$FEAT_RC fmt=$FMT_RC footprint=$FOOT_RC banner=$BANNER_RC citations=$CITE_RC citations_checked=$CITE_CHECKED cite_selftest=$CITEST_RC cite_selftest_ran=$CITEST_RAN bare_citations=$BARE_RC bare_checked=$BARE_CHECKED bare_files=$BARE_FILES orphan=$ORPHAN_RC pins=$PINS_RC coordination=$LOCKS_RC coordination_ran=$LOCKS_RAN collisions=$COLLISIONS stale_lanes=$STALE_LANES gate_tests=$GATES_RC gate_tests_ran=$GATES_RAN gate_tests_passed=$GATE_PASSED gate_clippy=$GATE_CLIPPY gate_clippy_ran=$GCLIPPY_RAN gate_fmt=$GATE_FMT ==="
FAIL=0
for rc in "$TEST_RC" "$CLIPPY_RC" "$RELEASE_RC" "$NOGCC_RC" "$COLD_RC" "$DOC_RC" "$FEAT_RC" "$FOOT_RC" "$BANNER_RC" "$CITE_RC" "$CITEST_RC" "$BARE_RC" "$ORPHAN_RC" "$PINS_RC" "$LOCKS_RC" "$GATES_RC" "$GATE_CLIPPY"; do
  [ "$rc" -eq 0 ] || FAIL=1
done
[ "$LOCKS_RAN" -eq 1 ] || { say "    coordination stage did not produce a board -> not a pass"; FAIL=1; }
# Same shape as the coordination guard, and the same reason: `gate_tests=0` is the value a stage reports when it
# found nothing to run, so the return code alone cannot distinguish a green sweep from no sweep. The port mirrors
# this in `Verdicts::all_passed`, and `gate_suites_must_have_actually_run_sam` pins that it stays load-bearing.
[ "$GATES_RAN" -eq 1 ] || { say "    gate_tests stage did not execute a suite -> not a pass"; FAIL=1; }
[ "$GCLIPPY_RAN" -eq 1 ] || { say "    gate_clippy stage did not lint the tooling crate -> not a pass"; FAIL=1; }
if [ "$FAIL" -ne 0 ]; then
  say "GATES: FAILED"
  say "PIPELINE_COMPLETE test=$TEST_RC clippy=$CLIPPY_RC release=$RELEASE_RC linker=$NOGCC_RC clippy_cold=$COLD_RC doc=$DOC_RC features=$FEAT_RC fmt=$FMT_RC footprint=$FOOT_RC banner=$BANNER_RC citations=$CITE_RC citations_checked=$CITE_CHECKED cite_selftest=$CITEST_RC cite_selftest_ran=$CITEST_RAN bare_citations=$BARE_RC bare_checked=$BARE_CHECKED bare_files=$BARE_FILES orphan=$ORPHAN_RC pins=$PINS_RC coordination=$LOCKS_RC coordination_ran=$LOCKS_RAN collisions=$COLLISIONS stale_lanes=$STALE_LANES gate_tests=$GATES_RC gate_tests_ran=$GATES_RAN gate_tests_passed=$GATE_PASSED gate_clippy=$GATE_CLIPPY gate_clippy_ran=$GCLIPPY_RAN gate_fmt=$GATE_FMT assertions=FAILED"
  exit 1
fi
say "GATES: all passed (fmt drift is reported but not fatal)"
# The success line previously omitted fmt and banner, so a log reading of the passing form could not
# tell whether those stages had run at all. Both lines now carry the identical field set.
say "PIPELINE_COMPLETE test=$TEST_RC clippy=$CLIPPY_RC release=$RELEASE_RC linker=$NOGCC_RC clippy_cold=$COLD_RC doc=$DOC_RC features=$FEAT_RC fmt=$FMT_RC footprint=$FOOT_RC banner=$BANNER_RC citations=$CITE_RC citations_checked=$CITE_CHECKED cite_selftest=$CITEST_RC cite_selftest_ran=$CITEST_RAN bare_citations=$BARE_RC bare_checked=$BARE_CHECKED bare_files=$BARE_FILES orphan=$ORPHAN_RC pins=$PINS_RC coordination=$LOCKS_RC coordination_ran=$LOCKS_RAN collisions=$COLLISIONS stale_lanes=$STALE_LANES gate_tests=$GATES_RC gate_tests_ran=$GATES_RAN gate_tests_passed=$GATE_PASSED gate_clippy=$GATE_CLIPPY gate_clippy_ran=$GCLIPPY_RAN gate_fmt=$GATE_FMT"

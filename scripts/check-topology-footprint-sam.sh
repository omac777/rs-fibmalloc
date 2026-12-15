#!/usr/bin/env bash
# Prove the topology tables are emitted once, not copied per use site, and that their sizes match the
# structures they are derived from.
#
# Motivation: `TOPOLOGY`, `LAYOUTS`, `RANKS` and `YIELDS` are `static` rather than `const` precisely
# because a `const` item is inlined at every use site. FibShape alone is 10,300 bytes, so getting this
# wrong would multiply read-only data and pollute cache. No unit test can observe it, because within one
# translation unit the compiler is free to merge either way. The linker's output is the real evidence, so
# this script reads it directly instead of asserting a proxy.
#
# It also pins LAYOUTS to 4 * 70, which is the fixed stride the deferred ELF inspector needs in order to
# walk __fib_layouts the way upstream's does. If FibLayout ever changes size, the inspector's offset
# table silently becomes wrong, and this is the check that catches it at gate time.
#
# Usage: scripts/check-topology-footprint-sam.sh [path-to-rlib]
set -euo pipefail

# Resolved from PATH rather than a toolchain-relative path: this nightly ships rustc and clippy-driver but
# not llvm-objdump, whereas the Fedora package provides it at /usr/bin.
OBJDUMP=${OBJDUMP:-$(command -v llvm-objdump || command -v objdump || true)}
REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
RLIB=${1:-${CARGO_TARGET_DIR:-$REPO/target}/release/libfibmalloc_core.rlib}

if [[ ! -f "$RLIB" ]]; then
    echo "no rlib at $RLIB; build first:" >&2
    echo "  MITTS=/home/fedora/mitts/target/release/mitts mitts build -v --release" >&2
    exit 1
fi
if [[ -z "$OBJDUMP" ]]; then
    echo "neither llvm-objdump nor objdump found on PATH" >&2
    exit 1
fi

WORK=$(mktemp -d "${TMPDIR:-/tmp}/fib-footprint-XXXXXX")
trap 'rm -rf "$WORK"' EXIT
ar x "$RLIB" -C "$WORK" 2>/dev/null || (cd "$WORK" && ar x "$RLIB")
OBJ=$(find "$WORK" -name '*-cgu.0.rcgu.o' | head -1)
[[ -n "$OBJ" ]] || { echo "no codegen object inside $RLIB" >&2; exit 1; }

# `--section-headers` prints "Idx Name Size VMA ...", so the size is field 3 once the section name
# (which has no spaces) is accounted for. bash arithmetic on a 0x-prefixed literal keeps this portable,
# unlike awk's strtonum which is a gawk extension.
SECTIONS=$("$OBJDUMP" --section-headers "$OBJ")

declare -A WANT=( [TOPOLOGY]=10300 [LAYOUTS]=280 [RANKS]=512 [YIELDS]=338 )
fail=0
printf '%-10s %-6s %-7s %-7s %s\n' TABLE COPIES BYTES EXPECT VERDICT
for name in TOPOLOGY LAYOUTS RANKS YIELDS; do
    # One section per static means one emitted copy. Names are mangled, so match the trailing identifier.
    # A duplicate would show up as a second matching line.
    mapfile -t lines < <(printf '%s\n' "$SECTIONS" | grep -E "\.rodata\.[^ ]*${name}[[:space:]]" || true)
    copies=${#lines[@]}
    bytes=0
    if (( copies > 0 )); then
        hex=$(awk '{ print $3 }' <<< "${lines[0]}")
        bytes=$(( 0x$hex ))
    fi
    expect=${WANT[$name]}
    if (( copies == 1 && bytes == expect )); then verdict="ok"; else verdict="FAIL"; fail=1; fi
    printf '%-10s %-6s %-7s %-7s %s\n' "$name" "$copies" "$bytes" "$expect" "$verdict"
done

echo
echo "rlib: $RLIB"
echo "expectations derived from: fibmalloc-core/src/topology.rs (repr(C) sizes, asserted by unit tests)"
echo "  TOPOLOGY = sizeof(FibShape) = 10300, matching sizeof(__fib_shape)"
echo "  LAYOUTS  = 4 * sizeof(FibLayout) = 4 * 70 = 280, the inspector's fixed stride"
echo "  RANKS    = FIB_UNITS + 1 = 512;  YIELDS = 13 * 13 * 2 = 338"
exit $fail

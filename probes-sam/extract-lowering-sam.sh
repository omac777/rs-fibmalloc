#!/usr/bin/env bash
# Per-variant lowering audit for gate-strength-sam.
#
# Why this exists: the litmus is generic over (OWNER_BAR, BORROWER_BAR, MODE), so every variant is a
# separate monomorph. A measured "zero overlaps" only means something if the barrier under test is
# actually (a) present in the binary, (b) inside the hot loop, and (c) ordered between the publish
# store and the poll load. If the compiler sank or dropped it, the variant tested the unfenced pair
# and the zero is a false negative. So placement is read off the disassembly here, not assumed from
# the Rust source.
#
# For each thread closure of each litmus monomorph, this prints the ordered sequence of the memory
# instructions that define the window: the publish store, the barrier(s), and the poll load.
#
# usage: ./extract-lowering-sam.sh <binary>
set -uo pipefail
BIN=${1:?usage: extract-lowering-sam.sh <binary>}
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

# All symbol start addresses, sorted, so we can bound each function body.
nm --defined-only "$BIN" 2>/dev/null | awk '$2=="t"||$2=="T"{print $1}' | sort -u > "$TMP/addrs"
objdump -d --no-show-raw-insn "$BIN" > "$TMP/dis" 2>/dev/null || { echo "objdump failed" >&2; exit 1; }

nm -C --defined-only "$BIN" 2>/dev/null | grep "begin_short_backtrace::<gate_strength_sam::litmus" | sort -k1,1 |
while read -r addr _ sym; do
    key=$(printf '%s' "$sym" | sed -n 's/.*litmus<\([0-9]*\), \([0-9]*\), \([0-9]*\)>.*closure#\(.\).*/\1 \2 \3 \4/p')
    [ -z "$key" ] && continue
    set -- $key
    o=$1; b=$2; m=$3; which=$4
    end=$(awk -v a="$addr" 'BEGIN{p=-1} {if(p>=0 && strtonum("0x"$0) > strtonum("0x"a)) {print $0; exit} p=strtonum("0x"$0)}' "$TMP/addrs")
    [ -z "$end" ] && end=$(printf '%x' $((0x$addr + 0x2000)))
    body=$(objdump -d --start-address=0x$addr --stop-address=0x$end --no-show-raw-insn "$BIN" 2>/dev/null)
    # Collapse to the ordered memory-op skeleton: sb/sd (plain stores), lb/ld (plain loads),
    # amoor/amoswap/amoadd (RMWs), fence*/pause (barriers). Branches and ALU are dropped.
    skel=$(printf '%s\n' "$body" | grep -oE '\b(sb|sh|sw|sd|lb|lbu|lh|lhu|lw|lwu|ld|amoor[a-z.]*|amoswap[a-z.]*|amoadd[a-z.]*|fence[.a-z0-9]*[[:space:]]+[a-z,]+|fence\.tso|pause)\b' \
           | sed 's/[[:space:]]\+/ /' | paste -sd' ' -)
    printf "O=%-2s B=%-2s M=%s thr=%s | %s\n" "$o" "$b" "$m" "$which" "$skel"
done

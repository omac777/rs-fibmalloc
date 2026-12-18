#!/usr/bin/env bash
# Hardware-verified RISC-V capability sweep for the Milk-V Titan (UltraRISC UR-DP1000, CP100 cores).
#
# WHY THIS EXISTS. rustc's riscv64gc default is `generic-rv64`, which enables only
# c d f m relax zaamo zalrsc zca zicsr zifencei zmmul. That set is a floor, not a description of this
# board. Nothing in the toolchain tells you which extensions the board has that are also usable from
# user space: /proc/cpuinfo advertises one set, `-C target-cpu=native` reports a second, the silicon
# decides a third, and these disagree in BOTH directions. This board executes `fence.tso` although
# cpuinfo omits ztso, and raises SIGILL on `rdcycle` although cpuinfo lists zicntr. Only running the
# instruction settles it.
#
# THE VERDICTS ARE ORTHOGONAL, and keeping them apart is the whole point of the harness. Conflating them
# produced every wrong conclusion this sweep made on its first pass:
#
#   ASM-REJECT   neither assembler can spell it with the extension enabled. A TOOLCHAIN fact that says
#                nothing about hardware. Two different causes hide here: the assembler genuinely predates
#                the extension, or the probe spelled the mnemonic wrong. Both occurred; see NOTES.
#   SIGILL       it assembled, so the encoding is real, but the CPU refused to decode it. HARDWARE fact.
#   PRIV-TRAP    it assembled and the CPU took a trap that was not an opcode-decode failure - a privileged
#                CSR or a counter the supervisor has not enabled. An OS-policy fact, not a CPU fact.
#                runner-sam.c separates this by reading si_code, which is why it exists.
#   OK           assembled and executed to the epilogue.
#
# NON-DESTRUCTIVE: writes only under this directory; one process per probe so a SIGILL cannot abort the
# sweep or damage a result already recorded.
#
# Usage:
#   ./sweep-sam.sh                 full sweep; table on stdout, assembler stderr in sweep-log-sam.txt
#   ./sweep-sam.sh --one zbb       every probe for one extension
#   ./sweep-sam.sh --one zbb:clz   a single probe
# Exit: 0 always (a SIGILL is a finding, not a failure), 2 on usage/environment error.
set -u
cd -- "$(dirname -- "$0")" || exit 2

BASE=rv64gc            # every probe assembles against this; d and c are in it so a Zcd probe has the
                       # prerequisite extensions and a failure means what it says
MARCH="$BASE"
LOG=sweep-log-sam.txt
: > "$LOG"
declare -a results=()
n_probe=0

emit() { results+=("$1|$2|$3"); }

run_one() {
  local ext=$1 name=$2 setup=$3 probe=$4
  n_probe=$((n_probe + 1))
  # Separate `local` statements: bash does not make an earlier assignment on the same `local` line visible
  # to a later one on that line, so `pre="p$n_probe"` followed by `asm="$pre.s"` in a single statement would
  # expand `$pre` empty and trip `set -u`.
  local d=.work-sam
  local pre="p$n_probe"
  local asm="$d/$pre.s" obj="$d/$pre.o" bin="$d/$pre.bin" err="$d/$pre.err"
  mkdir -p "$d"

  {
    printf '\t.text\n\t.globl probe\nprobe:\n'
    printf '\t.option push\n\t.option arch, +%s\n' "$ext"
    # `;` splits setup statements onto their own lines; GAS and the integrated assembler both accept it,
    # but keeping one instruction per line makes a rejected probe traceable to the exact instruction.
    local s
    IFS=';' read -ra parts <<< "$setup"
    for s in "${parts[@]:-}"; do
      s=${s#"${s%%[![:space:]]*}"}; [ -n "$s" ] && printf '\t%s\n' "$s"
    done
    printf '\t%s\n' "$probe"
    printf '\t.option pop\n\tli a0, 0\n\tret\n'
    printf '\t.section .data\n\t.balign 64\nbuf:\n\t.zero 256\n'
  } > "$asm"

  # Both assemblers are tried, in order, because their extension coverage differs and a name that either
  # one accepts is sufficient to reach the hardware question, which is the one that matters.
  local by=""
  if clang -c --target=riscv64-linux-gnu -march="$MARCH" -o "$obj" "$asm" 2>"$err"; then
    by=clang
  elif as -march="$MARCH" -o "$obj" "$asm" 2>>"$err"; then
    by=as
  else
    # Single-quoted so the pattern cannot close the command substitution the way a `"..."` containing a
    # `"` inside a bracket expression would. An ASM-REJECT detail is a diagnostic, not a verdict, so a
    # truncated message is fine and a broken script is not.
    local why
    why=$(grep -m1 -oE 'unrecognized instruction mnemonic|unrecognized opcode|invalid operand for instruction|error: [^,]*' "$err" | tr -d '\n' | cut -c1-70)
    emit ASM-REJECT "$ext:$name" "${why:-see $LOG}"
    cat "$err" >> "$LOG"
    rm -f "$asm" "$obj" "$bin" "$err"; return
  fi

  if ! clang -O0 --target=riscv64-linux-gnu -march="$MARCH" "$obj" runner-sam.c -o "$bin" >>"$LOG" 2>&1; then
    emit LINK-FAIL "$ext:$name" "see $LOG"
    rm -f "$asm" "$obj" "$bin" "$err"; return
  fi

  # Pinned to one core: cache-line state and CMO behaviour are per-cluster, and wandering across the
  # four CP100 cores makes a timing-sensitive probe non-reproducible.
  local out rc
  out=$("taskset" -c 2 "./$bin" 2>&1); rc=$?
  case $rc in
    0)   emit OK "$ext:$name" "$by; $probe executed" ;;
    132) emit SIGILL "$ext:$name" "$by; cpu refused the opcode" ;;
    4)   emit PRIV-TRAP "$ext:$name" "$by; ${out##*$'\n'}" ;;
    *)   emit "CRASH-$rc" "$ext:$name" "$out" ;;
  esac
  rm -f "$asm" "$obj" "$bin" "$err"
}

probes() {
  local filt=$1 ext mnemonic setup probe
  while IFS='|' read -r ext mnemonic setup probe _expect; do
    case "$ext" in ''|\#*) continue ;; esac
    [ -n "$filt" ] && [ "$ext" != "$filt" ] && [ "$ext:${mnemonic%% *}" != "$filt" ] && continue
    run_one "$ext" "${mnemonic%% *}" "$setup" "$probe"
  done < candidates.txt
}

if [ "${1:-}" = "--one" ]; then
  [ -n "${2:-}" ] || { echo "usage: $0 --one EXT|EXT:mnemonic" >&2; exit 2; }
  probes "$2"
elif [ $# -gt 0 ]; then
  echo "usage: $0 [--one EXT|EXT:mnemonic]" >&2; exit 2
else
  probes ""
fi

printf '%-11s %-22s %s\n' VERDICT EXT:MNEMONIC DETAIL
printf '%-11s %-22s %s\n' '-------' '---------:--------' '------'
for r in "${results[@]}"; do
  IFS='|' read -r v k d <<< "$r"
  printf '%-11s %-22s %s\n' "$v" "$k" "$d"
done
echo
echo "counts:"
for v in OK SIGILL PRIV-TRAP ASM-REJECT LINK-FAIL; do
  n=$(printf '%s\n' "${results[@]}" | grep -c "^$v|"); [ "$n" -gt 0 ] && printf '  %-11s %s\n' "$v" "$n"
done
echo "total probes: ${#results[@]}"
rm -rf .work-sam

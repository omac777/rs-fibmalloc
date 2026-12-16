// Reproduce the two measurements `fibmalloc-core/src/arena.rs`'s `prepare_window` depends on, on this board,
// so neither rests on recall:
//
//   (1) what a rejected `MADV_POPULATE_WRITE` actually looks like through each libc entry point, because
//       upstream's `:175` compares a *negated* errno (`== -error::out_of_memory`) and the port must not copy
//       that comparison onto a function that does not return one;
//   (2) the numeric value of the protection bits, because `arena.hpp:93` asks micron for
//       `micron::prot_read | micron::prot_write` and the port passes an integer to `region::map`.
//
// Why a probe and not a test. `prepare_window`'s madvise arm latches `populate_write` off when the advice is
// rejected, and the rejection is what `arena_test.rs` cannot force on a writable mapping on a kernel >= 5.14.
// Faking the failure inside the port would mean testing a branch the port never takes. So the *convention* is
// measured here, once, in C, and the Rust side is written to what was measured.
//
// The headline result, which is what changed the port: **both** `madvise()` and glibc's `syscall()` return -1
// and set `errno`, i.e. neither returns -22. Only micron's own inline-assembly `syscall` returns the negated
// code, and `libc::syscall` in Rust is glibc's wrapper, not that instruction. Writing upstream's comparison
// against `libc::syscall` would leave the ENOMEM arm unreachable and silently misreport a real out-of-memory
// as "kernel too old".
//
// Inert: no target builds this file, and the orphan-module gate scans only `fibmalloc-core/src`.
//
// Run:
//   gcc -O0 -o /tmp/prepare-window-sam probes-sam/prepare-window-sam.c && /tmp/prepare-window-sam
//   (riscv64-unknown-linux-gnu-gcc for the board image; nothing here is architecture-specific)
//
// Measured on this Milk-V Titan (riscv64, UltraRISC UR-DP1000, Linux 7.3.8-300.0.riscv64.omni.fc45) on
// 2026-12-16. The checks below are the regression: a libc or kernel that changes the convention fails loudly
// instead of quietly invalidating the Rust port.

#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <unistd.h>

#ifndef MADV_POPULATE_WRITE
/* The uapi name (`mman-common.h:76`), for kernels whose glibc headers predate it. */
#define MADV_POPULATE_WRITE 23
#endif

/* One system page is enough to show the convention; the port's own length gate is 4 pages, which only decides
 * whether to ask at all, not what a rejection looks like. */
#define LEN 4096

int
main(void)
{
  int fails = 0;

  /* (2) protection bits. micron defines these itself (`memory/mmap_bits.hpp:13-14`: `prot_read = 0x1`,
   * `prot_write = 0x2`), and the port hard-codes the same numbers, so they must match the platform ABI. */
  printf("PROT_READ=%d PROT_WRITE=%d OR=%d\n", PROT_READ, PROT_WRITE, PROT_READ | PROT_WRITE);
  if (PROT_READ != 1 || PROT_WRITE != 2 || (PROT_READ | PROT_WRITE) != 3) {
    printf("FAIL: the protection-bit values the port assumes are not this platform's\n");
    fails++;
  }

  /* (1) the two madvise layers, against the same rejection. A read-only mapping cannot be populated *for
   * writing*, which is the cheapest reliable rejection that does not depend on the kernel being old. */
  void *ro = mmap(NULL, LEN, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  if (ro == MAP_FAILED) {
    printf("FAIL: mmap: %s\n", strerror(errno));
    return 1;
  }

  errno = 0;
  int wrapped = madvise(ro, LEN, MADV_POPULATE_WRITE);
  int wrapped_errno = errno;

  errno = 0;
  long raw = syscall(SYS_madvise, ro, LEN, MADV_POPULATE_WRITE);
  int raw_errno = errno;

  printf("wrapper: return=%d errno=%d (%s)\n", wrapped, wrapped_errno, strerror(wrapped_errno));
  printf("glibc syscall(): return=%ld errno=%d\n", raw, raw_errno);

  /* The claim under test, and the one the port is written to: glibc translates the kernel's negated code in
   * *both* of its entry points. Neither hands back -EINVAL, so a Rust port that compares a return value against
   * -ENOMEM would have a dead branch. */
  if (wrapped != -1) {
    printf("FAIL: expected the wrapper to return -1, got %d (advice was accepted?)\n", wrapped);
    fails++;
  }
  if (raw != -1) {
    printf("FAIL: expected glibc's syscall() to return -1, got %ld; if it returns -%ld then the negated-errno\n"
           "      comparison upstream uses would work and arena.rs should be changed back\n",
      raw, raw > 0 ? 0 : -raw);
    fails++;
  }
  if (raw_errno != wrapped_errno) {
    printf("FAIL: the two entry points disagree on the code: %d vs %d\n", raw_errno, wrapped_errno);
    fails++;
  }
  /* EINVAL (22) is what this kernel returns for a populate-write against a read-only range, which is the number
   * `arena.rs` records. Any non-ENOMEM clears the latch, so a different code would not change the port's
   * behaviour, but it would make that comment stale, hence reporting it rather than asserting it. */
  if (wrapped_errno != EINVAL)
    printf("NOTE: rejection code is %d, not EINVAL=%d; arena.rs's comment should say %d\n", wrapped_errno,
      EINVAL, wrapped_errno);
  printf("errno values: EINVAL=%d ENOMEM=%d (arena.rs compares the errno read after madvise against %d)\n",
    EINVAL, ENOMEM, ENOMEM);
  if (ENOMEM != 12) {
    printf("FAIL: ENOMEM is %d, but arena.rs hard-codes 12\n", ENOMEM);
    fails++;
  }

  if (munmap(ro, LEN) != 0)
    printf("NOTE: munmap: %s\n", strerror(errno));

  printf("%s\n", fails == 0 ? "PASS: both conventions confirmed, arena.rs's constants match this platform"
                            : "FAILED: see above");
  return fails != 0;
}

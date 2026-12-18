/* Trap-classifying runner for sweep-sam.sh.
 *
 * Exit codes are chosen so the shell can tell the failure modes apart, because "the process died" is not
 * the same finding as "the CPU does not implement the instruction":
 *
 *   0    probe() returned normally: the instruction executed.
 *   132  died from SIGILL with si_code == ILL_ILLOPC: the opcode did not decode. A hardware absence.
 *   4    died from SIGILL with some other si_code, or from SIGSEGV/SIGBUS: the trap was about an
 *        ADDRESS or a privileged CSR, not the opcode. On this board a counter read that the supervisor
 *        has not enabled arrives here, which is a different conclusion from "no cycle counter".
 *   1    any other signal.
 *
 * si_code is what makes that distinction available at all. Reading only the signal number collapses
 * "not implemented" and "implemented but not permitted", and an earlier draft of this sweep did exactly
 * that, which is how a kernel counter-enable policy got published as a missing CPU feature.
 *
 * Installed by hand rather than relying on the default disposition so si_code is visible. SIGILL and
 * SIGSEGV cannot be recovered from in a portable way, so the handler writes its finding and exits with
 * the code the sweep wants; the faulting instruction is never retried.
 */
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <ucontext.h>
#include <unistd.h>

extern long probe(void);

/* Prints the finding then _exit()s with the mapped code. _exit, not exit: the handler runs with an
   arbitrary machine state and must not reach atexit hooks or stdio flush ordering. */
static void on_trap(int sig, siginfo_t *info, void *ucontext) {
    (void)ucontext;
    const char *name = (sig == SIGILL) ? "SIGILL" : (sig == SIGSEGV) ? "SIGSEGV"
                       : (sig == SIGBUS)  ? "SIGBUS"
                                          : "SIG-other";
    char line[128];
    int n = snprintf(line, sizeof line, "trap=%s si_code=%d addr=%p\n", name,
                     info ? info->si_code : -1, info ? info->si_addr : (void *)0);
    if (n > 0) {
        ssize_t w = write(2, line, (size_t)n);
        (void)w;
    }
    /* ILL_ILLOPC == 1: the opcode itself was illegal. That is the only case the sweep calls a hardware
       absence. Everything else is the OS or an address, hence the distinct exit code. */
    int code = (sig == SIGILL && info && info->si_code == ILL_ILLOPC) ? 132 : 4;
    _exit(code);
}

int main(void) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = on_trap;
    sa.sa_flags = SA_SIGINFO;
    sigemptyset(&sa.sa_mask);
    sigaction(SIGILL, &sa, NULL);
    sigaction(SIGSEGV, &sa, NULL);
    sigaction(SIGBUS, &sa, NULL);

    /* probe() returns a0, which sweep-sam.sh sets to 0 after the instruction under test, so the value
       here proves the function ran to its epilogue rather than trapping mid-way. */
    long r = probe();
    printf("probe returned %ld\n", r);
    return 0;
}

// Measures the two candidate StoreLoad barriers for the fib_gate Dekker pair on this board.
// The store the fence protects is volatile so the loop cannot be folded away (probe 1 measured
// 0.0 ns/op for the fence because clang deleted the fence+store pair entirely - itself evidence
// that the ordering is not free to skip in a real program, just easy to lose in a microbenchmark).
#include <stdatomic.h>
#include <stdlib.h>
#include <stdio.h>
#include <time.h>
#include <unistd.h>
#include <sys/syscall.h>
#include <pthread.h>

#define N 200000
static volatile int v;
static atomic_int a, b;
static int nthreads = 1;
static pthread_barrier_t bar;
static void *worker(void *arg) { (void)arg; for (int i = 0; i < N; i++) { pthread_barrier_wait(&bar); pthread_barrier_wait(&bar); } return NULL; }
static double ns(void) { struct timespec ts; clock_gettime(CLOCK_MONOTONIC, &ts); return ts.tv_sec*1e9 + ts.tv_nsec; }

int main(int argc, char **argv) {
    if (argc > 1) nthreads = atoi(argv[1]);
    printf("register_private_expedited -> %d\n", (int)syscall(SYS_membarrier, 16, 0, 0));

    double t0 = ns();
    for (int i = 0; i < N; i++) syscall(SYS_membarrier, 8, 0, 0);
    double t1 = ns();
    for (int i = 0; i < N; i++) { atomic_store_explicit(&a, i, memory_order_release); atomic_thread_fence(memory_order_seq_cst); v = i; }
    double t2 = ns();
    for (int i = 0; i < N; i++) { v = i; }
    double t3 = ns();
    printf("threads=%d  membarrier=%.0f ns/op | release+fence+store=%.1f ns/op | bare volatile store=%.1f ns/op\n",
           nthreads, (t1-t0)/N, (t2-t1)/N, (t3-t2)/N);
    return 0;
}

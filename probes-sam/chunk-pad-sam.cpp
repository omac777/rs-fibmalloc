// What `alignas(16)` on micron::__chunk actually costs, measured in the C++ shape it applies to.
//
// The arena lane's report claimed a bare `#[repr(C)]` would "pack the 143-entry array where C++ reserves
// padding". In isolation that is false: `size_of::<Chunk>()` is 16 and `size_of::<[Chunk; 143]>()` is 2,288
// with or without the align, because 16 is already a multiple of 8. The effect is on the *offset* of the array,
// and it only shows up because something precedes it. `arena.hpp:36` declares `__fib_region spare{}` and `:37`
// declares `chunk last_temporal[143]{}`, so spare is exactly that preceding member.
//
// Transcribed faithfully (`__fib_region` = `fib_region.hpp:16-21`: pointer, pointer, usize, usize, 3 bools):
//
//     g++ -std=c++23 -O2 -o /tmp/padcheck-sam probes-sam/chunk-pad-sam.cpp && /tmp/padcheck-sam
//       region size=40 align=8
//       chunk8  size=16 align=8  | A offset(last)=40  size=2336
//       chunk16 size=16 align=16 | A offset(last)=48  size=2352
//
// So the alignment is load-bearing at 8 bytes of layout, not zero and not 2,288 bytes. That is the honest
// magnitude, and it is why `Chunk` carries `#[repr(C, align(16))]`: without it `last_temporal` and every field
// after it sits 8 bytes low relative to the C++ object.
#include <cstddef>
#include <cstdio>

struct region {
    void *owner;
    void *base;
    unsigned long bytes, reservation;
    bool d, f, o;
};
struct chunk8 {
    void *ptr;
    unsigned long len;
};
struct __attribute__((aligned(16))) chunk16 {
    void *ptr;
    unsigned long len;
};
template<typename C> struct A {
    region spare;
    C last[143];
    unsigned long after;
};

int
main()
{
    std::printf("region size=%zu align=%zu\n", sizeof(region), alignof(region));
    std::printf("chunk8  size=%zu align=%zu | A offset(last)=%zu size=%zu\n", sizeof(chunk8),
                alignof(chunk8), offsetof(A<chunk8>, last), sizeof(A<chunk8>));
    std::printf("chunk16 size=%zu align=%zu | A offset(last)=%zu size=%zu\n", sizeof(chunk16),
                alignof(chunk16), offsetof(A<chunk16>, last), sizeof(A<chunk16>));
    return 0;
}

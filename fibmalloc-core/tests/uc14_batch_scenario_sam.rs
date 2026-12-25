//! UC-14 level-0 scenario: the batch family hands the caller a whole span, not the request.
//!
//! Requirement source: API-SPEC §2 row UC-14, "*request a batch, get a whole span back, divide it into
//! objects, hand the whole span back as one unit*", whose C++ witnesses are `tests/fib/run_batch.cpp`
//! and `__arena::push` / `__arena::pop` (`arena.hpp`). The dashboard row it maps to is row 13
//! ("batch allocate (`balloc`, `fetch`, `retire`)"); dashboard row numbers and UC ids are different
//! numbering, so this file is `uc14_*` and the README row stays row 13.
//!
//! # Altitude
//!
//! This is a **core-altitude** scenario, deliberately. The facade entry points (`balloc_in`, `fetch_in`,
//! `retire_in` in `fibmalloc/src/lib.rs`) are already exercised end-to-end by
//! `fibmalloc/tests/batch_family_sam.rs`, which proves an entry (`E`), not a level-0 scenario, by the same
//! rule row 8's cell records. What was missing is the one small test at the altitude where the batch
//! mechanism actually lives: `Arena::push` (reuse queues first, `allocate` as the tail) and the two
//! return routes a batch grant can take back, `pop` (park) and `ts_pop` (quarantine).
//!
//! # The measured shape this scenario rests on
//!
//! Every number below is measured against the shipped profile, not copied from upstream: a 1-byte
//! request answers as `len == 32`, 48 answers as 64, 6144 answers as 8192, `FIB_DIRECT_LIMIT` answers as
//! 364_544, and `push(0)` answers as the empty chunk. The two return routes differ by exactly one flag
//! (`release(..., retire = ...)`), and the difference is observable in the queue lists: `pop` parks the
//! run on its rank list, `ts_pop` quarantines it. That is why the reuse half below returns through
//! `pop`: measured, a `ts_pop`-retired whole run does *not* come back on the next identical request,
//! while a `pop`-retired one is re-served at the same address. Row 2's `pop parks a whole grant rather
//! than quarantining it` and `ts_pop quarantines a whole grant rather than parking it` (arena_test)
//! cover the routes themselves; this scenario covers the batch-family round trip riding them.

use fibmalloc_core::arena::{Arena, Chunk};
use fibmalloc_core::config::FIB_DIRECT_LIMIT;

/// One per process, held for the body of every test here (same reason as `uc_slice_test.rs`: the VA
/// globals are one per process and this suite grants real memory).
fn serialise() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    let m = SERIAL.get_or_init(|| std::sync::Mutex::new(()));
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Write an offset-derived pattern across a whole span, so a later read distinguishes "the bytes this
/// span was given" from "whatever the arena had before" - and from what a neighbouring part of the same
/// grant was given.
fn lay(c: &Chunk, fill: u8) {
    for (i, b) in unsafe { core::slice::from_raw_parts_mut(c.ptr, c.len) }
        .iter_mut()
        .enumerate()
    {
        *b = fill.wrapping_add(i as u8);
    }
}

fn holds(c: &Chunk, fill: u8) -> bool {
    unsafe { core::slice::from_raw_parts(c.ptr, c.len) }
        .iter()
        .enumerate()
        .all(|(i, &b)| b == fill.wrapping_add(i as u8))
}

/// The UC-14 scenario: three tiers answer as whole spans, the spans are fully writable, one grant
/// divides into objects that keep their own bytes, the whole grant returns as one unit through the
/// queue route and is re-served as a whole span, the retire route answers and then refuses, and zero is
/// an answer rather than an error.
#[test]
fn uc14_batch_family_grants_divides_and_returns_whole_spans() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        // --- 1. Whole spans at every tier, not tight requests. Measured: 1 -> 32 (small class),
        // 6144 -> 8192 (whole run), FIB_DIRECT_LIMIT -> 364_544 (direct).
        let small = a.push(1);
        assert!(!small.ptr.is_null(), "UC-14: the small tier must answer");
        assert_eq!(small.len, 32, "UC-14: a 1-byte batch request answers as a 32-byte class");
        lay(&small, 7);
        assert!(holds(&small, 7), "UC-14: every byte of the granted span is writable");

        let whole = a.push(6144);
        assert!(!whole.ptr.is_null(), "UC-14: the whole tier must answer");
        assert_eq!(whole.len, 8192, "UC-14: a 1.5-page request answers as a 2-page run");
        assert!(whole.len > 6144, "UC-14: the grant is the run, not the request");

        let big = a.push(FIB_DIRECT_LIMIT);
        assert!(!big.ptr.is_null(), "UC-14: the direct tier must answer at the limit");
        assert_eq!(big.len, 364_544, "UC-14: the measured grant at the direct limit");
        lay(&big, 23);
        assert!(holds(&big, 23), "UC-14: the direct span is writable to its end");

        // --- 2. Divide: the batch grant exists to be cut into objects. Carve the 8192-byte span into
        // four parts; each keeps its own bytes after the others are written through theirs.
        let parts: Vec<Chunk> = (0..4)
            .map(|i| Chunk {
                ptr: whole.ptr.add(i * (whole.len / 4)),
                len: whole.len / 4,
            })
            .collect();
        for (i, p) in parts.iter().enumerate() {
            lay(p, 100 + i as u8);
        }
        for (i, p) in parts.iter().enumerate() {
            assert!(holds(p, 100 + i as u8), "UC-14: part {i} kept its own bytes");
        }

        // --- 3. Return as one unit. First the *retire* route (`ts_pop`, what `retire_in` calls): it
        // accepts a live grant and refuses the same grant once it is gone - the second refusal is the
        // no-double-free promise the facade documents.
        assert!(a.ts_pop(whole.ptr, whole.len), "UC-14: retire accepts the whole span");
        assert!(
            !a.ts_pop(whole.ptr, whole.len),
            "UC-14: a grant already retired is refused, not double-freed"
        );
        assert!(!a.ts_pop(core::ptr::null_mut(), 0), "UC-14: null is refused before any lookup");

        // --- 4. Reuse: the queue round trip. `pop` is the route that parks a whole run on its rank
        // list (measured in core; `ts_pop` quarantines, which is why step 3's grant is *not* what the
        // next request takes). A grant released through the queue comes back to `push` at the same
        // address, with the whole capacity, holding its bytes: the span the caller wrote is the span
        // the caller gets again.
        let q = a.push(4096);
        assert_eq!(q.len, 4096, "UC-14: a page request answers as a one-page run");
        lay(&q, 41);
        assert!(a.pop(q.ptr, q.len), "UC-14: the queue route accepts the whole grant");
        let back = a.push(4096);
        assert_eq!(back.ptr, q.ptr, "UC-14: push takes the run off the queue it was returned to");
        assert_eq!(back.len, 4096, "UC-14: re-served as the whole span again");
        assert!(holds(&back, 41), "UC-14: the re-served span still holds the bytes it was given");

        // --- 5. Zero is an answer, not an error: the empty chunk, taken from no queue and no run.
        let none = a.push(0);
        assert!(none.ptr.is_null() && none.len == 0, "UC-14: a zero request is the empty chunk");

        // Clean up what is still outstanding so teardown sees a drained arena.
        assert!(a.pop(back.ptr, back.len), "UC-14: the re-served run frees");
        assert!(a.pop(big.ptr, big.len), "UC-14: the direct grant frees");
        assert!(a.pop(small.ptr, small.len), "UC-14: the small grant frees");
    }
    a.teardown();
}

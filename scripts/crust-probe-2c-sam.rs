// Probe for round 2c (RTM §7.4.2/§7.4.3): does the input I *recommended* to dromedary actually kill the two
// resize mutants? Run by copying into fibmalloc-core/tests/ of a probe tree, then
// `cargo test --release --test crust-probe-2c-sam`. Answers the claim in
// docs-sam/api-crust-rtm-sam.md §7.4.2, which said a
// grow at `keep == old` kills `resize-keep`. Reasoning says no: min(keep,old,n) with keep == old
// collapses to min(old,n) either way. The kill needs keep STRICTLY above old, which is exactly what
// the C++ default `~usize{}` means on a grow. This file measures which of the two is right.
use fibmalloc_core::arena::Arena;

fn pattern(id: usize, i: usize) -> u8 {
    ((id.wrapping_mul(31).wrapping_add(i)) & 0xff) as u8
}

/// The input the matrix lacks: a GROW whose `keep` is strictly larger than the old grant.
#[test]
fn probe_grow_keep_above_old() {
    let mut a = Arena::new();
    let o = a.push(4096);
    assert!(!o.ptr.is_null());
    for i in 0..4096 {
        unsafe { *o.ptr.add(i) = pattern(7, i) };
    }
    let old = a.state.size_of_alloc(o.ptr);
    // keep > old, n > old. Correct copy bound is `old`; the mutant's is `min(keep, n)` = n > old.
    let r = a.resize(o.ptr, 8 * old, usize::MAX);
    assert!(!r.is_null());
    let granted = a.state.size_of_alloc(r);
    for i in 0..old {
        assert_eq!(unsafe { *r.add(i) }, pattern(7, i), "kept prefix byte {i}");
    }
    assert!(a.pop(r, granted));
}

/// The other missing input: resize at exactly n == old, which is where `n <= old` and `n < old` differ.
#[test]
fn probe_resize_at_exact_old() {
    let mut a = Arena::new();
    let o = a.push(4096);
    let old = a.state.size_of_alloc(o.ptr);
    for i in 0..old {
        unsafe { *o.ptr.add(i) = pattern(9, i) };
    }
    let r = a.resize(o.ptr, old, usize::MAX);
    assert_eq!(r, o.ptr, "n == old is the in-place arm, so the pointer must not move");
    assert_eq!(a.state.size_of_alloc(r), old);
    for i in 0..old {
        assert_eq!(unsafe { *r.add(i) }, pattern(9, i), "byte {i} after an exact-length resize");
    }
    assert!(a.pop(r, old));
}

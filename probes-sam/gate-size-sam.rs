// Verifies the claim in docs-sam/fibmalloc-gate-lane-sam.md section 4: swapping upstream's plain `bool` for an
// `AtomicBool` is free at the layout level, so it cannot disturb the packed field order the port relies on.
//
//   rustc -O --edition 2021 -o /tmp/gate-size probes-sam/gate-size-sam.rs && /tmp/gate-size
fn main() {
    use std::sync::atomic::AtomicBool;
    let ok = core::mem::size_of::<bool>() == core::mem::size_of::<AtomicBool>()
        && core::mem::align_of::<bool>() == core::mem::align_of::<AtomicBool>();
    println!(
        "target={}  bool: {}/{}  AtomicBool: {}/{}  equal={}",
        std::env::consts::ARCH,
        core::mem::size_of::<bool>(),
        core::mem::align_of::<bool>(),
        core::mem::size_of::<AtomicBool>(),
        core::mem::align_of::<AtomicBool>(),
        ok
    );
    assert!(ok, "AtomicBool changed the field layout this port depends on");
}

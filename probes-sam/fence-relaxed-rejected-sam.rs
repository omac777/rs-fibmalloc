// Records that this toolchain refuses to compile `fence(Ordering::Relaxed)`. Kept as a probe rather
// than a comment because the claim in the strength document is "there is no relaxed fence in std",
// which is only checkable by trying to build it. Run:
//   rustc --edition 2021 probes-sam/fence-relaxed-rejected-sam.rs
// Expected: an error, not a binary.
use std::sync::atomic::{fence, Ordering};

fn main() {
    fence(Ordering::Relaxed);
}

//! Rust port of the fibmalloc Fibonacci-buddy allocator, core crate.
//!
//! Status: phase 2 of 7. The compile-time topology and the runtime buddy tree exist; there is no
//! allocator yet, and this crate defines no `malloc` symbols. See
//! `docs-sam/fibmalloc-rust-port-design-sam.md` for the plan and the decisions this code implements,
//! and `docs-sam/fibmalloc-buddy-tree-and-runs-sam.md` for the upstream source transcription.
//!
//! Derived from upstream fibmalloc (`a7d1b67`), MIT, (c) David Lucius Severus. No C++ header is
//! compiled here: upstream cannot build on riscv64 because its dependency `micron` has no riscv64
//! arch branch, so the C++ serves only as a read-only specification of layout and invariants.

// An allocator cannot depend on the allocator, so this crate is `no_std` unconditionally. Phase 1 having
// no std or libc dependency is the point: it proves the topology is pure arithmetic.
#![deny(unsafe_op_in_unsafe_fn)]
#![deny(non_local_definitions)]
#![warn(missing_docs, missing_debug_implementations, unreachable_pub, unused_qualifications)]
// Permit `unsafe` where it is genuinely needed, but require it to be visible: the allocator cannot be
// written without raw pointers, and blanket-allowing it would hide new unsafe sites among old ones.
#![warn(unsafe_code)]
// `no_std` for everything that actually ships. The std requirement is confined to the test build, which
// needs the harness; the rlib, and therefore the allocator, must link no allocator of its own. Keeping this
// as cfg_attr rather than a bare `#![no_std]` plus `extern crate std` avoids fighting the harness over
// lang_items while still proving the shipped artifact is freestanding.
#![cfg_attr(not(test), no_std)]

pub mod config;
pub mod topology;
pub mod tree;

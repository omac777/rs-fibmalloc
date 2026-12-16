# `probes-sam/` — inert evidence and quarantined work in progress

Nothing here is built. No target includes this directory, no `mod` declaration reaches it, and the
orphan-module gate scans only `fibmalloc-core/src`, so files here cannot break a build. Prose that cites
them is scanned by `scripts/check-citations-sam.sh`, which means **line numbers quoted from these files in
`docs-sam/` are real citations and must keep pointing at the same text.**

That constraint produced the naming rule below. It is not decoration: `arena-wip-sam.rs` was overwritten in
place with a newer copy of the same lane's file, and the rewrite deleted the exact evidence cited by
`docs-sam/fibmalloc-arena-config-sam.md` (`:780-782`, the `size_of::<HotSlot>() == 32` assertion, over the
struct at `:405-416`). The file still existed, still compiled in spirit, and no gate went red; the
citation was just silently false. Recovered from git (`152dd34`) and pinned back.

## Rule: snapshots are append-only, so put the size in the name

A quarantined copy of someone else's uncommitted work is a **snapshot of a moving file**. Give each capture
its own name instead of overwriting the previous one:

- `arena-wip-sam.rs` (823), `arena-wip-1048-sam.rs` (1048), `arena-wip-1085-sam.rs` (1085) — successive
  captures of the arena lane's `arena.rs`, named by line count.
- `arena-test-wip-sam.rs` (380), `arena-test-wip-392-sam.rs` (392) — same for `arena_test.rs`.
- `arena-recovered-sam.rs` (976) — the file rebuilt byte-exact from a session log after the lane's working
  copy was deleted from disk with no git object and no stash.

The unsuffixed names are the ones documents cite, so they hold the capture those citations describe: 823
lines for `arena-wip-sam.rs`, 380 for `arena-test-wip-sam.rs`. Do not "refresh" them into newer copies; add
a suffixed file instead.

## Why snapshots exist at all

Uncommitted work in a git worktree is not work, it is a risk with a countdown. Two lanes in this phase lost
files to their own tooling. A snapshot here buys time; it does not substitute for the lane committing, and
it should be deleted once the real commit lands on the branch.

## These are not evidence of correctness

A quarantined WIP file records what a worker was typing. It proves nothing about whether that code works,
and it must never be cited as if it did. The measurement files in this directory (`layout-claims-sam.cpp`,
`hot-slot-sam.rs`) are a different kind of artefact: those are programs that were compiled and run, and the
documents that use their numbers say which expectations they assert.

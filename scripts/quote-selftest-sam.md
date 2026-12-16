# Self-test fixture for QUOTE_MISMATCH

Not documentation. `scripts/check-citations-sam.sh` with `SELFTEST=1` runs the checker over this file and
asserts the exact finding counts below. It lives in `scripts/` rather than `docs-sam/` so the ordinary
documentation scan never reads it, because two of these four lines cite things on purpose incorrectly.

Fabricated identifier beside a real single-line citation, must be reported exactly once:
`arena.hpp:236` names `__fib_totally_made_up`.

Correct identifier on the cited line itself, must not be reported:
`arena.hpp:236` names `__fib_class_demand`.

Identifier naming the enclosing struct one line above, must not be reported because proximity allows it:
`fib_region.hpp:41` names `__fib_radix`.

Cited line has no matching identifier and the name is nowhere in the file, must be reported:
`config.hpp:41` names `__cpu_pause_not_a_real_symbol_here`.

Expression span, negative case: the screen used to drop any backticked span containing punctuation, so a
fabricated macro inside a call was never compared at all. `arena.hpp:172` really does call a micron wrapper,
but `MADV_POPULATE_WRITE` appears nowhere in that file (the upstream spelling is `micron::madv_populate_write`),
so this must be reported:
`arena.hpp:172` names `madvise(MADV_POPULATE_WRITE)`.

Expression span, positive case: a real macro in the same shape must not be reported, or the widening just adds
noise. `ABC_DOCTOR` is defined on the cited line itself, so this must be silent even though the span contains
parentheses: `config.hpp:41` names `defined(ABC_DOCTOR)`.

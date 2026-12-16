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

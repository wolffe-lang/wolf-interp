# Prediction for wolf-interp#404: a `read` parameter's value stored into a `mut` parameter is E1002

Committed before the first change. Base: #402's head `ba70f9d`, stacked on the private-type branch,
#398 and #405 to #408 (trunk `b59cd01`; the upstream pin `5f1f1c94`).

## The issue, and the shapes measured

`fn replace(mut out: List[int], b: List[int]) { out = b }` stores a value it was only lent into its
caller's place. Measured with both released binaries (lupin's `aarch64-apple-darwin` archive sha256
`8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`):

| program | wolf 0.2.42 | lupin 0.1.63 |
|---|---|---|
| the issue's: `out = b` | `fail(E1002)` at `[51,54]`, the place `out` | `exit(0)` |
| through a local: `let c = b` then `out = c` | `fail(E1002)` at `[65,68]`, the place | `exit(0)` |
| into a field of the parameter: `out.items = b` | `fail(E1002)` at `[79,88]`, the place `out.items` | `exit(0)` |
| `(mut out).push(b)` (a push copies) | accepted (`pass`) | `exit(1)`, the list's length |

The issue's program is the pinned corpus's `memory/read_param_escape_mut.lu`, word for word, pinned
`fail(E1002)`; the run ledger carries it as a run this machine makes.

## The rule

`[mem.tier0.mode.read]`: a lent value whose type can reach shared storage "may not outlive the
activation: returned, sent, stored into module state or into a `mut` parameter, … is E1002", and the
rule is static. A plain index store copies (`memory/index_store_read_param.lu`, `run(exit=0)`), so it
is not this rule's.

## What this machine does at the base

#402's check (`lend::read_param_escape_check`) judges a return only; the store runs.

## The change

The same check judges a plain `=` into a `mut` parameter, the whole parameter or a field of it, whose
value carries a lent parameter (the shapes #402 reads: the parameter, a binding moved straight from
it, a literal holding one, an element of it); E1002 at the assigned place, the compiler's span. An
index anywhere in the place is a copying store, and is not judged; neither is a method call. The
README and CONTRIBUTING sentences name the store beside the return.

## What each row shows

- The three refusals above: red at the base (`exit(0)`), green `fail(E1002)` at the compiler's first
  error.
- `memory/read_param_escape_mut.lu`: judged a match after the change (conservatism before); it leaves
  the run ledger by name in the change's commit, and the census moves by one: on Unix 955 entries
  reach `run` becomes 954, 902 match becomes 903, 59 conservatism becomes 58; on Windows 964, 907, 59
  become 963, 908, 58.
- `memory/index_store_read_param.lu` and `memory/read_param_move_legal.lu` still run (#402's rows).

## What must not move

No other corpus file changes its verdict (`read_param_escape_static.lu`, a store into module state,
stays declined by name); #402's rows; the frontend snapshots; `fmt` and `clippy` of every target.

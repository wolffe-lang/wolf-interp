# Prediction for wolf-interp#402: a `read` parameter's value returned is E1002

Committed before the first change. Base: the head of #399's private-type branch, `b48aa81`, stacked
on #398 and #405 to #408 (trunk `b59cd01`; the upstream pin `5f1f1c94`).

## The issue, and the shapes measured

`fn pass(xs: List[str]) -> List[str] { xs }` hands its caller a value it was only lent. Measured with
both released binaries (lupin's `aarch64-apple-darwin` archive sha256
`8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`):

| program | wolf 0.2.42 | lupin 0.1.63 |
|---|---|---|
| the issue's: `xs` as the tail | `fail(E1002)` at `[152,154]`, the `xs` | `exit(0)`, `1 x1 true false` |
| from a branch: `if c { b } else { List[int]() }` | `fail(E1002)` at `[57,58]`, the `b` | `exit(0)` |
| early: `return b` | `fail(E1002)` at `[73,74]`, the `b` | `exit(0)` |
| in a tuple: `(b, 1)` | `fail(E1002)` at `[49,50]`, the `b` | `exit(0)` |
| in a list literal: `[b]` | `fail(E1002)` at `[47,50]`, the literal | `exit(0)` |
| the control, a `take` parameter returned | `exit(0)`, `1 x1 true false` (checked machine) | the same |
| the control, `copy b` returned | `exit(0)`, `0 1` (checked machine) | the same |

The pinned corpus carries five files of the rule that return a `read` parameter's value, each
`fail(E1002)`, and the run ledger carries each as a run this machine makes:
`memory/read_param_return.lu`, `read_param_escape_local.lu` (through `let c = b`; wolf 0.2.42 at the
`c`), `read_param_escape_field.lu` (inside `Box { items: b }`; at the literal),
`read_param_escape_generic.lu` (`xs[0]` of a `List[T]`; at the index) and
`nested_fn_read_param_return.lu` (a nested function's parameter).

## The rule

`[mem.tier0.mode.read]` (enforced at the pin): a value reached by a move out of a `read` parameter is
lent, and a lent value whose type can reach shared storage "may not outlive the activation: returned,
sent, stored into module state or into a `mut` parameter, or carried inside a temporary into a `take`
argument is E1002". "**Cost:** none at runtime — the rule is static." The specification settles every
program above.

## What this machine does at the base

It copies at the crossing, so each program runs and prints what the copy makes it print; nothing
refuses. The README's "Scope" and CONTRIBUTING's "The sema boundary" say the borrow checker is the
compiler's and that this machine is deliberately more permissive.

## The change

A resolve-rung check, `lend::read_param_escape_check`, with `move_check`'s scope discipline: it
judges only what this rung can see with certainty.

- The parameter: spelled with no mode, named, its declared type able to reach shared storage (a
  `List`, `Map` or `Pool`, a type parameter, a tuple holding one, a struct this module declares with
  a field that does), and never re-spelled or assigned in the body.
- The value carried: the parameter, a binding moved straight from it, a struct, tuple or list literal
  holding one, an element of it whose element type is a type parameter or reaches shared storage, and
  a branch of an `if` or a block that ends in one. `copy` is never a carrier.
- The escape: the function's tail and a `return` operand, outside closures; a nested function is
  judged as a function of its own.
- E1002 at the compiler's span: the name, the whole struct or list literal, the tuple's element, the
  index.

The README and CONTRIBUTING gain the sentence that names this refusal beside the two static
memory-tier refusals this machine already makes (E1007, the call-site mode law, and the straight-line
E1001 of `move_check`). E1002 joins the conformance walk's resolve-rung codes.

## What each row shows

- The five issue rows above: red at the base (`exit(0)`), green `fail(E1002)` at the compiler's first
  error.
- The two controls: `exit(0)` before and after, with the compiler's stdout digest.
- The five corpus files: judged a match after the change (conservatism before); each leaves the run
  ledger by name in the change's commit, and the census moves by five: on Unix 961 entries reach `run`
  becomes 956, 896 match becomes 901, 65 conservatism becomes 60; on Windows 970, 901, 65 become
  965, 906, 60.
- `memory/read_param_move_legal.lu` and `memory/index_store_read_param.lu` still run, matching their
  headers.

## What must not move

No other corpus file changes its verdict; the store into a `mut` parameter (#404's) still runs at this
change; the frontend snapshots; `fmt` and `clippy` of every target.

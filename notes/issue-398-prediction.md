# Prediction for wolf-interp#398: a `use` binds for its file

Committed before the first change. Base: #408's head `7ebc8e1` (trunk `b59cd01` with #405 to #408
stacked; the upstream pin `5f1f1c94`). This branch stacks on that head so the five pull requests
merge in order by fast-forward.

## The issue

Two files of one module: `main.lu` says `use geometry` and calls `geometry.area(2)`; `helper.lu`
calls `geometry.area(1)` and imports nothing. Measured with both released binaries (lupin's
`aarch64-apple-darwin` archive sha256
`8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`):

| program | wolf 0.2.42 | lupin 0.1.63 |
|---|---|---|
| the issue's (`helper.lu` imports nothing) | `fail(E0301)` at `helper.lu` `[25,33]`, the head `geometry` | `exit(0)`, `5` |
| both files import `geometry` (the control) | `exit(0)`, `5` | `exit(0)`, `5` |

## The rule

A `use` binds its name for the file that wrote it, not for the module. The specification does not
state it in a clause of its own yet, and the compiler answers it per file; the specification's own
passing sentences already read that way: `[type.err.alias.qualified]` ("a bare
name is this module's alias or one this file bound with `use m.Alias`") and `[type.method.home]` ("in a
file that never wrote `use std.list` … `list` is still not in scope there"). The corpus's prose says
"file-scoped" in `resolve/two_mod/main.lu` and `typecheck/method_scope/p.lu`.

## What this machine does at the base

`src/sema.rs` says in its own module doc that `use` binds "file-scoped", and judges an unused import
per file (E0305). But a call resolves through the module's merged imports, so a module one file bound
is reachable from its siblings, and the issue's program runs.

## The change

A resolve-rung check: a dotted reference (a value path, or a type path) whose head names a module
that another file of the same module imports, while this file imports nothing by that name and binds
no local, item or parameter by it, is E0301 at the head, with the compiler's help, `add use <name>`.
Nothing is judged that this rung cannot see with certainty: a head any binder of the file spells is
left alone, as is a head no file of the module imports (that program is declined today as
`unsupported`, not run, and stays so).

## What each row shows

- `use_binds_for_its_file` (the issue's program): red at the base (`exit(0)`), green `fail(E0301)` at
  the compiler's first error, `[25,33]` in `helper.lu`.
- `use_in_each_file` (both files import): `exit(0)`, `5`, before and after.
- The rows for a type position in the file that did not import follow the compiler's record of it.

## What must not move

No corpus file changes its verdict (every corpus file that reaches a module imports it); the run
ledger and the census stay as they are; the frontend snapshots; `fmt` and `clippy` of every target.

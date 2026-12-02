# Prediction for wolf-interp#399, its first program: a private type named from another module is E0304

Committed before the first change. Base: #398's head `adfa4f4`, stacked on #405 to #408 (trunk
`b59cd01`; the upstream pin `5f1f1c94`). The first two programs of the issue (E0301 and E0418) are
#407's; this branch takes the third.

## The issue, and the positions measured

`geometry` declares `struct Hidden` and `enum Shade` without `pub`. Another module names them. Measured
with both released binaries (lupin's `aarch64-apple-darwin` archive sha256
`8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`), one program per position:

| position | wolf 0.2.42 | lupin 0.1.63 |
|---|---|---|
| the issue's: `List[geometry.Hidden]()` | `fail(E0304)` at `[52,58]`, the member | `exit(0)` |
| a parameter: `fn f(h: geometry.Hidden)` | `fail(E0304)` at `[31,37]` | `exit(0)` |
| inside a parameter's generic argument: `fn f(h: List[geometry.Hidden])` | `fail(E0304)` at `[36,42]` | `exit(0)` |
| a struct literal: `geometry.Hidden { v: 1 }` | `fail(E0304)` at `[47,53]` | `exit(0)` |
| a return type's generic argument: `fn g() -> List[geometry.Hidden]` | `fail(E0304)` at `[38,44]` | `exit(0)` |
| an annotation: `var l: List[geometry.Hidden] = …` | `fail(E0304)` at `[51,57]` | `exit(0)` |
| a field of a struct: `h: List[geometry.Hidden]` | `fail(E0304)` at `[46,52]` | `exit(0)` |
| a value type in brackets: `Map[str, geometry.Hidden]()` | `fail(E0304)` at `[56,62]` | `exit(0)` |
| a private enum as a parameter: `fn f(s: geometry.Shade)` | `fail(E0304)` at `[31,36]` | `exit(0)` |
| a private type alias as a parameter: `fn f(m: geometry.Meters)` | `fail(E0304)` at `[31,37]` | `exit(0)` |
| the control: a `pub struct` as a parameter, a generic argument and a literal | `exit(0)`, `1 0` (checked machine) | `exit(0)`, `1 0` |

## The rule

A private type named from another module is E0304, at the member, in every position a type is
spelled: a signature, an annotation, a field, a generic argument, and a struct literal's path. The
specification states E0304 for a private item named from another module (`[mem.static.4]` for a
static, `[type.err.alias.qualified]` for an alias: "the resolver's own refusal for a private member";
the corpus row `resolve/private/` for a function), and it does not yet state it for a type in a clause
of its own; the compiler answers as above in every position.

## What this machine does at the base

`src/sema.rs` defines every type item as visible (a struct, an enum, a type alias: "A type is usable
wherever its module is"), and its reference walk records a type path's head only ("type visibility is
the checker's half"). So no position refuses a private type, and each program above runs.

## The change

A struct, an enum and a type alias are defined with the visibility they were written with, as a
function is, and a type path `m.T` records its member as a visibility reference, as a value path does.
The resolver's existing E0304 check (`private_check`) then judges every position above at the member.
A trait's visibility is not this change's: it stays as it was.

## What each row shows

- One row per position above: red at the base (`exit(0)`), green `fail(E0304)` at the compiler's
  first error.
- The control (`pub` types in the same positions): `exit(0)` before and after, with the compiler's
  stdout digest.

## What must not move

No corpus file changes its verdict (no corpus row names another module's private type); the frontend
snapshots; `fmt` and `clippy` of every target.

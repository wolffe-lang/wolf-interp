# Prediction for wolf-interp#399: a module's type as a generic argument (E0301 and E0418)

Committed before the first change. Base: trunk `b59cd01` (lupin 0.1.63 plus 32 commits; the upstream
pin `5f1f1c94`).

## The issue, and what this change takes from it

Three programs name another module's type as the argument of a generic application, and wolf 0.2.42
refuses each where lupin 0.1.63 runs it (measured here with both released binaries; lupin's
`aarch64-apple-darwin` archive sha256
`8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`):

| program | wolf 0.2.42 | lupin 0.1.63 |
|---|---|---|
| `List[geometry.Hidden]()`, `Hidden` private | `fail(E0304)` at `[52,58]` | `exit(0)`, `0` |
| `List[geometry.Nope]()`, no such item | `fail(E0301)` at `[52,56]` | `exit(0)`, `0` |
| `Map[geometry.Point, int]()`, `Point` a struct | `fail(E0418)` at `[42,56]` | `exit(0)`, `0` |

This change takes the second and the third. The first, a private type named from another module, waits
on a question the specification does not answer yet (whether type visibility is the resolver's, in
which positions), and nothing here changes how this machine treats a private type.

## The rule (the specification, not the compiler's code)

- A name that resolves to nothing is E0301, the ordinary lookup refusal; `[gram.amb.brackets]` makes
  `List[…]` generic application, resolved in sema, so its arguments name types.
- `[type.map.key]`: `Map[K, V]` admits `str`, `int`, `char` and `bool` keys, and "Every other type is
  E0418 where the key is spelled — in `Map[K, V]()` and in a signature position alike".

## What this machine does at the base

The constructor-site check (`RowWalk::container_args`, `src/sema.rs`) reads a bracket argument as the
type it spells only when it is a single-segment path: `List[Nope2]()` is E0301 and `Map[Pt, int]()`
with a local struct is E0418, and the signature spellings `fn f(x: geometry.Nope)` and
`fn f(m: Map[geometry.Point, int])` are E0301 and E0418 already. A qualified argument, `geometry.X`,
inside the brackets of an expression is never resolved.

## The change

In `container_args`, a two-segment bracket argument `m.T`, where `m` is a module the file's module
uses and this program loaded, names `m`'s `T`: when `m` declares no `T` it is E0301 at `T`, as
`qualified_head` answers in a signature; when it is the key of `Map[…]()` and `m` declares `T` as a
struct, it is E0418 at the whole key, as the signature position answers. A head a local binding
shadows is left alone (that bracket may be an index), and a name the module does declare is otherwise
left as it is.

## What each row shows

- `generic_arg_missing_item`: red at the base (`exit(0)`), green `fail(E0301)` at the compiler's
  first error, `[52,56]` in `main.lu`.
- `map_key_qualified_struct`: red, then `fail(E0418)` at `[42,56]`.
- `generic_arg_pub_type` (the control: `List[geometry.Point]()` and `Map[str, geometry.Point]()`):
  `exit(0)` before and after, with the compiler's stdout digest.

## What must not move

The private type of the first program still runs (unchanged here); no corpus file changes its verdict;
the frontend snapshots; `fmt` and `clippy` of every target.

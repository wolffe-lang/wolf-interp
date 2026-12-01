# Prediction for wolf-interp#400: `?` into a row that does not hold its tags

Committed before the first change. Base: trunk `b59cd01` (lupin 0.1.63 plus 32 commits; the upstream
pin `5f1f1c94`).

## The issue

`?` propagates an error whose tags the enclosing function's declared row does not include. The issue's
three programs: the row names a missing alias of an imported module (`-> int ! disk.Nope`), the row is
a narrower braced row (`-> int ! {other}`), and, in one file, the row names a missing local alias
(`-> int ! Nope`); each `?` is over `size`, whose row is the alias `IoErrors = {not_found, io}`.
wolf 0.2.42 refuses each with E0602 at the `?` expression: measured here, `fail(E0602)` at
`[60,73]` and `[58,71]` for the first two, "this can also fail with `io`, `not_found`, which `probe`'s
row does not include". lupin 0.1.63 runs each and prints `3` (measured with the published
`aarch64-apple-darwin` archive, sha256
`8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`).

## The rule (the specification, not the compiler's code)

- `[type.err.alias.transparent]`: rows are structural "and `?` propagates by width subtyping": the
  operand's row must be included in the receiving row.
- `[conc.select]` names the code: a function "whose row cannot carry `cancelled` is refused … with the
  code `?` reports there: E0604 when the function has no row, E0602 when its declared row lacks
  `cancelled`".
- `[gram.item.error]`, the bare spelling: "A path there that names no alias is one tag, exactly as
  `{tag}` is" — so `! Nope` and `! disk.Nope` are rows of one tag, not unknown rows.
- `[type.err.alias.qualified]` and `[type.err.alias.union]`: an alias, local or qualified, expands to
  its tags.
- `[gram.type.row.flatten]`: the layers of a nested row are one union, so the receiving row is read
  through every layer.

## What this machine does at the base

No row-inclusion check at `?` at all, wider than the issue says. A single file with
`fn render(path: str) -> int ! {empty} { read(path)? }` over `read`'s `{io, not_found}` runs; so does the
pinned corpus's own `rows/negative/missing_tag.lu` (`check: fail(E0602)`), which the run ledger
(`tests/run_corpus.rs`) has carried as `exit(0)` since 2026-08-09, and `rows/negative/open_into_closed.lu`
(`fail(E0602)`), carried as `exit(1)` since the same day.

## The change

A resolve-rung judgement beside `rowmatch`'s annotated-binding E0602, with that check's discipline:
a `?` is judged only where this rung knows both rows, and everything else is left to run.

- The receiving row: the enclosing function's declared, explicit row, read through every layer, an
  entry that names no alias kept as the tag it is. A function declared `-> !T` (an inferred row) is
  never judged, and neither is a declared row that is open (`..`). A `?` inside a closure, an `else`
  handler or fallback, a `scope` or `when` body is not judged (its receiving row is not the function's,
  or not known here).
- The operand's row: a direct call of a module `fn` or a `use`d module's `pub fn` (its spelled row with
  aliases expanded, or the row its body infers), or a local whose annotation spells a row. A builtin's
  row, a method call and anything else is not judged.
- A known operand tag the receiving row lacks is E0602 at the `?` expression, naming the missing tags in
  order; an operand whose declared row is open (`..`) into a closed receiving row is E0602 too.

## What each row shows

- `try_into_missing_alias_row` (the first program, two files): red at the base (`exit(0)`), green
  `fail(E0602)` at the compiler's first error, `[60,73]` in `main.lu`.
- `try_into_narrower_braced_row` (the second): red, then `fail(E0602)` at `[58,71]`.
- `try_into_local_missing_alias` (the third, one file): red, then `fail(E0602)` at the compiler's span.
- `else_under_missing_alias` (the control: `disk.size(p) else 0` under `! disk.Nope`): `exit(0)`,
  `3`, before and after.
- `missing_tag_corpus_row`, `open_into_closed_corpus_row`: the two vendored corpus files judged by their
  own headers, red (conservatism) at the base and a match after; in the same commit as the change, the
  run ledger drops them, by name.

## What must not move

No other corpus file changes its verdict (the walk, the run ledger and its strict comparison); the
annotated-binding E0602 rows (`tests/rulings_is70`); E0801's rows; `fmt` and `clippy` of every target.

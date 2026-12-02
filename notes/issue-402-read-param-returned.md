# wolf-interp#402 — a `read` parameter's value returned is E1002

`fn pass(xs: List[str]) -> List[str] { xs }` hands its caller a second live path to a value it was only
lent. wolf 0.2.42 refuses it, E1002 at the `xs`; lupin 0.1.63 copied at the crossing and ran it. The
specification calls the rule static (`[mem.tier0.mode.read]`: "**Cost:** none at runtime — the rule is
static"), and this machine now refuses it at its resolve rung, at the shapes that rung sees with
certainty, beside the two static memory-tier refusals it already made (E1007 and the straight-line
E1001).

## 1. Forbidden

- No `unsafe`, no dependency, pin, spec, vendored, CI or toolchain change.
- No trap: E1002's dynamic meaning (`exclusivity`) is never raised for this; the refusal is static.
- No guess: a parameter, value or escape this rung cannot read is never judged (section 4).
- The interpreter shares no code with the compiler: the issue's text, the clause and the released
  compiler's records are the inputs.
- No label, merge, tag, release or issue closed by this branch; no attribution trailer.

## 2. Inputs, verified

| input | re-derived |
|---|---|
| base | the private-type branch's head `06a9c13` (stacked on #398 and #405 to #408; trunk `b59cd01`), `vendor/upstream/PIN` `5f1f1c94` |
| the clause | `[mem.tier0.mode.read]` (enforced at the pin, the same text at `v0.2.42`): a lent value whose type can reach shared storage "may not outlive the activation: returned, sent, stored into module state or into a `mut` parameter, or carried inside a temporary into a `take` argument is E1002" |
| wolf 0.2.42 | release archive sha256 `0ff7cdd717795bb239622a51078667a46312c2f386656496fc8fb90642c9ef98`: the issue's program `fail(E1002)` at `[152,154]`; from a branch `[57,58]`; `return b` `[73,74]`; in a tuple `[49,50]` (the element); in a list literal `[47,50]` (the literal); the corpus's `read_param_escape_local.lu` at the returned `c`, `read_param_escape_field.lu` at `Box { items: b }`, `read_param_escape_generic.lu` at `xs[0]`, `nested_fn_read_param_return.lu` at the `xs`; the controls (a `take` parameter returned, `copy b` returned) `exit(0)` on the checked machine; `memory/byte_view_escape.lu` at the `bs`; a bare type parameter returned, `fn id[T](x: T) -> T { x }`, `fail(E1002)` at `[26,27]` (this machine leaves that one as conservatism, section 4) |
| lupin 0.1.63 | release archive sha256 `8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`: every program above `exit(0)` |
| the machine | no static memory-tier check reads a `read` parameter's escape; README "Scope" and CONTRIBUTING "The sema boundary" left the borrow checker to the compiler |

## 3. Prediction, scored

Committed first (`e7c277d`, `notes/issue-402-prediction.md`).

- **Red at the base: hit.** At `7a91e65` every row ran `exit(0)`; the red take shows the five refusal rows and the five
  named corpus rows red, the controls green.
- **Green at the change: hit for the rows**, at `a8a9429`.
- **The run ledger and the census: miss, twice, each held by its own row.** The prediction named five
  corpus files. The first take of the change (at `1f61595`, before the restack, which is `d5f8142`
  here; `dev-1f61595.log`) moved seven:
  - `memory/byte_view_escape.lu` is the rule's sixth file: `keep(bs: List[byte]) -> List[byte] { bs }`
    returns its `read` parameter, and the corpus pins E1002 for exactly that (s165's turn of the file).
    It is tagged for the string view (`mem.str.view.lend`), not for the read mode, which is why the
    prediction's search missed it. It now matches, and it left the run ledger by name (`7efbb43`).
  - `typecheck/generic_bind_scalar.lu` became a mismatch: `pick[T](a: T, b: T) -> T { a }` called as
    `pick(1, "x")` pins E0401 (`[type.generic.bind]`, at the `"x"`), a check this machine does not
    make, and the first take refused it E1002, a code the compiler does not report first. A bare type
    parameter is no longer judged (`7efbb43`), and the file stays conservatism; its row is
    `generic_bind_scalar_stays_conservatism` (`9920c1d`).
  - The same narrowing returned three of the library's own unit fixtures to green
    (`fn id[T](x: T) -> T { x }` and two like it, written for other checks).
  - Census at the change: on Unix 955 entries reach `run`, 902 match, 59 conservatism, 5 mismatch; on
    Windows 964, 907, 59.
- **What must not move: hit after the narrowing.** `read_param_move_legal.lu` and
  `index_store_read_param.lu` still run; #404's store still runs at this change.

## 4. Decisions

- **Which parameters.** Spelled with no mode, named, with a declared type that reaches shared storage
  (a `List`, `Map` or `Pool`, a tuple holding one, a struct this module declares with a field that
  does), never re-spelled or assigned in the body. A bare type parameter is not judged (section 3): the
  compiler refuses `fn id[T](x: T) -> T { x }`, and this machine runs it, a conservatism the
  boundary permits. An element of a container whose element type is a type parameter is judged
  (`read_param_escape_generic.lu`).
- **Which values.** The parameter; a `let`/`var` moved straight from it that nothing assigns or
  re-spells (none at all in a body holding a closure); a struct, tuple or list literal holding one; an
  element of it; any branch of an `if` or block that ends in one. `copy` is never a carrier.
- **Which escapes.** The function's tail and a `return` operand, outside closures; a nested function is
  judged as a function of its own.
- **Spans.** The compiler's, measured: the name, the whole struct or list literal, the tuple's element,
  the index.
- **Where in the chain.** Last: the compiler finds it at its memory rung, after every other refusal
  this machine makes.
- **The documents.** README "Scope" and CONTRIBUTING "The sema boundary" name the refusal beside E1007
  and the straight-line E1001, the boundary's two existing exceptions (`d5f8142`).

## 5. Evidence index

`notes/issue-402-evidence/` holds the takes (worktrees pinned to the commits named, an Apple silicon
Mac behind its build lock; paths written `$LANE`):

- `red-cebec4d.log`: the red take at `cebec4d` (branch `is91-take-red2`): #408's head with the row
  commits of the four issues and none of their changes, at CI's heavy-entry profile. `read_param_escape`:
  the five refusal rows and the five corpus rows red, the controls green.
- `dev-1f61595.log`: the first take of the change, at `1f61595` (before the restack): the two misses
  section 3 names, through `conformance` (`memory/byte_view_escape.lu` refused read alone),
  `run_corpus` ("no longer running: `memory/byte_view_escape.lu`, `typecheck/generic_bind_scalar.lu`",
  and the mismatch `expected fail(E0401), observed fail(E1002)`) and the library's three fixtures. The
  doc_truth corpus listing's 1,191 per-entry lines are left out; its census line is kept.
- `rows-74e6b4a.log`: the rows at `74e6b4a`, the two new corpus rows before the narrowing:
  `generic_bind_scalar_stays_conservatism` red (`Mismatch`), `byte_view_escape_corpus_row` green.
- `final-81cc72e.log`: the final take at `81cc72e` (branch `is91-take-final4`), the four issues' heads
  stacked on #408's, at CI's heavy-entry profile (opt-level 2, debug assertions and overflow checks
  on): the library 800 passed, every lane row target green (`use_scope` 3, `private_types` 11,
  `read_param_escape` 20, and the first batch's four), `run_corpus`, `conformance`, `doc_truth` (the
  census) and every neighbouring target green.
- `clippy-81cc72e.log`: `cargo clippy --all-targets -- -D warnings` at the same tree, clean.

The pool's gauntlet record at the final head and its record of the plant are in the pull request.

## 6. Done-when

- [x] the prediction committed first (`e7c277d`)
- [x] the rows red at the base (`7a91e65`)
- [x] green at the change (`a8a9429`), each miss held by its own row (`9920c1d`, `7efbb43`)
- [x] the six corpus files out of the run ledger by name, the census moved with them
- [x] the neighbours green, `cargo fmt --check` and clippy clean
- [ ] the gauntlet at the final head, every `END … exit=0`
- [ ] the plant `is91-plant-402`, red by name at the five refusal rows and the six corpus rows

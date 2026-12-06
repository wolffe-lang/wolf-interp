# 3 — Phases & records

## The ladder

The canonical phase ladder is the compiler's pipeline: `none`, `lex`,
`parse`, `resolve`, `typecheck`, `mem`, `wir`, `run`. This implementation
completes four of those rungs and enforces the rest dynamically:

| rung | lupin |
|---|---|
| `lex`, `parse` | the frontend, written from `spec/01` alone |
| `resolve` | sema-lite: module laws, binding rules, and targeted declaration-based refusals |
| `typecheck`, `mem`, `wir` | not performed (the compiler's half) |
| `run` | the tree-walk evaluator, the region store, the provenance oracle |

Behind the gap is a design decision. The interpreter implements full
*dynamic* semantics and only the static analysis it needs to run programs.
Rules with a defined dynamic counterpart are checked during execution;
other static properties can remain conservative or unsupported. The obligations
this split places on both sides are written down in
[../approximation-contract.md](../approximation-contract.md).

The scoped headers and logical-operand mirrors described here are source-build
features, not features of the published 0.1.63 release. The targeted refusals
do not constitute a type checker. In particular,
`&&` and `||` reject a known unit-returning call or a known error row with
E0409 before execution, even when short-circuiting would skip that operand.
Direct declared calls (including generic calls), declared row locals,
parentheses, and known imported
module calls are recognized; unresolved function values and method results
are not inferred by this mirror. Both operators remain bool-only at runtime.
`--phase=typecheck`, `mem` and `wir` remain unsupported.

Scoped binding headers are parsed into the specification's ordinary block
and loop desugarings. Their declaration, initializer, test and body retain
source spans. Binding scope is not an allocation region: normal moves,
mutability and scope-exit cleanup still apply. An `if` header's names cover
the whole chain, while a `while` header initializes a fresh binding before
every test, including the final false test and a test after `continue`.

## What `unsupported` means

Asking for a phase this implementation does not perform yields the deepest
rung that *completed*, verdict `unsupported`, and the reason:

```console
$ lupin conform-run examples/squares.lu --phase=typecheck
examples/squares.lu: verdict=unsupported phase_reached=resolve seeded=false
  unsupported: `--phase=typecheck` asks this implementation to stop after a phase it does not perform: the type checker, the borrow/region checkers and the IR are the compiler's half of the split. Every property they prove statically is enforced dynamically at `run` instead
note: --phase=typecheck requested; this implementation completes `resolve` and does not perform the static phases beyond it — they are enforced dynamically at `run` instead (see the ladder mapping in `frontend`)
```

`--phase=run` can still report `run`, because the run itself completed. The
skipped static rungs are the properties enforced dynamically.
`unsupported` is also the verdict for anything outside scope: a std name
with no pinned semantics, a construct the compiler owns. It is never a
crash and never a trap, since the trap vocabulary is reserved for faults of
defined executions.

## Reading a record

`--json` emits the observation record that
`spec/06-differential-protocol.md` defines. It is the unit of comparison
between implementations:

```console
$ lupin conform-run examples/squares.lu --json
{"protocol":1,"impl":"lupin","impl_version":"0.1.63","commit":"…","file":"examples/squares.lu","phase_reached":"run","seeded":false,"diagnostics":[],"warnings":[],"verdict":"exit(0)","stdout_sha256":"42857004c6eb56e7ff16c5e877d9f83f2f8a280e2ae98ae6e13c20174c303ddb","stdout_inline":"sum of squares: 30\n"}
```

Field by field:

- `protocol`: the protocol version, `1`.
- `impl`, `impl_version`, `commit`: who produced the record. `commit`
  varies per build, so the `…` above is the manual's placeholder.
- `file`: the program, always with `/` separators, on every platform.
- `phase_reached`: the deepest rung that completed.
- `seeded`: `true` exactly when a deterministic schedule was requested.
- `diagnostics`: on a rejection, the failing entry first (code, span,
  severity). There is no error recovery, so there is never a second error.
  Warning observations follow it with `"severity": "warning"`.
- `warnings`: the warning observations as `{code, span}` after `#[allow]`
  suppression (`[proto.record.warn]`, since 0.1.6: the wolf-lang `955bb58` shared-analysis
  subset). Present once the program loads. When the analyses never ran the
  field is absent, because an empty list would claim there were no
  warnings.
- `verdict`: `pass`, `fail(CODE)`, `exit(N)`, `trap(kind)`, `ub(anchor)`,
  or `unsupported`. A verdict never carries a payload beyond its
  constructor; reasons ride `x-` extension keys.
- `stdout_sha256`, `stdout_inline`: present when the program wrote output.
  The digest covers all of it, the text goes up to 4096 bytes. "Wrote
  output" means any verdict that reports a completed run (`exit`, `trap`
  and `ub` alike), so a program's prints up to the trap that killed it are
  in the record (wolf-interp#55, since 0.1.23; through 0.1.22 a trapping
  program reported `null` here and its output was invisible to the
  differential). A verdict that completed no run (`unsupported`, `fail`,
  `pass`) carries neither field, whatever this machine happened to
  evaluate first. Note that `[proto.cmp.phase]` still compares stdout only
  for `exit`: the trap's bytes are in the record for reading, and comparing
  them is not yet part of the protocol.
- `x-…`: extension keys. `x-trap-clause` and `x-trap-span` on a trap,
  `x-unsupported` with the reason, the `x-ub-*` family on an oracle
  finding. They participate in comparison only when both records carry
  them. Since #255 (wolf-interp#249) a refusal met while the program
  was running adds `x-unsupported-at: "run"` — `phase_reached` still
  names the deepest phase that completed, `resolve` — and, when the
  program had started processes this machine had not reaped,
  `x-ended` with their ids: a refused run ends them (a job with the
  process group it leads) rather than leave them running after
  lupin exits. An exit or a trap leaves a program's children alone,
  as a native process's are.

`lupin protocol validate <record.json>…` checks any record, from this
implementation or another, against the same schema.

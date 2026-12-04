# wolf-interp#401 — `os_hostname`, mirrored

wolf 0.2.42 adds the prelude call `os_hostname() -> str ! {io, unsupported, utf8}` (`[os.hostname]`,
wolf-lang `699204de`), and lupin 0.1.63 did not resolve it: the two corpus rows that call it stopped at
"`os_hostname` does not resolve". This change answers it as the clause says, through the same safe
`uname` `os_name` and `os_arch` already read.

## 1. Forbidden

- No `unsafe`, no new dependency and no new crate feature: nix's `uname` (the `feature` feature) is
  already enabled for `[os.uname]`.
- No pin, spec, vendored, CI or toolchain change: `vendor/upstream/` stays at `5f1f1c94`, and the
  clause's three corpus rows ride as fixtures, byte for byte.
- No other call's answer moves.
- The interpreter shares no code with the compiler: the clause and the corpus rows are the inputs.
- No label, merge, tag, release or issue closed by this branch; no attribution trailer.

## 2. Inputs, verified

| input | re-derived |
|---|---|
| trunk | `b59cd01`, lupin 0.1.63 plus 32 commits, `vendor/upstream/PIN` `5f1f1c94` |
| the clause | `[os.hostname]` in `spec/11-os.md` at wolf-lang `v0.2.42` (`95e4053f`, blob `351db62f`), and its line in `[os.host.sigs]`; `[os.fs.error]` names the call in the `os_error()` family |
| the rows | at `v0.2.42`, `tests/fixtures/hostname/` holds the same blobs: `corpus/os/hostname_rows.lu` `87feddb9` (sha256 `3117652a…f343a7`), `corpus/memory/region_os_hostname_charged.lu` `fd3d2d13` (`d4d77394…bc2894`), `corpus/memory/region_os_hostname_return.lu` `67861d41` (`e2d585f9…f76ac2`) |
| lupin 0.1.63 | the `aarch64-apple-darwin` release archive, sha256 `8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`: all three rows `unsupported`, "`os_hostname` does not resolve" |
| the machine | `AMBIENT_NAMES`, the dispatcher and `declared_row` named no `os_hostname`; `eval::host` reads `uname` through nix for `os_name` and `os_arch` |

## 3. Prediction, scored

Committed first (`0438a4a`, `notes/issue-401-prediction.md`).

- **Red at trunk's code: hit.** At `a92c824` all four rows failed, the three fixtures `OutOfScope`
  ("`os_hostname` does not resolve") and the node-name row with an empty stdout.
- **Green at the change: hit.** At `b61026b` `hostname_rows` and `region_os_hostname_charged` match
  their headers' stdout, `region_os_hostname_return` traps `region-fault` (E1010's dynamic meaning, as
  `region_os_cwd_return.lu` answers), and the node name is what `uname` answers the test process.
- **What must not move: hit** (the evidence index's green take): the corpus walk and the run ledger.

## 4. Decisions

- **The host or the target.** (A) The host the machine runs on, as `os_name` and `os_arch` read it:
  windows answers `unsupported`, every unix host its node name. (B) The observation's target, as the
  `[os.term]` calls follow it. `hostname_rows.lu` decides its expected row by `os_name()`, so A keeps
  the row agreeing with itself under any observation. **A, implemented.**
- **No pin advance.** The clause is past the vendored pin; moving the pin is a whole-corpus change of
  its own, so the rows ride as fixtures, as earlier mirrors carried theirs.

## 5. Evidence index

`notes/issue-401-evidence/` holds the takes, each from a worktree pinned to the commit named, on an
Apple silicon Mac behind its build lock; paths are written `$LANE` and the node name `$NODENAME`:

- `red-9f9704c.log`: the red take, at a local merge of this branch's rows (`a92c824`) with three
  sibling branches' rows; `hostname_mirror`: 0 passed, 4 failed.
- `final-759eebc.log`: the green take at `759eebc`, a local merge of the four branches' final
  changes (branch `is91-take-final2`), at CI's heavy-entry profile (opt-level 2, debug assertions
  and overflow checks on): the library 800 passed, `hostname_mirror` 4 passed, and every
  neighbouring target in it green.
- `final-8b87e90.log`: the take before it, at `8b87e90` (branch `is91-take-final`), which holds this
  branch's head unchanged: `os_mirror_is83` and `os_mirror_target_is83` green there.
- `clippy-fde53ad.log`: `cargo clippy --all-targets -- -D warnings`, clean, at `fde53ad` (branch
  `is91-take-final3`): the same four branches after clippy's one finding at `759eebc`, a hand-written
  `iter().any` in the qualified-argument check, which `fbecb0b` (#399's branch) writes as `contains`.

The gauntlet record at the final head and the plant record are in the pull request.

### After the first labelled CI run

The stack's first labelled run (47221744313, at `f829324`) found two defects this branch's change
made. Neither shows on the Linux gauntlet:

- **The wasm library.** CI's "the wasm library is warning-free" step (`cargo clippy --target
  wasm32-unknown-unknown --lib --locked -- -D warnings`) failed with E0599 at `src/eval/builtin.rs:924`
  and `:934`: `os_hostname` calls `set_last_os_error`, which was compiled out of the wasm library.
  - `wasm-red-ffef1e8.log`: the same two errors at this branch's pre-fix head, on the Mac (`9b19989`,
    committed before the fix).
  - `77737d8`: the setter is compiled on every target. On wasm `os_hostname` answers `unsupported`
    and leaves `os_error()` 0, as on windows.
  - `wasm-green-f5fce2b.log`: clean at `f5fce2b`.
- **Windows.** `region_os_hostname_return` failed. There `os_hostname` answers `unsupported`, so the
  `else` arm's literal `"?"` is what leaves the region. No region holds it, so the run prints `?` and
  exits 0, and the ledger judges it `Conservatism`: the static rule is conservative there. That is the
  CI run's own record of the row.
  - `f5fce2b`: the row is judged by host. A unix host keeps `DynamicCounterpart`; any other host
    expects `Conservatism`, with that exit and that stdout.
  - `hostname-o2-f5fce2b.log`: `hostname_mirror` 4 passed at CI's heavy-entry profile, on the Mac
    (the unix branch).
  - `cargo fmt --check`: clean at `f5fce2b`.
  - The windows branch first runs on the next labelled run's Windows leg.

## 6. Done-when

- [x] the prediction committed first (`0438a4a`)
- [x] the rows red at trunk's code, by name (`a92c824`)
- [x] green at the change (`b61026b`)
- [x] the neighbours green, `cargo fmt --check` and clippy clean (`final-759eebc.log`,
      `final-8b87e90.log`, `clippy-fde53ad.log`)
- [ ] the gauntlet at the final head, every `END … exit=0`
- [ ] the plant `is91-plant-401`, red by name at the four rows
- [x] the wasm library warning-free: red `wasm-red-ffef1e8.log`, green `wasm-green-f5fce2b.log`
- [ ] the Windows leg green at the stack's head, on the next labelled run

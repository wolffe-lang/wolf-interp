# Prediction for wolf-interp#403: a `Copy` read passed before its own `mut` claim

Committed before the first change. Base: trunk `b59cd01` (lupin 0.1.63 plus 32 commits; the upstream
pin `5f1f1c94`).

## The issue

A call that passes one place twice, first `read` and then `mut`, where the place holds a `Copy` value:

```text
fn f(a: str, mut b: str) -> int { b = "xyz"; a.len }      called as f(name, mut name)
fn f(a: int, mut b: int) -> int { b = 7; a }              called as f(n, mut n)
```

The issue measures wolf 0.2.42 running both (`2` then `xyz`; `2` then `7`), and lupin 0.1.63 trapping
`exclusivity` on both. Measured again here with the published lupin 0.1.63 (the
`aarch64-apple-darwin` archive, sha256
`8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`): `trap(exclusivity)` for both.

## The rule (the specification, not the compiler's code)

`[mem.tier0.excl.4]`: arguments are evaluated left to right, and "a `mut` argument's claim takes effect
when the call is entered, not when its argument is evaluated". What an argument may not do to a claimed
place includes lending it into the same call, which the clause spells "a non-`Copy` place passed
`read`". A `Copy` value passed `read` is a copy: it lends nothing, whichever side of the claim it is
written on. `[mem.region.escape]`: "A `str` is `Copy`". So both programs run, and the `read` parameter
sees the value from before the call.

## What this machine does at the base

`fill_arg_list` (`src/eval/mod.rs`) treats a `Copy` read as a plain read only when the claim is already
pending (`copy_read_beside_own_claim`, ruling #17's order `f(mut a, a)`). A `Copy` read written first
meets no claim yet, so it is held as a `read` lend for the call's extent, with a Frozen protected tag.
The later argument's claim then meets that hold, and the machine traps `exclusivity`.

## The change

When a `mut` argument's place meets a `read` hold that THIS call's earlier argument made for a `Copy`
value, that hold was never a lend: it is withdrawn (the hold, its parameter-entry tag and its
protector) before the claim is checked, exactly as if the read had been written after the claim. A
non-`Copy` place passed `read` before its claim is still the lend the clause forbids, and still traps
(`f(xs, mut xs)`). Nothing is scanned ahead: an index inside a later argument still runs in its turn.

## What each row shows

- `copy_str_read_before_claim` (the issue's first program): red at the base, `trap(exclusivity)`;
  green, `exit(0)` with the compiler's stdout digest (`2`, `xyz`).
- `copy_int_read_before_claim` (the second): red, `trap(exclusivity)`; green, `exit(0)`, `2`, `7`.
- `non_copy_read_before_claim` (`f(xs, mut xs)` over a `List[int]`): green before and after,
  `trap(exclusivity)`, the dynamic meaning of the compiler's E1002 (`[conf.trap.map]`).
- Unit rows beside `a_copy_read_argument_beside_a_mut_one_is_two_phase`: the same two orders over a
  field (`f(p.x, mut p.x)`, `f(p.x, mut p)`), red then green; `a_non_copy_read_argument_conflicts_with_a_mut_one`
  unchanged.

## What must not move

Every corpus file answers as it did (the run ledger and the walk); `memory/prov_holy_grail.lu` and
`memory/prov_two_phase.lu` keep their protectors (a `Copy` read with no claim beside it is still held
and retagged as before); the fault and frontend snapshots; `fmt` and `clippy` of every target.

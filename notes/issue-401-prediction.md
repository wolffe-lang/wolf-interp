# Prediction for wolf-interp#401: `os_hostname`

Committed before the first change. Base: trunk `b59cd01` (lupin 0.1.63 plus 32 commits; the upstream
pin `5f1f1c94`, which predates the clause).

## The compiler's change

wolf 0.2.42 adds the prelude call `os_hostname` (wolf-lang `699204de`, `[os.hostname]` in its
`spec/11-os.md`, blob `351db62f` at the v0.2.42 tag `95e4053f`):

```text
os_hostname() -> str ! {io, unsupported, utf8}
```

It answers the kernel's node name as the kernel holds it: on a unix host the `nodename` field of
`uname`, every byte before its first NUL, nothing added, removed or looked up; at most 64 bytes on
linux and PAX and 255 on macOS, never truncated; an empty name answered empty. It is read on every call
and never kept. A name that is not UTF-8 is `utf8`, never decoded lossily. A kernel that refuses the
read is `io`, its number in `os_error()` (`[os.fs.error]`, which names `os_hostname` in its family).
Windows answers `unsupported`; the freestanding target refuses the call by name. Its bytes are built in
the ambient region, so the call is a `[mem.region.escape]` site, as `os_cwd` is.

The corpus rows of the same change, at the tag, byte for byte here under `tests/fixtures/hostname/`:

| row | blob | sha256 | check |
|---|---|---|---|
| `corpus/os/hostname_rows.lu` | `87feddb9` | `3117652a…f343a7` | `run(exit=0, stdout="agree: true\nbounded: true\nrow: true")` |
| `corpus/memory/region_os_hostname_charged.lu` | `fd3d2d13` | `d4d77394…bc2894` | `run(exit=0, stdout="charged true \| reclaimed true \| got true")` |
| `corpus/memory/region_os_hostname_return.lu` | `67861d41` | `e2d585f9…f76ac2` | `fail(E1010)` |

## What this machine does at the base

Measured with the published lupin 0.1.63 (`aarch64-apple-darwin`, sha256
`8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`): all three rows stop at
"`os_hostname` does not resolve", verdict `unsupported`; `lupin run` exits 4.

## The change

`os_hostname` joins the ambient names, with the declared row `{io, unsupported, utf8}` (so a handler
over exactly those three is exhaustive), and answers through nix's safe `uname` (the `feature`
feature, already enabled for `[os.uname]`; no new dependency, no `unsafe`): the node name's bytes,
`utf8` when they are not UTF-8, `io` with `os_error()` set to the host's number when `uname` fails,
`os_error()` 0 otherwise. On windows, and on a host with no `uname`, it answers `unsupported`, as
`os_name` and `os_arch` read the host they run on. The name is built in the ambient region as `os_cwd`'s
answer is, so a region's ledger is charged for it, and returning it out of the region it was asked in
is the escape `region_os_cwd_return.lu` already traps.

No pin advance: the vendored corpus stays at `5f1f1c94`, and the three rows ride as fixtures, as
earlier mirrors carried theirs.

## What each row shows

- `hostname_rows` (the first fixture, judged by its own header): red at the base (`unsupported`),
  green `exit(0)` with the declared stdout.
- `region_os_hostname_charged`: red (`unsupported`), green with the declared stdout.
- `region_os_hostname_return`: red (`unsupported`), green `trap(region-fault)`, the dynamic meaning
  of E1010 the run ledger already accepts for `region_os_cwd_return.lu`.
- A unit row: two calls in one program answer the same name, and the name equals what `uname`
  answers this test process.

## What must not move

No other call's answer; the corpus walk and the run ledger (no vendored file calls `os_hostname`);
`fmt` and `clippy` of every target.

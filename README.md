# wolf-interp

<img src="assets/wolf-logo.svg" alt="the wolf mark" width="120" align="right"/>

The reference interpreter for the wolf language. It is an independent,
executable reading of the specification, and the oracle the compiler
([wolf-lang](https://github.com/wolffe-lang/wolf-lang)) is
differentially tested against. The two implementations share the
pinned spec, the pinned corpus and the observation protocol they are
compared through, and no code. Wolf source files use the `.lu`
extension. This repo builds a binary named `lupin`.

Licensed under [GPL-3.0-or-later](LICENSE).

## Install

```sh
brew tap wolffe-lang/wolf && brew install lupin     # builds from source
yay -S lupin-bin                                    # Arch, prebuilt (lupin builds)
```

Or an archive from [releases](https://github.com/wolffe-lang/wolf-interp/releases).
The GNU/Linux archives (x86-64 and aarch64) need **glibc 2.35 or later**
(Ubuntu 22.04, Debian 12, Fedora 36+); 0.1.38's needed 2.39 and did not
start on Ubuntu 22.04 (wolf-lang#447).
The additional `lupin-<ver>-x86_64-unknown-linux-musl.tar.gz` archive is
fully static: ET_EXEC, no ELF interpreter and no dynamic section. It needs
no host libc, and can run on PAX's static ELF loader. Each release build
checks that ELF contract and prints the binary's SHA-256 before archiving.
Then:

```sh
printf 'fn main() {\n  print("hello, wolf")\n}\n' > hello.lu
lupin run hello.lu
```

## Building from source

```sh
git clone https://github.com/wolffe-lang/wolf-interp
cd wolf-interp
cargo build --release
```

The binary lands at `target/release/lupin`, which is how the transcripts
below spell it. The toolchain is pinned by `rust-toolchain.toml`. The
spec and corpus come from a pinned wolf-lang checkout: the `upstream/`
submodule when it is initialized, otherwise the tracked snapshot under
`vendor/upstream/`. A bare clone works without touching submodules
([manual](docs/manual/00-building.md)). `--version` names the binary's
version and the upstream pin it was built against:

```console
$ lupin --version
lupin 0.1.64… (wolf-interp, reference interpreter at pin …)
```

A build made at its release tag prints the bare version. Any other
build, including the one above unless you checked out the tag, carries
a `+dev.<commit>` suffix, so an off-tag build cannot be mistaken for the
release.

## Running a program

`examples/squares.lu`, in full:

```wolf
//! check: run(exit=0, stdout="sum of squares: 30")
//! phase: run

struct Point { x: int, y: int }

fn main() -> !int {
    var sum = 0
    region frame {
        var pts = List[Point]()
        for i in 0..5 { pts.push(Point { x: i, y: i * i }) }
        for p in pts { sum += p.y }
    }
    print("sum of squares: {sum}")
    0
}
```

Running the file takes no subcommand. The program's output passes
through, and its `exit(N)` becomes the process exit code:

```console
$ lupin examples/squares.lu
sum of squares: 30
```

Arguments after the filename belong to the program, not lupin. The
[`args` example](examples/args.lu) reads `env_arg0()` and `env_args()`:

```console
$ lupin examples/args.lu a b
examples/args.lu
[a]
[b]
```

Put lupin options before the filename (`lupin run --json FILE ARGS…`),
and use `--` before a filename beginning with `-`. On Linux an executable
file starting `#!/usr/bin/env lupin` runs directly with the same argv.

Failures are reported in full. `examples/overflow.lu` overflows an
`i32`. Arithmetic is checked in every build profile, so the program
traps. The diagnostic goes to stderr and cites the spec clause it
enforces, and the process exits `3`:

```console
$ lupin examples/overflow.lu
examples/overflow.lu: trap(overflow): `+` produced 2147483648, outside `i32` — checked arithmetic traps in every profile (X3); spell intended overflow `wrapping[i32]` [arith.checked] at 6:5
```

The exit codes are documented in the
[manual](docs/manual/01-running-programs.md): the program's own
`exit(N)`, `2` on a static-phase rejection, `3` on a trap, `4` on
`unsupported`. `lupin -` reads a program from stdin the same way.

The `//!` header is a conformance directive: the file states its own
expected outcome, in the grammar the corpus uses. `conform-run` is the
protocol surface. It runs the program and reports what it observed:

```console
$ lupin conform-run examples/squares.lu
examples/squares.lu: verdict=exit(0) phase_reached=run seeded=false
sum of squares: 30
```

The first line is the observation: the verdict and the deepest
pipeline phase that completed. The rest is the program's output.

## Scoped binding headers

Scoped binding headers and the known unit/row logical-operand refusals below
are available starting with 0.1.64.

A braced conditional or while loop can declare one local before its bool
condition, separated by a literal semicolon:

```wolf
if let n = read_count(); n > 0 { print("{n}") } else { print("{n}") }
while var n = next_count(); n > 0 { n -= 1 }
```

The if-header local is visible throughout the chain, including else, but
not afterward. The while-header local is initialized afresh before every
test, including after `continue` and on the final false test. Ordinary
`let`/`var`, destructuring and ownership rules apply; a header does not
create a region. Headers require braces, exactly one binder and an explicit
`;`. Assignment remains a statement, not an expression.

`&&` and `||` still require bool operands and short-circuit normally. Use
`if ready then action()` for a unit-returning action, not `ready && action()`.
The [phase guide](docs/manual/03-phases.md) describes the targeted known-type
refusals and the interpreter's unchanged no-full-typecheck boundary.

## The REPL

Bare `lupin` starts an interactive session, and `lupin repl` is the
explicit spelling. Declarations persist, and a trap does not end the
session. `:mem`, `:regions` and `:trace` show the memory model live. A
walkthrough is in the [manual](docs/manual/02-repl.md). `lupin eval
'CODE'` (or `-e`) evaluates one snippet the same way and exits.

```console
$ lupin
wolf> let s = "wolf"
wolf> let t = move s
wolf> s
trap(use-after-move): `s` was moved out and is uninitialized here [mem.tier0.move.2] at 0..1
  `s` moved here at 8..14
the session survives the trap; the world is as the fault left it [repl.trap.alive]
wolf> t
wolf : str
wolf> :quit
```

## Commands

| command | what it does |
|---|---|
| `run` | Run one program; output passes through live and the exit code is the program's (also `lupin FILE.lu`, no subcommand) |
| `eval` | Evaluate a snippet in a fresh session and print its value as the REPL would |
| `check` | Check files through the frontend only (lex, parse, resolve) and report diagnostics |
| `repl` | Interactive session; `--script` replays a recorded transcript |
| `script-host` | Run one long-lived script: real waits, limits per turn, and a record of how it ended |
| `conform-run` | Observe one program and emit a spec/06 observation record |
| `corpus` | Walk the pinned corpus and check every directive against this implementation |
| `lex`, `parse` | Run one frontend phase and dump its evidence |
| `diff-run` | Compare this implementation against the pinned compiler, corpus-wide |
| `conformance` | Export the versioned conformance bundle, or check an implementation against one |
| `fuzz` | Differential testing over generated programs, with reduction of anything divergent |
| `protocol` | Validate observation records against the spec/06 schema |

A subcommand name wins over a file of the same name: a file literally
named `repl` runs as `lupin run repl`. `lupin <command> --help` lists
the flags; the [manual](docs/manual/README.md) covers each command with
worked transcripts.

## Scope

The interpreter implements the dynamic semantics in full, and only the
static analysis needed to run programs. The type checker, borrow
checker and region checker are the compiler's. Every property they
prove statically is enforced dynamically here, so an ownership
violation surfaces as a runtime trap where the compiler would refuse
the program ([manual](docs/manual/03-phases.md)). Three of the memory
tier's static rules are refused here too, where the resolve rung sees
the shape with certainty: a call-site mode that disagrees with the
signature (E1007), a value reused in straight-line code after a `take`
argument moved it (E1001), and a `read` parameter's value returned or
stored into a `mut` parameter (E1002, `[mem.tier0.mode.read]`'s rule,
which is static). Of the 1191 entry
files in the pinned corpus, 951 reach the `run` rung on Unix. Windows
handles more calls through its specified unsupported host-error rows
instead of encountering named Unix refusals; the
[manual census](docs/manual/00-building.md) distinguishes those answers.
The corpus walk (`lupin corpus`) prints the exact ledger.

C variadic declarations and the `VaList` prelude are recognized. The
interpreter never executes a C variadic frame: calls and cursor builtins
are `unsupported` by name.

## Documentation

`docs/README.md` is the index. User-facing material lives in
[docs/manual/](docs/manual/README.md). The engineering documents (the
approximation contract, the divergence log, the bundle format) are
beside it in `docs/`. Every command/output pair in this README and in
the manual is real output from the pinned build, checked by a test. The
spec is normative, and this implementation is one reading of it.

The work notes, predictions and evidence records that used to live under
`notes/`, `ci/` and `docs/` are in this repository's history at
`3a7ad28b`: `git show 3a7ad28b:<path>` prints any of them. Comments
that cite such a path point there.

See [CONTRIBUTING.md](CONTRIBUTING.md) for the independence doctrine,
the gates, and the commit conventions.

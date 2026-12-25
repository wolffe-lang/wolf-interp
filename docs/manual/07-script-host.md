# Long-lived scripts

`lupin script-host FILE` runs a program that is meant to stay: it waits on a
Unix socket, answers what arrives, and may do so for days. `lupin run` is
built for programs that finish. It gives up on a wait after ten seconds and
on a program after fifty million evaluation steps, and neither suits a
script that is idle most of its life.

```sh
lupin script-host --report=/run/user/1000/layout.report layout.lu
```

The language is the same one. Only the machine around the program changes,
and only under this command.

## Waiting

A network wait sleeps in the kernel until a socket is ready or the wait's
own deadline passes. It has no upper limit, and an idle script uses no
processor time at all. When the other end closes, the wait answers and the
next read is `closed`, so a script that returns from `main` there ends with
its server.

A script does not catch signals: SIGTERM ends it.

## Limits

A **turn** is the work between two inputs. It begins when a wait, a read, an
accept or a sleep answers, and ends at the next. Time spent waiting is not
counted.

| option | default | limit |
|---|---|---|
| `--turn-steps` | 2000000 | evaluation steps in one turn |
| `--turn-ms` | 1000 | milliseconds of work in one turn |
| `--start-steps` | 10000000 | evaluation steps before the first input |
| `--start-ms` | 5000 | milliseconds of work before the first input |

`0` turns a limit off. One more is fixed: a thousand waits in a row that find
a socket ready, with nothing read, accepted, written or closed in between,
end the script. That is what a loop around a closed socket looks like.

The clock is read between steps, so a call that never returns is not seen.
A supervisor needs its own deadline for that.

## How it ended

The records are lines of JSON, appended to `--report`, or written to standard
error without it. `loaded` comes when the program is about to run, with each
of its files and that file's SHA-256. `end` comes last:

```json
{"lupin-script":1,"record":"end","reason":"turn-steps","status":4,"file":"layout.lu","line":41,"col":9,"detail":"2000000 evaluation steps in one turn","turns":812,"wakes":812,"peak_kib":21504}
```

| `reason` | exit status |
|---|---|
| `exit` | the script's own |
| `rejected`, with `code` | 2 |
| `trap`, with `kind`; `ub` | 3 |
| `refused`, `unsupported` | 4 |
| `start-steps`, `start-ms`, `turn-steps`, `turn-ms`, `spin` | 4 |

The record matters because a script may itself exit with 4. When there is no
`end` record, something outside ended the process.

`file`, `line` and `col` are left out where they cannot be told: a module made
of several files.

## Not served yet

Starting a process, replacing this one, TCP, and standard input are `refused`.
Standard input may be the script's own connection, so nothing else may read
it, and the script itself always comes from a path. A `select`
timer, and a network wait in a script that has started a task, are
`unsupported`. Files and socket paths stay inside the working directory, as
under `run`.

The limits keep a mistaken script from running away. They are not a sandbox,
and a script is not confined against its author's intent.

The command is served on Linux and macOS.

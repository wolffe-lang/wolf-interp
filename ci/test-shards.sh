#!/usr/bin/env bash
# ci/test-shards.sh — the test legs, sharded, with a stable key.
#
# Every OS runs `cargo test` as three shards plus a ladder job. Windows was
# sharded first (wolf-interp#121); linux and macOS followed (wolf-interp#123,
# #148) when the unsharded linux job was cancelled at the 355-minute timeout
# twice on the trunk push of 0cfc0cf (jobs 108652393221, 108714531246) and
# macOS ran 341.3 of 355 on the PR run of the same tree (job 108596027284).
# The same key serves all three: at 0cfc0cf it gives linux 5,691 / 5,654 /
# 5,137 s and macOS 6,405 / 4,892 / 5,161 s of test time per shard.
#
# WHY THIS EXISTS (wolf-interp#121). `cargo test` on `windows-latest` is
# 29,267 s — 8 h 08 m, measured at 552786e — against GitHub's 6 h job cap,
# which `timeout-minutes` can lower but never raise. The leg was therefore
# *cancelled*, not failed, on every head carrying #116's and #120's corpus
# growth, and wolf-interp had no windows coverage at all. Three shards fit,
# the widest at 2 h 49 m.
#
# Two properties this file exists to guarantee:
#
#   * THE KEY IS STABLE. A target's shard is a function of its NAME and of
#     nothing else — not of `ls` order, not of the set of targets present in
#     the run, not of anything a run discovers. So a failure names the same
#     shard twice, and a target a later lane adds never moves an existing
#     one onto a different shard.
#
#   * NOTHING FALLS BETWEEN THE SHARDS. The assignment is total: the eight
#     heavy targets are pinned by measurement, and every other target — one
#     that does not exist yet included — lands in a shard by `cksum` of its
#     own name. `ci/assert-shard-coverage.sh` then PROVES in CI that what
#     the shards actually ran is exactly what the macOS job ran on the same
#     head, rather than trusting the table below.
#
# Run from the repository root.
#
# Subcommands:
#   targets            every test binary this crate has, one name per line
#   shard-of NAME      the shard NAME belongs to
#   args N             the `cargo test` arguments for shard N
#   plan               the whole assignment as a table (printed into the log)
#   has-doc N          exit 0 when shard N runs the doc-tests
#   ran LOGFILE        the test binaries a `cargo test` log says actually RAN
#   tests LOGFILE      every test that log says ran: binary, test, outcome
#   tests-check LOGFILE  the per-test count reconciled with cargo's totals
#   smoke-args OMIT...   the `cargo test` arguments for every target EXCEPT the
#                      named ones (the PR smoke on windows and macOS, #207)
set -euo pipefail

SHARDS=3

# Pinned by measurement at 552786e: windows seconds from the three shards of
# run 35194715878, reconciled against the macOS job of run 35170259143 (whose
# per-target times sum to 15,564 s against an independently taken step total
# of 15,616 s). These eight targets are 29,233 s of the 29,267 s suite; the
# other forty-two are 34 s together, so their placement is noise and the hash
# may have them.
#
#   shard 1  run_corpus 8262 + divergence 1883              = 10,145 s
#   shard 2  doc_truth 5865 + region_machine 2220
#                           + rule_registry 1930            = 10,015 s
#   shard 3  export 4588 + cli 3998 + fuzz_smoke 488        =  9,074 s
#
# The binding constraint is `run_corpus`, which is ONE test binary at 8,262 s
# and grows with the corpus: no target-level split can divide it. This fix
# lasts until `run_corpus` alone passes the cap — about 2.4x today's corpus
# against a 330-minute timeout. Splitting *inside* a target is the next move,
# and it is a different mechanism.
#
# Re-measured at 725d86da (#357 and #359, ci/is85.md): one corpus file made every
# walk 1.47 times dearer on 11-01, and the windows fleet's slow machines run
# 1.7-1.9 times its fast ones. On the slowest, unoptimized, in seconds:
#
#   shard 1  run_corpus past 15,873 (cancelled) + divergence 3,777
#   shard 2  doc_truth 11,969 + region_machine 4,353 + rule_registry 3,635
#   shard 3  export 9,444 + cli 8,240 + fuzz_smoke 577
#
# #357 and #359 cut the work: `run_corpus` evaluates the corpus once and shares it
# (twelve walks became two, at once), the other corpus walks run on four
# threads, `lupin corpus` evaluates each entry once, and the heavy entries
# build at opt-level 2 with every debug check on, which the workflow's `test`
# job sets. Its first hosted run (42706939411) still put windows shard 2 at
# 236 minutes on a machine twice as slow as shard 1's for this work:
# `doc_truth` 8,057 s, `region_machine` 3,088, `rule_registry` 2,677. So
# `region_machine` moved to shard 1, beside `run_corpus` (1,316 s there)
# and `divergence` (1,455), and `doc_truth` keeps shard 2 with
# `rule_registry`. `ci/test-shards-test.sh` holds the pins.
shard_of() {
  case "$1" in
    run_corpus)     echo 1 ;;
    divergence)     echo 1 ;;
    # #357 and #359: beside run_corpus, off doc_truth's shard (ci/is85.md).
    region_machine) echo 1 ;;
    doc_truth)      echo 2 ;;
    rule_registry)  echo 2 ;;
    export)         echo 3 ;;
    cli)            echo 3 ;;
    fuzz_smoke)     echo 3 ;;
    # The doc-tests. `cargo test` with no target flag runs them; a shard's
    # `--lib --test …` never does, and `--doc` cannot share an invocation
    # with any other target flag, so the shard that owns `doc` runs a second
    # `cargo test --doc`. Before #148 no shard ran them at all (0 doc-tests
    # at 0cfc0cf, so nothing was lost yet — a hole with nothing in it).
    doc)            echo 3 ;;
    # `cksum` is POSIX and its CRC is the same number on every host we run
    # on (verified: macOS, linux and Git Bash agree), and it depends on the
    # name alone.
    *) echo $(( $(printf '%s' "$1" | cksum | cut -d' ' -f1) % SHARDS + 1 )) ;;
  esac
}

# The crate's test binaries: the lib unit tests, the bin unit tests, the
# lib's doc-tests, and one per `tests/*.rs`. `autotests` is on and Cargo.toml
# declares no `[[test]]`, so the directory IS the set — and
# `assert-shard-coverage.sh` checks that claim against what cargo itself
# reported running, from a different source.
targets() {
  echo lib
  echo bins
  echo doc
  local f
  for f in tests/*.rs; do
    [ -e "$f" ] || continue
    f=${f#tests/}
    echo "${f%.rs}"
  done
}

args() {
  local n="$1" t out=""
  for t in $(targets); do
    [ "$(shard_of "$t")" = "$n" ] || continue
    case "$t" in
      doc)  continue ;;  # its own invocation: see `has-doc`
      lib)  out="$out --lib" ;;
      bins) out="$out --bins" ;;
      *)    out="$out --test $t" ;;
    esac
  done
  # An empty argument list would make `cargo test` run the WHOLE suite, which
  # is the one failure this file must never have: a shard that looks like it
  # passed quickly while actually being the thing we are sharding.
  if [ -z "$out" ]; then
    echo "::error::shard $n of $SHARDS has no test target; refusing to emit an empty argument list" >&2
    exit 1
  fi
  printf '%s\n' "${out# }"
}

# #207: the PR smoke on windows and macOS. Every target the crate has, minus
# the heavy ones the workflow NAMES (its `SMOKE_OMITS`), so a target a later
# lane adds is in the smoke by default and the omissions are written in one
# place, in the workflow, where a reader of a smoke job looks. An omitted
# name that is not a target is refused: a stale omission list would otherwise
# go on "omitting" nothing while saying it omits something. The doc-tests are
# a separate invocation (`--doc` shares none), run unless `doc` is omitted.
smoke_args() {
  local t o out="" all
  all=$(targets)
  for o in "$@"; do
    if ! printf '%s\n' "$all" | grep -qxF "$o"; then
      echo "::error::smoke omits '$o', which is not a test target of this crate" >&2
      exit 1
    fi
  done
  for t in $all; do
    case " $* " in *" $t "*) continue ;; esac
    case "$t" in
      doc)  continue ;;
      lib)  out="$out --lib" ;;
      bins) out="$out --bins" ;;
      *)    out="$out --test $t" ;;
    esac
  done
  if [ -z "$out" ]; then
    echo "::error::the smoke omits every target; refusing to emit an empty argument list" >&2
    exit 1
  fi
  printf '%s\n' "${out# }"
}

# Exit 0 when shard N owns the doc-tests (and must run `cargo test --doc`).
has_doc() {
  [ "$(shard_of doc)" = "$1" ]
}

plan() {
  local t
  for t in $(targets); do
    printf '%s\t%s\n' "$(shard_of "$t")" "$t"
  done | sort
}

# What a `cargo test` log says actually ran. Measured from cargo's own
# `Running` lines rather than restated from the table above, so the coverage
# proof has two independent sources. Handles the windows spelling
# (`tests\foo.rs`, CRLF) and colour escapes.
#
# Anchored on `unittests ` and `tests/` so that a `Running `target/debug/lupin
# corpus`` line from a later `cargo run` step can never be counted as a test
# binary.
ran() {
  local esc
  esc=$(printf '\033')
  sed -e "s/${esc}\[[0-9;]*m//g" -e 's/\r$//' "$1" \
    | sed -n -E \
        -e 's#^[[:space:]]*Running unittests src[\\/]lib\.rs .*#lib#p' \
        -e 's#^[[:space:]]*Running unittests src[\\/]main\.rs .*#bins#p' \
        -e 's#^[[:space:]]*Running tests[\\/]([A-Za-z0-9_]+)\.rs .*#\1#p' \
        -e 's#^[[:space:]]*Doc-tests [A-Za-z0-9_]+[[:space:]]*$#doc#p' \
    | sort -u
}

# Every TEST a `cargo test` log says ran, as `binary<TAB>test<TAB>outcome`,
# sorted. The binary is the last `Running`/`Doc-tests` line above the test.
# This is the per-test list #148 diffed against the unsharded job, and what
# the coverage job checks for a test counted by two shards. The count is
# reconciled against cargo's own `test result:` totals by `tests-check`.
tests() {
  local esc
  esc=$(printf '\033')
  sed -e "s/${esc}\[[0-9;]*m//g" -e 's/\r$//' "$1" | awk '
    /^[[:space:]]*Running unittests src[\\\/]lib\.rs /  { b = "lib"; next }
    /^[[:space:]]*Running unittests src[\\\/]main\.rs / { b = "bins"; next }
    /^[[:space:]]*Running tests[\\\/][A-Za-z0-9_]+\.rs / {
      b = $2; sub(/^tests[\\\/]/, "", b); sub(/\.rs$/, "", b); next }
    /^[[:space:]]*Doc-tests [A-Za-z0-9_]+[[:space:]]*$/ { b = "doc"; next }
    b != "" && /^test .* \.\.\. (ok|ignored|FAILED)/ {
      line = $0; sub(/^test /, "", line)
      i = index(line, " ... "); name = substr(line, 1, i - 1)
      rest = substr(line, i + 5); split(rest, o, /[ ,]/)
      print b "\t" name "\t" o[1] }' | LC_ALL=C sort
}

# The per-test list's length must equal the sum of passed + failed + ignored
# over the log's `test result:` lines: two readings of the same run that do
# not share a parser. Prints both; exits 1 when they differ or are zero.
tests_check() {
  local esc listed summed
  esc=$(printf '\033')
  listed=$(tests "$1" | wc -l | tr -d ' ')
  summed=$(sed -e "s/${esc}\[[0-9;]*m//g" -e 's/\r$//' "$1" \
    | sed -n -E 's/^test result: [A-Za-z]+\. ([0-9]+) passed; ([0-9]+) failed; ([0-9]+) ignored.*/\1 \2 \3/p' \
    | awk '{ n += $1 + $2 + $3 } END { print n + 0 }')
  echo "per-test lines: $listed; cargo's test result totals: $summed"
  if [ "$listed" -eq 0 ] || [ "$listed" -ne "$summed" ]; then
    echo "::error::the per-test list ($listed) does not reconcile with cargo's totals ($summed)"
    return 1
  fi
}

case "${1:-}" in
  targets)  targets | sort ;;
  shard-of) shard_of "$2" ;;
  args)     args "$2" ;;
  plan)     plan ;;
  has-doc)  has_doc "$2" ;;
  ran)      ran "$2" ;;
  tests)    tests "$2" ;;
  tests-check) tests_check "$2" ;;
  smoke-args) shift; smoke_args "$@" ;;
  *) echo "usage: $0 {targets|shard-of NAME|args N|has-doc N|plan|ran LOGFILE|tests LOGFILE|tests-check LOGFILE|smoke-args OMIT...}" >&2; exit 2 ;;
esac

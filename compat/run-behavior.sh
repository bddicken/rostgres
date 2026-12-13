#!/bin/sh
# Run the behavior suite: the scenario tests in compat/behavior/tests, each
# sent statement by statement to two servers and compared.  See
# compat/behavior/README.md.
#
# usage: compat/run-behavior.sh [options] [TEST...]
#
#   TEST...          a test (smoke/basics) or a directory of tests (smoke);
#                    default: all of them
#   --a PREFIX       install prefix of the reference server (default: the oracle)
#   --b PREFIX       install prefix of the server under test
#                    (default: this tree's build/install)
#   --self           compare the oracle with itself.  A new test must pass
#                    this before it means anything: it shows that the test
#                    gives the same answers twice.
#   --protocol MODE  simple (default), extended, or binary: send every
#                    statement through the extended query protocol, with
#                    results (and, for binary, parameters) in text or in
#                    binary format
#   --variant NAME   run under the settings of that section of
#                    compat/behavior/variants, on both servers
#   --all-variants   the default run, then every variant in turn
#   --conf LINE      a postgresql.conf line for both servers
#   --no-restore     do not load each test's dump into a new database
#   --jobs N         tests to run at a time (two servers each)
#   --conf-b LINE    a postgresql.conf line for server b only, to make it
#                    differ on purpose
#   --keep           keep clusters and write transcripts for passing tests too
#   --sides-in-turn  run a test's two servers one after the other, not at
#                    the same time: for timing (with --jobs 1)
#   --timings FILE   each server's seconds per test, as TSV
#   --step-timings FILE  each server's seconds per step, as TSV
#   --max-report N   differing steps to show per test (default 3)
#   --step-timeout SECONDS, --no-dump, --work DIR, --out DIR, --client PREFIX
#
# Exit status: 0 if every test is identical on both servers, 1 if not,
# 2 if the suite could not run.
set -eu

top=$(cd "$(dirname "$0")/.." && pwd)

# The oracle is not in git.  In a git worktree, use the main checkout's.
oracle=$top/.oracle/install
if [ ! -x "$oracle/bin/postgres" ]; then
	main=$(dirname "$(git -C "$top" rev-parse --path-format=absolute --git-common-dir)")
	oracle=$main/.oracle/install
fi

a=$oracle
b=$top/build/install
all=false
n=$#
while [ "$n" -gt 0 ]; do
	n=$((n - 1))
	case $1 in
	--a) a=$2; n=$((n - 1)); shift 2 ;;
	--b) b=$2; n=$((n - 1)); shift 2 ;;
	--self) b=; shift ;;
	--all-variants) all=true; shift ;;
	*) set -- "$@" "$1"; shift ;;
	esac
done
[ -n "$b" ] || b=$a

for prefix in "$a" "$b"; do
	if [ ! -x "$prefix/bin/postgres" ]; then
		echo "no server installed at $prefix (see port/HANDOFF.md, or pass --a/--b)" >&2
		exit 2
	fi
done

(cd "$top" && cargo build --quiet --release --offline --package compat)

run() {
	"$top/target/release/compat" behavior \
		--a "$a" --b "$b" --suite "$top/compat/behavior" --out "$top/target/behavior" "$@"
}

if ! $all; then
	run "$@"
	exit $?
fi

# Every variant, whatever the earlier ones found; the worst status wins.
status=0
run "$@" || status=$?
for variant in $(sed -n 's/^\[\(.*\)\]$/\1/p' "$top/compat/behavior/variants"); do
	echo
	echo "== variant $variant"
	run --variant "$variant" "$@" || { rc=$?; [ $rc -gt $status ] && status=$rc; }
done
exit $status

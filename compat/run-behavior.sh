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
#                    results in text or in binary format
#   --jobs N         tests to run at a time (two servers each)
#   --conf-b LINE    a postgresql.conf line for server b only, to make it
#                    differ on purpose
#   --keep           keep clusters and write transcripts for passing tests too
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
n=$#
while [ "$n" -gt 0 ]; do
	n=$((n - 1))
	case $1 in
	--a) a=$2; n=$((n - 1)); shift 2 ;;
	--b) b=$2; n=$((n - 1)); shift 2 ;;
	--self) b=; shift ;;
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

exec "$top/target/release/compat" behavior \
	--a "$a" --b "$b" --suite "$top/compat/behavior" --out "$top/target/behavior" "$@"

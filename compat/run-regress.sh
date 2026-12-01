#!/bin/sh
# Run upstream's core regression suite against two servers through the
# recording proxy and compare what each server sent, message by message.
#
# The suite is run serially (pg_regress --max-connections=1) so that object
# IDs and connection order are the same on both sides.  pg_regress's own
# pass/fail verdict against the expected files is not what is being checked
# here and is only reported for information; the verdict is the comparison.
#
# Some answers differ every time even from the same server: the tests read a
# timestamp or a statistics counter into a psql variable and use it later.
# compat/regress.volatile lists those message positions, and they are not
# compared.  The list is built by running the oracle several times and noting
# where it disagrees with itself (--calibrate).  It is tied to the pinned
# upstream test suite; recalibrate after merging an upstream release.  A
# difference in a statistics counter or timestamp that is not on the list
# yet means the list needs another calibration round, not that the port is
# wrong.
#
# usage: compat/run-regress.sh [options] [TEST...]
#
#   --a PREFIX:BUILD   first server:  install prefix and Meson build directory
#   --b PREFIX:BUILD   second server
#                      (defaults: the oracle, and this tree's build/)
#   --calibrate N      instead of comparing two servers, run the oracle N
#                      times (N >= 2) and add every position where the runs
#                      disagree to compat/regress.volatile
#   --work DIR         where to put clusters, sockets and recordings
#                      (default: a new directory under $TMPDIR; must be short,
#                      because Unix socket paths are limited to ~100 bytes)
#   --keep             keep the work directory even if the runs are identical
#   TEST...            run only these tests instead of the full schedule
#                      (test_setup is always run first)
set -eu

top=$(cd "$(dirname "$0")/.." && pwd)
oracle_prefix=$top/.oracle/install
oracle_build=$top/.oracle/build
oracle_src=$top/.oracle/src

a=$oracle_prefix:$oracle_build
b=$top/build/install:$top/build
work=
keep=false
calibrate=0
tests=
volatile=$top/compat/regress.volatile

while [ $# -gt 0 ]; do
	case $1 in
	--a) a=$2; shift 2 ;;
	--b) b=$2; shift 2 ;;
	--calibrate) calibrate=$2; shift 2 ;;
	--work) work=$2; shift 2 ;;
	--keep) keep=true; shift ;;
	-*) echo "unknown option $1" >&2; exit 2 ;;
	*) tests="$tests $1"; shift ;;
	esac
done

compat=$top/target/release/compat
(cd "$top" && cargo build --quiet --release --offline --package compat)

if [ -z "$work" ]; then
	work=$(mktemp -d "${TMPDIR:-/tmp}/oxc.XXXXXX")
else
	mkdir -p "$work"
fi
# Normalize (TMPDIR often ends in a slash): the directory name is masked out
# of the recordings, so it has to be spelled the way the server will spell it.
work=$(cd "$work" && pwd)

# The client side is the oracle's for both servers: same psql, same
# pg_regress, same input files.  Only the server differs.
client_bin=$oracle_prefix/bin
regress_src=$oracle_src/src/test/regress
pg_regress=$oracle_build/src/test/regress/pg_regress

# run_side NAME PREFIX BUILD PORT
run_side() {
	name=$1; prefix=$2; build=$3; port=$4
	root=$work/$name
	mkdir -p "$root/s" "$root/p" "$root/out"

	if [ ${#root} -gt 70 ]; then
		echo "work directory path is too long for a Unix socket: $root" >&2
		return 2
	fi

	"$prefix/bin/initdb" -D "$root/data" --auth trust --no-sync --no-instructions \
		--encoding=UTF8 --locale=C --lc-messages=C >"$root/initdb.log" 2>&1

	# The first block is what pg_regress gives a temporary instance.
	cat >>"$root/data/postgresql.conf" <<-CONF

	log_autovacuum_min_duration = 0
	log_autoanalyze_min_duration = 0
	log_checkpoints = on
	log_line_prefix = '%m %b[%p] %q%a '
	log_lock_waits = on
	log_temp_files = 128kB
	max_prepared_transactions = 2

	listen_addresses = ''
	unix_socket_directories = '$root/s'
	port = $port
	fsync = off
	# Autovacuum starts by the clock: on a loaded machine the suite runs
	# for more than the default autovacuum_naptime of one minute, and then
	# each server analyzes a different set of tables.  An analyze can take
	# OIDs (TOAST values of pg_statistic), so the servers would hand out
	# different table OIDs and the recordings would differ for no reason
	# in either server.  Autovacuum stays on (ten tests of the suite fail
	# with it off) but does not wake up during the run.
	autovacuum_naptime = 1d
	CONF

	"$prefix/bin/pg_ctl" -D "$root/data" -l "$root/server.log" -w start >"$root/pg_ctl.log" 2>&1

	"$compat" proxy --listen "$root/p" --server "$root/s" --port "$port" \
		--out "$root/trace" --mask "$root" --mask "$build/src/test/regress" \
		2>"$root/proxy.log" &
	proxy_pid=$!

	# Wait for the proxy's socket.
	i=0
	while [ ! -S "$root/p/.s.PGSQL.$port" ] && [ $i -lt 100 ]; do
		sleep 0.05
		i=$((i + 1))
	done

	if [ -n "$tests" ]; then
		what="test_setup $tests"
	else
		what="--schedule=$regress_src/parallel_schedule"
	fi

	status=0
	# shellcheck disable=SC2086
	"$pg_regress" \
		--inputdir="$regress_src" --expecteddir="$regress_src" \
		--bindir="$client_bin" --dlpath="$build/src/test/regress" \
		--host="$root/p" --port="$port" \
		--max-connections=1 --dbname=regression \
		--outputdir="$root/out" \
		$what >"$root/pg_regress.log" 2>&1 || status=$?

	: >"$root/trace/stop"
	wait "$proxy_pid" || true
	"$prefix/bin/pg_ctl" -D "$root/data" -m fast -w stop >>"$root/pg_ctl.log" 2>&1 || true

	summary=$(grep -E '^# (All [0-9]+ tests passed|[0-9]+ of [0-9]+ tests failed)' "$root/pg_regress.log" | tail -1)
	echo "$name: pg_regress exit $status ${summary:+($summary)}"
	if [ "$status" -gt 1 ]; then
		echo "$name: pg_regress could not run; see $root/pg_regress.log" >&2
		return 2
	fi
}

if [ "$calibrate" -ge 2 ]; then
	pids=
	dirs=
	i=1
	while [ $i -le "$calibrate" ]; do
		run_side "c$i" "$oracle_prefix" "$oracle_build" $((54610 + i)) &
		pids="$pids $!"
		dirs="$dirs $work/c$i/trace"
		i=$((i + 1))
	done
	rc=0
	for pid in $pids; do
		wait "$pid" || rc=$?
	done
	if [ $rc -ne 0 ]; then
		echo "a run failed; work directory kept: $work" >&2
		exit 2
	fi
	# shellcheck disable=SC2086
	"$compat" calibrate "$volatile" $dirs
	$keep || rm -rf "$work"
	exit 0
fi

run_side a "${a%%:*}" "${a#*:}" 54601 &
pid_a=$!
run_side b "${b%%:*}" "${b#*:}" 54602 &
pid_b=$!
rc=0
wait $pid_a || rc=$?
wait $pid_b || rc=$?
if [ $rc -ne 0 ]; then
	echo "a run failed; work directory kept: $work" >&2
	exit 2
fi

echo "a = ${a%%:*}"
echo "b = ${b%%:*}"
[ -f "$volatile" ] || : >"$volatile"
if "$compat" compare "$work/a/trace" "$work/b/trace" --volatile "$volatile"; then
	if $keep; then
		echo "work directory: $work"
	else
		rm -rf "$work"
	fi
	exit 0
else
	echo "work directory kept: $work"
	exit 1
fi

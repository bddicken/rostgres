#!/bin/sh
# The training workload of a profile-guided build (port/tools/pgo-build.sh):
# run a broad mix of work against an instrumented build, whose processes
# add their counts to the profile files named by LLVM_PROFILE_FILE when
# they exit.
#
# usage: port/perf/pgo-train.sh <build dir> <install prefix>
#
# It must not be sqlbench.py's statements, on which the gain is measured:
# a profile trained on the benchmark overstates the gain.  The parts, in
# order ($PGO_TRAIN_PARTS, default all three):
#
#   regress   the core regression suite (meson test --suite setup --suite
#             regress), which reaches every executor node, data type and
#             utility command, with the instrumented tree in tmp_install;
#             twice: as the suite runs it (SQL_ASCII, no locale), and with
#             UTF8 databases, as servers mostly run (the multibyte paths of
#             the string functions are not reached otherwise; tests whose
#             output differs under UTF8 fail, which does not matter here);
#   pgbench   pgbench at scale 10, 4 clients, TPC-B-like and select-only,
#             each with the simple and the prepared protocol,
#             $PGO_TRAIN_SECS (30) seconds each, on a throwaway cluster;
#   behavior  the behavior suite's scenarios (compat/run-behavior.sh),
#             against the instrumented install on both sides.
#
# One more part is not in the default, and is there only to measure how
# much a profile overfits:
#
#   sqlbench  sqlbench.py's workloads, one round, the instrumented install
#             on both sides: training on the benchmark itself.
#
# A test that fails under instrumentation (a stack depth test can) does
# not stop the training; the script says so.  Logs go to
# <build dir>/pgo-train/.  Every server is stopped with
# a fast shutdown: a process that leaves by _exit() writes no counts.
set -eu

build=$1; prefix=$2
top=$(cd "$(dirname "$0")/../.." && pwd)
parts=${PGO_TRAIN_PARTS:-regress pgbench behavior}
secs=${PGO_TRAIN_SECS:-30}
: "${LLVM_PROFILE_FILE:?set LLVM_PROFILE_FILE (port/tools/pgo-build.sh does)}"
export LLVM_PROFILE_FILE

say() { printf 'pgo-train: %s\n' "$*" >&2; }

# Under /tmp, not $TMPDIR: a Unix socket's path has to be short.
w=$(mktemp -d /tmp/pgotr.XXXXXX)
logs=$build/pgo-train
mkdir -p "$logs"
trap '"$prefix/bin/pg_ctl" -D "$w/data" -m fast -w stop >/dev/null 2>&1 || true; rm -rf "$w"' EXIT

for part in $parts; do
	t0=$(date +%s)
	case $part in
	regress)
		meson test -C "$build" -q --suite setup --suite regress >"$logs/regress.log" 2>&1 ||
			say "regress: a test failed under instrumentation (training goes on); see $logs/regress.log"
		PG_TEST_INITDB_EXTRA_OPTS="-E UTF8 --locale=C" \
			meson test -C "$build" -q --suite setup --suite regress >"$logs/regress-utf8.log" 2>&1 || true
		;;
	pgbench)
		port=$((50000 + $$ % 10000))
		"$prefix/bin/initdb" -D "$w/data" --auth trust --no-sync --no-instructions \
			--encoding=UTF8 --locale=C >/dev/null
		mkdir -p "$w/s"
		printf "listen_addresses = ''\nunix_socket_directories = '%s'\nport = %s\nshared_buffers = 256MB\nmax_wal_size = 2GB\n" \
			"$w/s" "$port" >>"$w/data/postgresql.conf"
		"$prefix/bin/pg_ctl" -D "$w/data" -l "$logs/pgbench-server.log" -w start >/dev/null
		"$prefix/bin/pgbench" -h "$w/s" -p "$port" -i -s 10 -q postgres >/dev/null 2>&1
		for mode in tpcb select; do
			for proto in simple prepared; do
				flag=; [ $mode = select ] && flag=-S
				tps=$("$prefix/bin/pgbench" -h "$w/s" -p "$port" -c 4 -j 4 -T "$secs" -M $proto $flag postgres 2>&1 |
					sed -n 's/^tps = \([0-9.]*\).*/\1/p')
				say "pgbench $mode $proto: ${tps:-?} tps"
			done
		done
		"$prefix/bin/pg_ctl" -D "$w/data" -m fast -w stop >/dev/null
		rm -rf "$w/data"
		;;
	behavior)
		"$top/compat/run-behavior.sh" --self --a "$prefix" --work "$w/behavior" \
			--out "$logs/behavior" >"$logs/behavior.log" 2>&1 ||
			say "behavior: not every test was identical under instrumentation (training goes on)"
		;;
	sqlbench)
		python3 "$top/port/perf/sqlbench.py" --a "$prefix" --b "$prefix" --rounds 1 \
			>"$logs/sqlbench.log" 2>&1 || say "sqlbench failed: see $logs/sqlbench.log"
		;;
	*)
		say "unknown part $part"
		exit 2
		;;
	esac
	say "$part: $(($(date +%s) - t0)) s"
done

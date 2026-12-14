#!/bin/sh
# Instructions retired by one backend on a fixed script of short statements
# (port/perf/oltpcount.c): the measure for the OLTP path, where pgbench's
# tps moves by several percent from run to run.
#
#   port/perf/oltp.sh <install> <template dir> <script> [runs]
#
# <script> is one of
#   select          30,000 x pgbench's select-only statement, prepared
#   tpcb            6,000 pgbench TPC-B transactions, prepared
#   select-simple   the same, simple protocol
#   tpcb-simple
#   short           sqlbench.py's "script: 12k short selects"
#   catalog         sqlbench.py's "script: catalog queries and DDL"
# or one of these with "-single" appended (select-single, ...): the same
# statements in a single-user backend, read from a file, the prepared ones
# as PREPARE and EXECUTE.  The count comes from icount() (icount.c, built
# here) called before and after; the backend makes few system calls this
# way, so the noise is lower, about 0.05% to 0.3%.  The extended protocol
# (Bind, Execute, Sync) is not exercised by these.
#
# The template data directory is created on first use (initdb, sqlbench.py's
# settings and tables, pgbench -i -s 20, autovacuum off; about a minute) and
# never written afterwards (fsync is off in it: the kernel's work for an
# fsync is counted, and varies a lot): every run starts a server on a fresh copy of it
# (a clone on APFS, so instant on macOS), runs the script once to warm up,
# then measures it.  One template can serve every install of 19.0's on-disk
# format, which gives all of them the very same data.  On macOS the server
# is started without ASLR.
#
# Prints one line per measured run, then the minimum of each column:
#   instructions <n>  cycles <n>  seconds <s>  sys <kernel time>
# Only the backend serving the script is counted, from after the warm-up to
# before disconnection.  The count includes the kernel's work for that
# backend (system calls, and interrupts and preemption, which grow with the
# machine's load), so runs differ by up to 2% on a busy machine, all of it
# upward from a floor that repeats to about 0.05%: compare the minima.
#
# The prepared scripts are sent in pipelines of 100 statements, each with
# its own Sync, so each statement is still its own implicit transaction as
# in pgbench; the backend then reads its input in batches, which takes most
# of the kernel's share, and of the noise, out of the count.
# OLTP_PIPELINE=0 sends one statement at a time, as pgbench does.  The
# read-only scripts are measured OLTP_REPEAT (default 3) times per server
# start; tpcb changes the data, so it is measured once per start.
set -eu
p=$1; tmpl=$2; what=$3; runs=${4:-3}
here=$(cd "$(dirname "$0")" && pwd)
bin=${OLTP_TOOLS:-/tmp/oltp-tools-$(id -u)}
port=${OLTP_PORT:-55490}
mkdir -p "$bin"
if [ ! -x "$bin/oltpcount" ] || [ "$here/oltpcount.c" -nt "$bin/oltpcount" ]; then
	cc -O2 -o "$bin/oltpcount" "$here/oltpcount.c" -I"$("$p/bin/pg_config" --includedir)" \
		-L"$("$p/bin/pg_config" --libdir)" -lpq -Wl,-rpath,"$("$p/bin/pg_config" --libdir)"
fi
launch=
if [ "$(uname)" = Darwin ]; then
	if [ ! -x "$bin/noaslr" ]; then
		cat >"$bin/noaslr.c" <<'EOF'
#include <spawn.h>
#include <stdio.h>
extern char **environ;
#ifndef _POSIX_SPAWN_DISABLE_ASLR
#define _POSIX_SPAWN_DISABLE_ASLR 0x0100
#endif
int main(int argc, char **argv) {
	posix_spawnattr_t a; pid_t pid;
	posix_spawnattr_init(&a);
	posix_spawnattr_setflags(&a, POSIX_SPAWN_SETEXEC | _POSIX_SPAWN_DISABLE_ASLR);
	int r = posix_spawn(&pid, argv[1], NULL, &a, argv + 1, environ);
	fprintf(stderr, "posix_spawn failed %d\n", r);
	return 127;
}
EOF
		cc -O2 -o "$bin/noaslr" "$bin/noaslr.c"
	fi
	launch=$bin/noaslr
fi

if [ ! -d "$tmpl" ]; then
	echo "oltp.sh: creating $tmpl" >&2
	"$here/single.sh" "$p" "$tmpl" "SELECT 1" 1 >/dev/null
	printf "autovacuum = off\nsynchronous_commit = on\nfsync = off\n" >>"$tmpl/postgresql.conf"
	s=$(mktemp -d /tmp/oltps.XXXX)
	"$p/bin/pg_ctl" -D "$tmpl" -o "-k $s -p $port" -l "$s/log" -w start >/dev/null
	"$p/bin/pgbench" -h "$s" -p "$port" -i -s 20 postgres >/dev/null 2>&1
	"$p/bin/psql" -X -q -h "$s" -p "$port" -d postgres -c "VACUUM ANALYZE" -c CHECKPOINT 2>/dev/null
	"$p/bin/pg_ctl" -D "$tmpl" -w stop >/dev/null
	rm -rf "$s"
fi

case $what in
*-single)
	if [ ! -f "$bin/icount.so" ] || [ "$here/icount.c" -nt "$bin/icount.so" ]; then
		if [ "$(uname)" = Darwin ]; then so="-bundle -undefined dynamic_lookup"; else so="-shared -fPIC"; fi
		cc -O2 $so -I"$("$p/bin/pg_config" --includedir-server)" -o "$bin/icount.so" "$here/icount.c"
	fi
	f=$bin/$what.sql
	python3 - "$here" "${what%-single}" "$bin/icount.so" >"$f" <<'PY'
import random, re, sys
sys.path.insert(0, sys.argv[1])
import sqlbench
what, so = sys.argv[2], sys.argv[3]
r = random.Random(1)
head = [f"CREATE FUNCTION pg_temp.icount() RETURNS bigint LANGUAGE c AS '{so}', 'icount'",
        f"CREATE FUNCTION pg_temp.ccount() RETURNS bigint LANGUAGE c AS '{so}', 'ccount'"]
body = []
prep = not what.endswith("-simple")
base = what[:-7] if what.endswith("-simple") else what
tpcb = ["UPDATE pgbench_accounts SET abalance = abalance + $1 WHERE aid = $2",
        "SELECT abalance FROM pgbench_accounts WHERE aid = $1",
        "UPDATE pgbench_tellers SET tbalance = tbalance + $1 WHERE tid = $2",
        "UPDATE pgbench_branches SET bbalance = bbalance + $1 WHERE bid = $2",
        "INSERT INTO pgbench_history (tid, bid, aid, delta, mtime) VALUES ($1, $2, $3, $4, CURRENT_TIMESTAMP)"]
types = ["int, int", "int", "int, int", "int, int", "int, int, int, int"]
def stmt(i, sql, args):
    if prep:
        return f"EXECUTE t{i}({', '.join(map(str, args))})"
    return re.sub(r"\$(\d)", lambda m: str(args[int(m.group(1)) - 1]), sql)
if base == "select":
    if prep:
        head.append("PREPARE t1(int) AS " + tpcb[1])
    for _ in range(30000):
        body.append(stmt(1, tpcb[1], [r.randint(1, 2000000)]))
elif base == "tpcb":
    if prep:
        head += [f"PREPARE t{i}({types[i]}) AS {tpcb[i]}" for i in range(5)]
    for _ in range(6000):
        aid, bid, tid, delta = r.randint(1, 2000000), r.randint(1, 20), r.randint(1, 200), r.randint(-5000, 5000)
        body += ["BEGIN", stmt(0, tpcb[0], [delta, aid]), stmt(1, tpcb[1], [aid]), stmt(2, tpcb[2], [delta, tid]),
                 stmt(3, tpcb[3], [delta, bid]), stmt(4, tpcb[4], [tid, bid, aid, delta]), "END"]
else:
    text = (sqlbench.small_statements if base == "short" else sqlbench.catalog_statements)()
    body = [s.strip() for s in text.split(";") if s.strip()]
# the body twice: once to warm up, once measured
print("\n".join(head + body + ["SELECT pg_temp.icount() AS zzi0, pg_temp.ccount() AS zzc0"] + body +
                ["SELECT pg_temp.icount() AS zzi1, pg_temp.ccount() AS zzc1"]))
PY
	w=$(mktemp -d /tmp/oltpw.XXXX)
	trap 'rm -rf "$w"' EXIT
	i=0
	while [ "$i" -lt "$runs" ]; do
		i=$((i + 1))
		rm -rf "$w/data"
		if [ "$(uname)" = Darwin ]; then cp -c -R "$tmpl" "$w/data"; else cp -R "$tmpl" "$w/data"; fi
		rm -f "$w/data/postmaster.pid"
		t0=$(date +%s)
		$launch "$p/bin/postgres" --single -D "$w/data" postgres <"$f" 2>"$w/err" |
			awk '{gsub(/"/, "")} /zzi0 =/{i0=$4} /zzc0 =/{c0=$4} /zzi1 =/{i1=$4} /zzc1 =/{c1=$4}
				END{if (i1 == "") exit 1; printf "instructions %d  cycles %d\n", i1 - i0, c1 - c0}' |
			tee -a "$w/res" || { cat "$w/err" >&2; exit 1; }
	done
	awk 'NR == 1 || $2 < i { i = $2 } NR == 1 || $4 < c { c = $4 }
		END { printf "min  instructions %d  cycles %d  (%d runs)\n", i, c, NR }' "$w/res"
	exit 0 ;;
esac

pl=${OLTP_PIPELINE:-100}
rep=${OLTP_REPEAT:-3}
case $what in
select) args="-M prepared -P $pl -n 30000 select" ;;
tpcb) args="-M prepared -P $pl -n 6000 tpcb"; rep=1 ;;
select-simple) args="-M simple -n 30000 select" ;;
tpcb-simple) args="-M simple -n 6000 tpcb"; rep=1 ;;
short | catalog)
	f=$bin/$what.sql
	python3 - "$here" "$what" >"$f" <<'PY'
import sys
sys.path.insert(0, sys.argv[1])
import sqlbench
print((sqlbench.small_statements if sys.argv[2] == "short" else sqlbench.catalog_statements)(), end="")
PY
	args=$f ;;
*) echo "oltp.sh: unknown script $what" >&2; exit 2 ;;
esac

w=$(mktemp -d /tmp/oltpw.XXXX)
trap '"$p/bin/pg_ctl" -D "$w/data" -m immediate stop >/dev/null 2>&1 || true; rm -rf "$w"' EXIT
i=0
while [ "$i" -lt "$runs" ]; do
	i=$((i + 1))
	rm -rf "$w/data"
	if [ "$(uname)" = Darwin ]; then cp -c -R "$tmpl" "$w/data"; else cp -R "$tmpl" "$w/data"; fi
	rm -f "$w/data/postmaster.pid"
	$launch "$p/bin/postgres" -D "$w/data" -k "$w" -p "$port" >"$w/log" 2>&1 &
	n=0
	until "$p/bin/pg_isready" -q -h "$w" -p "$port"; do
		n=$((n + 1)); [ $n -gt 300 ] && { cat "$w/log" >&2; exit 1; }
		sleep 0.1
	done
	"$bin/oltpcount" -h "$w" -p "$port" -w -r "$rep" $args | tee -a "$w/res"
	"$p/bin/pg_ctl" -D "$w/data" -m fast -w stop >/dev/null
done
awk 'NR == 1 || $2 < i { i = $2 } NR == 1 || $4 < c { c = $4 } NR == 1 || $6 < t { t = $6 }
	END { printf "min  instructions %d  cycles %d  seconds %.3f  (%d runs)\n", i, c, t, NR }' "$w/res"

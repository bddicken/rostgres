#!/bin/sh
# Exercise every wal_sync_method with fsync = on.
#
# usage: port/tests/wal-sync-methods.sh BINDIR WORKDIR PORT [extra postgresql.conf line]
#
# The test suites run their clusters with fsync = off, so xlog.c's sync code
# (issue_xlog_fsync, the O_SYNC and O_DSYNC open flags, assign_wal_sync_method
# switching while a segment is open) is built but never executed by them.
# For every method the build at BINDIR offers this makes a cluster in WORKDIR
# with fsync = on, commits, switches a segment, changes to every other method
# and back while the server runs, stops it in immediate mode, lets it recover
# and counts what survived.  The output has no timings or paths: run it for
# this tree and for the oracle and compare the two with diff.
#
#   port/tests/wal-sync-methods.sh $PWD/build/install/bin   <scratch>/a 54890 > a.out
#   port/tests/wal-sync-methods.sh $PWD/.oracle/install/bin <scratch>/b 54891 > b.out
#
# On Linux, in the container of port/docker/test.sh (the script on standard
# input, the build volume of the tree at /work):
#
#   docker run --rm -i --volume <volume>:/work \
#     -e LD_LIBRARY_PATH=/work/build/tmp_install/work/install/lib:/work/build/tmp_install/work/install/lib/aarch64-linux-gnu \
#     rostgres-dev sh -s -- /work/build/tmp_install/work/install/bin /work/fsync-test 54890 \
#     < port/tests/wal-sync-methods.sh
#
# WORKDIR must be on a real file system, not in /tmp.  Servers are stopped
# with pg_ctl; the data directories are removed at the end of each method.
B=$1; W=$2; P=$3; EXTRA=${4:-}
export PGPORT=$P PGHOST=127.0.0.1 PGDATABASE=postgres LC_ALL=C
q() { "$B/psql" -X -q -A -t -v ON_ERROR_STOP=1 -c "$1" 2>&1; }
rm -rf "$W/probe"; mkdir -p "$W"
"$B/initdb" -D "$W/probe" -A trust >/dev/null 2>&1 || { echo "initdb probe failed"; exit 1; }
printf "port = %s\nlisten_addresses = '127.0.0.1'\nunix_socket_directories = ''\n" "$P" >> "$W/probe/postgresql.conf"
"$B/pg_ctl" -D "$W/probe" -w -l "$W/probe.log" start >/dev/null || { echo "probe start failed"; exit 1; }
METHODS=$(q "select array_to_string(enumvals, ' ') from pg_settings where name = 'wal_sync_method'")
echo "methods: $METHODS; default: $(q 'show wal_sync_method')"
"$B/pg_ctl" -D "$W/probe" -w -m fast stop >/dev/null; rm -rf "$W/probe" "$W/probe.log"
for M in $METHODS; do
  D="$W/d-$M"; L="$W/log-$M"; rm -rf "$D"
  "$B/initdb" -D "$D" -A trust >/dev/null 2>&1 || { echo "$M: initdb FAILED"; continue; }
  printf "port = %s\nlisten_addresses = '127.0.0.1'\nunix_socket_directories = ''\nfsync = on\nwal_sync_method = %s\nlog_min_messages = warning\n%s\n" "$P" "$M" "$EXTRA" >> "$D/postgresql.conf"
  if ! "$B/pg_ctl" -D "$D" -w -l "$L" start >/dev/null 2>&1; then echo "$M: start FAILED: $(grep -E 'FATAL|PANIC|ERROR' "$L" | sed 's/^[^A-Z]*[0-9: .-]*[A-Z]* *\[[0-9]*\] //' | head -2 | tr '\n' '|')"; rm -rf "$D"; continue; fi
  echo "$M: show=$(q 'show wal_sync_method') fsync=$(q 'show fsync')"
  q "create table t (i int, s text)" >/dev/null
  n=0
  while [ $n -lt 40 ]; do q "insert into t select g, repeat('x', 200) from generate_series(1, 500) g" >/dev/null; n=$((n+1)); done
  echo "$M: after 40 commits rows=$(q 'select count(*) from t') switch=$(q "select pg_switch_wal() is not null")"
  q "insert into t select g, repeat('y', 3000) from generate_series(1, 3000) g" >/dev/null
  q "checkpoint" >/dev/null
  for N in $METHODS; do
    [ "$N" = "$M" ] && continue
    r=$(q "alter system set wal_sync_method = '$N'"; q "select pg_reload_conf()" >/dev/null; sleep 1; q "insert into t select g, 'm' from generate_series(1, 100) g"; q "show wal_sync_method")
    echo "$M: -> $N: $r"
  done
  q "alter system set wal_sync_method = '$M'" >/dev/null; q "select pg_reload_conf()" >/dev/null; sleep 1
  q "begin; insert into t values (-1, 'last'); commit" >/dev/null
  C1=$(q "select count(*), sum(length(s)) from t")
  echo "$M: back=$(q 'show wal_sync_method') before crash: $C1"
  "$B/pg_ctl" -D "$D" -w -m immediate stop >/dev/null 2>&1
  if ! "$B/pg_ctl" -D "$D" -w -l "$L" start >/dev/null 2>&1; then echo "$M: restart FAILED"; rm -rf "$D"; continue; fi
  C2=$(q "select count(*), sum(length(s)) from t")
  [ "$C1" = "$C2" ] && echo "$M: after crash recovery: same" || echo "$M: after crash recovery: DIFFERENT: $C2"
  echo "$M: redo lines=$(grep -c 'redo done\|redo starts' "$L") problems=$(grep -cE 'PANIC|FATAL|could not|TRAP' "$L")"
  grep -E 'PANIC|could not|TRAP' "$L" | sed 's/^[0-9: .A-Z-]*\[[0-9]*\] //' | sort | uniq -c | head -5
  "$B/pg_ctl" -D "$D" -w -m fast stop >/dev/null 2>&1
  rm -rf "$D" "$L"
done
echo done

#!/bin/sh
# pgbench on two installs, in turn and in alternating order.
#
#   PERF_A=<reference install> PERF_B=<this tree's install> \
#       port/perf/pgbench.sh [rounds] [seconds] [out.tsv]
#
# Scale 20, 4 clients, prepared statements.  Prints tps per run and the
# medians; B's tps relative to A's is the result (above 1 = B is faster).
set -eu
rounds=${1:-3}; secs=${2:-20}; out=${3:-/dev/null}
: "${PERF_A:?}" "${PERF_B:?}"
w=$(mktemp -d /tmp/rspb.XXXX)
trap 'for s in a b; do p=$PERF_A; [ $s = b ] && p=$PERF_B; "$p/bin/pg_ctl" -D "$w/$s/data" -m immediate stop >/dev/null 2>&1 || true; done; rm -rf "$w"' EXIT
prefix() { [ "$1" = a ] && echo "$PERF_A" || echo "$PERF_B"; }
port() { [ "$1" = a ] && echo 55461 || echo 55462; }
for s in a b; do
	p=$(prefix $s); d=$w/$s; mkdir -p "$d/s"
	"$p/bin/initdb" -D "$d/data" --auth trust --no-sync --no-instructions --encoding=UTF8 --locale=C >/dev/null 2>&1
	printf "listen_addresses = ''\nunix_socket_directories = '%s'\nport = %s\nshared_buffers = 512MB\nmax_wal_size = 4GB\n" "$d/s" "$(port $s)" >>"$d/data/postgresql.conf"
	"$p/bin/pg_ctl" -D "$d/data" -l "$d/server.log" -w start >/dev/null
	"$p/bin/pgbench" -h "$d/s" -p "$(port $s)" -i -s 20 postgres >/dev/null 2>&1
	"$p/bin/pg_ctl" -D "$d/data" -w stop >/dev/null
done
: >"$w/res.tsv"
for round in $(seq 1 "$rounds"); do
	for mode in select tpcb; do
		order="a b"; [ $((round % 2)) = 0 ] && order="b a"
		for s in $order; do
			p=$(prefix $s); d=$w/$s
			"$p/bin/pg_ctl" -D "$d/data" -l "$d/server.log" -w start >/dev/null
			flag=; [ $mode = select ] && flag=-S
			# pgbench is always A's, so the client is the same program
			tps=$("$PERF_A/bin/pgbench" -h "$d/s" -p "$(port $s)" -c 4 -j 4 -T "$secs" -M prepared $flag postgres 2>/dev/null |
				sed -n 's/^tps = \([0-9.]*\).*/\1/p')
			echo "$mode	$s	$round	$tps" | tee -a "$w/res.tsv"
			"$p/bin/pg_ctl" -D "$d/data" -w stop >/dev/null
		done
	done
done
cp "$w/res.tsv" "$out" 2>/dev/null || true
python3 - "$w/res.tsv" <<'PY'
import sys, statistics, collections
d = collections.defaultdict(list)
for l in open(sys.argv[1]):
    m, s, r, t = l.split()
    d[m, s].append(float(t))
for m in ("select", "tpcb"):
    a, b = statistics.median(d[m, "a"]), statistics.median(d[m, "b"])
    print(f"pgbench {m:7s} median tps  a {a:10.0f}  b {b:10.0f}  b/a {b / a:.4f}")
PY

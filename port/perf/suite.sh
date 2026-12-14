#!/bin/sh
# The wall-clock benchmarks of this directory, one after the other, B against A.
#
#   PERF_A=<reference install> PERF_B=<this tree's install> PERF_TPCH_DIR=<scratch directory> \
#       port/perf/suite.sh [--tpch-large] [--only sqlbench,pgbench,tpch,tpch-large] LABEL
#
# Steps, and what each writes into port/perf/results (or $PERF_OUT):
#
#   sqlbench     sqlbench.py, 2 passes of 2 rounds   sqlbench-LABEL.tsv        6 min
#   pgbench      pgbench.sh, 3 rounds of 15 s        pgbench-LABEL.tsv         4 min
#   tpch         tpch.py, scale factor 2, 3 rounds   tpch-LABEL.tsv            4 min
#   tpch-large   tpch.py, scale factor 30, 2 rounds  tpch-sf30-LABEL.tsv       hours
#
# In every step only one server is running at any time: A and B never
# share the machine, not even idle.
#
# The first three run by default.  tpch-large runs only when asked for,
# with --tpch-large (in addition to the others) or --only tpch-large: it is
# 30 GB of raw data, a database of about 49 GB, which is larger than the
# memory of the machine this work is done on, so the queries read the disk.
# It runs with shared_buffers = 4GB, and without the untimed first pass:
# at this size one server's pass pushes the other's pages out of the
# kernel's cache, so every pass starts cold whatever ran before it.
#
# The TPC-H data lives in $PERF_TPCH_DIR/sf<N>/template, one data directory
# per scale factor, loaded once with A and copied (cloned on APFS) for each
# server of each run.  A missing one is generated and loaded first: that
# needs a Python with the duckdb module ($PERF_PYTHON, default python3),
# and for scale factor 2 about 2 GB of CSV, 4 GB of database and 5
# minutes; for scale factor 30 about 33 GB of CSV (deleted once loaded)
# and 49 GB of database, and $PERF_TPCH_DIR must be on the volume that has
# that much free.  Scratch space for the large run (the two copies, and
# the queries' temporary files) is taken in $PERF_TPCH_DIR too.
#
# Other settings: PERF_TPCH_LARGE_SF (30), PERF_TPCH_LARGE_ROUNDS (2).
# Run it on an idle machine; the numbers are wall-clock times.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
steps="sqlbench pgbench tpch"
label=
while [ $# -gt 0 ]; do
	case $1 in
	--tpch-large) steps="$steps tpch-large" ;;
	--only) steps=$(echo "$2" | tr ',' ' '); shift ;;
	-*) echo "usage: suite.sh [--tpch-large] [--only STEP,...] LABEL" >&2; exit 2 ;;
	*) label=$1 ;;
	esac
	shift
done
[ -n "$label" ] || { echo "usage: suite.sh [--tpch-large] [--only STEP,...] LABEL" >&2; exit 2; }
: "${PERF_A:?}" "${PERF_B:?}"
out=${PERF_OUT:-$here/results}
py=${PERF_PYTHON:-python3}
large_sf=${PERF_TPCH_LARGE_SF:-30}

say() { echo "== $(date +%H:%M:%S) $*"; }

# template SF [prepare options]: the template data directory of a scale factor, made if missing
template() {
	sf=$1; shift
	: "${PERF_TPCH_DIR:?the TPC-H steps need PERF_TPCH_DIR}"
	t=$PERF_TPCH_DIR/sf$sf/template
	if [ ! -e "$t/tpch-sf" ]; then
		say "TPC-H scale factor $sf: generating and loading into $t" >&2
		mkdir -p "$PERF_TPCH_DIR/sf$sf"
		[ -e "$PERF_TPCH_DIR/sf$sf/csv/sf" ] || "$py" "$here/tpch.py" gen --sf "$sf" --data "$PERF_TPCH_DIR/sf$sf/csv" >&2
		python3 "$here/tpch.py" prepare --install "$PERF_A" --data "$PERF_TPCH_DIR/sf$sf/csv" --template "$t" "$@" >&2
	fi
	echo "$t"
}

for step in $steps; do
	case $step in
	sqlbench)
		say "sqlbench"
		python3 "$here/sqlbench.py" --a "$PERF_A" --b "$PERF_B" --in-turn --passes 2 --rounds 2 \
			--label "$label" --out "$out/sqlbench-$label.tsv"
		;;
	pgbench)
		say "pgbench"
		"$here/pgbench.sh" 3 15 "$out/pgbench-$label.tsv"
		;;
	tpch)
		t=$(template 2)
		say "TPC-H, scale factor 2"
		python3 "$here/tpch.py" run --a "$PERF_A" --b "$PERF_B" --template "$t" --rounds 3 \
			--label "$label" --out "$out/tpch-$label.tsv"
		;;
	tpch-large)
		t=$(template "$large_sf" --remove-data)
		say "TPC-H, scale factor $large_sf"
		python3 "$here/tpch.py" run --a "$PERF_A" --b "$PERF_B" --template "$t" \
			--rounds "${PERF_TPCH_LARGE_ROUNDS:-2}" --no-warmup --progress --shared-buffers 4GB --workdir "$PERF_TPCH_DIR" \
			--label "$label" --out "$out/tpch-sf$large_sf-$label.tsv"
		;;
	*) echo "suite.sh: no step called $step" >&2; exit 2 ;;
	esac
done
say "done"

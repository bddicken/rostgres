#!/bin/sh
# The wall-clock benchmarks of this directory, one after the other, B against A.
#
#   PERF_A=<reference install> PERF_B=<this tree's install> PERF_DATA_DIR=<scratch directory> \
#       port/perf/suite.sh [--only sqlbench,pgbench,tpch,tpcc] LABEL
#
# Steps, and what each writes into port/perf/results (or $PERF_OUT):
#
#   sqlbench     sqlbench.py, 2 passes of 2 rounds        sqlbench-LABEL.tsv     6 min
#   pgbench      pgbench.sh, 3 rounds of 15 s             pgbench-LABEL.tsv      4 min
#   tpch         tpch.py, scale factor 2, 3 rounds        tpch-LABEL.tsv         4 min
#   tpcc         tpcc.py, 30 warehouses, 3 rounds of 60 s tpcc-LABEL.tsv         9 min
#
# In every step only one server is running at any time: A and B never
# share the machine, not even idle.
#
# The data of TPC-H and TPC-C lives in $PERF_DATA_DIR, one template data
# directory each (sf2/template, 3.3 GB; tpcc30/template, 3.1 GB), loaded
# once with A and copied (cloned on APFS) for each server of each run.  A
# missing one is made first.  For TPC-H that needs a Python with the duckdb
# module ($PERF_PYTHON, default python3), 2 GB for the CSV files and 5
# minutes; for TPC-C one minute.
#
# Other settings: PERF_TPCH_SF (2), PERF_TPCC_WAREHOUSES (30).
# Run it on an idle machine; the numbers are wall-clock times.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
steps="sqlbench pgbench tpch tpcc"
label=
while [ $# -gt 0 ]; do
	case $1 in
	--only) steps=$(echo "$2" | tr ',' ' '); shift ;;
	-*) echo "usage: suite.sh [--only STEP,...] LABEL" >&2; exit 2 ;;
	*) label=$1 ;;
	esac
	shift
done
[ -n "$label" ] || { echo "usage: suite.sh [--only STEP,...] LABEL" >&2; exit 2; }
: "${PERF_A:?}" "${PERF_B:?}"
out=${PERF_OUT:-$here/results}
py=${PERF_PYTHON:-python3}
sf=${PERF_TPCH_SF:-2}
warehouses=${PERF_TPCC_WAREHOUSES:-30}
dir=${PERF_DATA_DIR:-${PERF_TPCH_DIR:-}}

say() { echo "== $(date +%H:%M:%S) $*"; }

need_dir() { [ -n "$dir" ] || { echo "suite.sh: the TPC-H and TPC-C steps need PERF_DATA_DIR" >&2; exit 2; }; }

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
		need_dir
		t=$dir/sf$sf/template
		if [ ! -e "$t/tpch-sf" ]; then
			say "TPC-H, scale factor $sf: generating and loading into $t"
			mkdir -p "$dir/sf$sf"
			[ -e "$dir/sf$sf/csv/sf" ] || "$py" "$here/tpch.py" gen --sf "$sf" --data "$dir/sf$sf/csv"
			python3 "$here/tpch.py" prepare --install "$PERF_A" --data "$dir/sf$sf/csv" --template "$t"
		fi
		say "TPC-H, scale factor $sf"
		python3 "$here/tpch.py" run --a "$PERF_A" --b "$PERF_B" --template "$t" --rounds 3 \
			--label "$label" --out "$out/tpch-$label.tsv"
		;;
	tpcc)
		need_dir
		t=$dir/tpcc$warehouses/template
		if [ ! -e "$t/tpcc-warehouses" ]; then
			say "TPC-C, $warehouses warehouses: loading into $t"
			mkdir -p "$dir/tpcc$warehouses"
			python3 "$here/tpcc.py" prepare --install "$PERF_A" --template "$t" --warehouses "$warehouses"
		fi
		say "TPC-C, $warehouses warehouses"
		python3 "$here/tpcc.py" run --a "$PERF_A" --b "$PERF_B" --template "$t" --rounds 3 --seconds 60 \
			--label "$label" --out "$out/tpcc-$label.tsv"
		;;
	*) echo "suite.sh: no step called $step" >&2; exit 2 ;;
	esac
done
say "done"

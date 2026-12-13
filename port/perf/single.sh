#!/bin/sh
# Run SQL in a single-user backend and report what the process cost: CPU
# instructions retired, cycles, peak memory and time.  Instructions retired
# hardly depend on what else the machine is doing, so this is the measure to
# use while other jobs are running.
#
#   port/perf/single.sh <install prefix> <data dir> <file.sql | "SQL"> [runs]
#
# The data directory is created and loaded with sqlbench.py's tables on
# first use (about 30 s) and reused afterwards; delete it to start again.
# Each line of the SQL is one statement.  macOS only (/usr/bin/time -l).
set -eu
p=$1; d=$2; sql=$3; runs=${4:-3}
here=$(cd "$(dirname "$0")" && pwd)
if [ ! -d "$d" ]; then
	"$p/bin/initdb" -D "$d" --auth trust --no-sync --no-instructions --encoding=UTF8 --locale=C >/dev/null
	python3 - "$here" "$d" >>"$d/postgresql.conf" <<'PY'
import sys
sys.path.insert(0, sys.argv[1])
import sqlbench
print(sqlbench.SETTINGS)
PY
	python3 - "$here" "$d" >"$d/setup.sql" <<'PY'
import sys, re
sys.path.insert(0, sys.argv[1])
import sqlbench
for name, sql in sqlbench.SETUP:
    for stmt in sql.split(";"):
        stmt = re.sub(r"\s+", " ", stmt).strip()
        if stmt:
            print(stmt.replace("@TMP@", sys.argv[2]))
PY
	"$p/bin/postgres" --single -D "$d" postgres <"$d/setup.sql" >/dev/null
fi
if [ -f "$sql" ]; then f=$sql; else f=$d/stmt.sql; printf '%s\n' "$sql" >"$f"; fi
i=0
while [ $i -lt "$runs" ]; do
	i=$((i + 1))
	/usr/bin/time -l "$p/bin/postgres" --single -D "$d" postgres <"$f" 2>&1 >/dev/null |
		awk '/ real /{t=$1} /instructions retired/{n=$1} /cycles elapsed/{c=$1} /maximum resident/{m=$1}
		     END{printf "instructions %15d  cycles %15d  real %7.2fs  maxrss %6.0f MB\n", n, c, t, m/1048576}'
done

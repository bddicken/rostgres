#!/usr/bin/env python3
"""Time a fixed set of SQL workloads on two installs, one statement at a time.

    port/perf/sqlbench.py [--a DIR] [--b DIR] [--rounds N] [--only REGEX]
                          [--out FILE.tsv] [--label TEXT]
                          [--in-turn [--passes N]]

A is the reference (pristine 19.0 built without cassert), B is this tree
built without cassert.  Each side gets its own fresh cluster with the same
settings and the same data.  Every workload is run --rounds times on each
side, the two sides in turn and in alternating order, never at the same
time.  What is reported is the median of the server-side statement time
(psql's \\timing), and B's time relative to A's.

By default both servers are up for the whole run and only one of them is
executing a statement.  With --in-turn only one server exists at any
time: a pass creates a cluster for one side, runs the setup and every
workload on it (once untimed, then --rounds times), stops and removes it,
and does the same for the other side; --passes passes (default 2)
alternate which side goes first, and the median is over all of a side's
timed runs.

The defaults for --a and --b come from PERF_A and PERF_B in the
environment (port/perf/README.md).
"""
import argparse, math, os, re, shutil, statistics, subprocess, sys, tempfile, time

SETTINGS = """
listen_addresses = ''
shared_buffers = 1GB
work_mem = 512MB
maintenance_work_mem = 1GB
max_wal_size = 16GB
checkpoint_timeout = 1h
synchronous_commit = off
autovacuum = off
max_parallel_workers_per_gather = 0
max_parallel_maintenance_workers = 0
"""

# The data.  Each statement is timed as a workload of its own ("load ...").
SETUP = [
    ("load t (2M rows, insert..select)", """
        CREATE TABLE t (id int, a int, b bigint, c text, d numeric(12,2),
                        e timestamptz, f double precision);
        INSERT INTO t SELECT g, g % 1000, g * 7::bigint, md5(g::text),
               (g % 100000) / 100.0,
               '2020-01-01 00:00:00+00'::timestamptz + g * interval '1 second',
               g * 1.5
        FROM generate_series(1, 2000000) g"""),
    ("load t primary key", "ALTER TABLE t ADD PRIMARY KEY (id)"),
    ("load u (1M rows)", """
        CREATE TABLE u (id int PRIMARY KEY, t_id int, v text);
        INSERT INTO u SELECT g, (g::bigint * 7919) % 2000000 + 1, repeat('x', g % 50)
        FROM generate_series(1, 1000000) g"""),
    ("load j (300k jsonb)", """
        CREATE TABLE j (id int, doc jsonb);
        INSERT INTO j SELECT g, jsonb_build_object('k', g % 10, 'a',
               jsonb_build_object('b', g, 'c', md5(g::text)), 'tags',
               jsonb_build_array(g % 7, 'x' || (g % 13), g * 1.25), 's', repeat('ab', g % 20))
        FROM generate_series(1, 300000) g"""),
    ("load m (500k multibyte text)", """
        CREATE TABLE m (id int, s text);
        INSERT INTO m SELECT g, md5(g::text) || 'äöü€ß' || substr(md5((g * 3)::text), 1, 10)
               || '日本語テキスト' || (g % 1000)
        FROM generate_series(1, 500000) g"""),
    ("load w (300k text-heavy rows)", """
        CREATE TABLE w (id int, a text, b text, c text, d varchar(200));
        INSERT INTO w SELECT g, repeat(md5(g::text), 1 + g % 4),
               'line ' || g || E'\\n' || E'tab\\there, comma, "quoted" \\\\ back\\r' || repeat('x', g % 40),
               CASE WHEN g % 10 = 0 THEN NULL ELSE 'naïve café ' || (g % 977) || ' 日本語' END,
               substr(md5(g::text) || md5((g + 1)::text), 1, g % 60)
        FROM generate_series(1, 300000) g"""),
    ("vacuum analyze", "VACUUM ANALYZE"),
    ("copy t to file", "COPY t TO '@TMP@/t.copy'"),
    ("copy to more files", "COPY t TO '@TMP@/t.csv' (FORMAT csv); "
                           "COPY w TO '@TMP@/w.copy'; COPY w TO '@TMP@/w.csv' (FORMAT csv)"),
    ("checkpoint", "CHECKPOINT"),
]

WORKLOADS = [
    ("seqscan filter count", "SELECT count(*) FROM t WHERE a < 500 AND f > 100"),
    ("aggregate sum/avg/min/max", "SELECT sum(b), avg(f), min(e), max(d) FROM t"),
    ("hash aggregate int key", "SELECT a, count(*), sum(d) FROM t GROUP BY a"),
    ("hash aggregate text key", "SELECT substr(c, 1, 3), count(*) FROM t GROUP BY 1"),
    ("hash join 1M x 2M", "SELECT count(*), sum(t.b) FROM t JOIN u ON u.t_id = t.id"),
    ("merge join", "SET enable_hashjoin = off; SET enable_nestloop = off; "
                   "SELECT count(*) FROM t JOIN u ON u.id = t.id"),
    ("nested loop index scan", "SET enable_hashjoin = off; SET enable_mergejoin = off; "
                               "SELECT sum(t.b) FROM u JOIN t ON t.id = u.t_id WHERE u.id <= 300000"),
    ("index only scan range", "SELECT count(*) FROM t WHERE id BETWEEN 1000 AND 1500000"),
    ("sort ints", "SELECT b FROM t ORDER BY a, b DESC OFFSET 1999999"),
    ("sort text", "SELECT c FROM t ORDER BY c OFFSET 1999999"),
    ("sort top-N", "SELECT id, c FROM t ORDER BY a DESC, f LIMIT 1000"),
    ("sort wide rows", "SELECT * FROM w ORDER BY c, id OFFSET 299999"),
    ("window row_number", "SELECT sum(r) FROM (SELECT row_number() OVER (PARTITION BY a ORDER BY b) r FROM t) s"),
    ("numeric arithmetic", "SELECT sum(d * 1.07 + d / 3) FROM t"),
    ("timestamp/date functions", "SELECT count(*) FROM t WHERE extract(dow FROM e) = 3 AND date_trunc('hour', e) < now()"),
    ("text LIKE", "SELECT count(*) FROM t WHERE c LIKE '%abc%'"),
    ("text regex", "SELECT count(*) FROM t WHERE c ~ 'a[0-9]+b'"),
    # more pattern shapes for the regex engine (added for the regex work)
    ("regex anchored alternation", "SELECT count(*) FROM t WHERE c ~ '^[0-9a-f]{4}(ab|cd)[0-9]+'"),
    ("regex literal prefix", "SELECT count(*) FROM t WHERE c ~ '^ab[0-9]'"),
    ("regex literal", "SELECT count(*) FROM t WHERE c ~ 'abc'"),
    ("regex unanchored alternation", "SELECT count(*) FROM t WHERE c ~ '(abc|bcd|cde|def|9a9)'"),
    ("regex case-insensitive", "SELECT count(*) FROM t WHERE c ~* 'AB[0-9]C'"),
    ("regex back-reference", "SELECT count(*) FROM t WHERE id <= 500000 AND c ~ '([a-f])\\1[0-9]'"),
    ("regex lookahead", "SELECT count(*) FROM t WHERE id <= 500000 AND c ~ '[0-9](?=[a-f]{3})'"),
    ("regex multibyte", "SELECT count(*) FROM m WHERE s ~ '€ß[0-9a-f]+日'"),
    ("regexp_replace group", "SELECT sum(length(regexp_replace(c, '([0-9])([a-f])', '\\2\\1', 'g'))) FROM t WHERE id <= 500000"),
    ("regex substring from", "SELECT count(substring(c from '[0-9]+[a-f]')) FROM t"),
    ("regexp_match groups", "SELECT count(regexp_match(c, '([a-f]+)([0-9]+)')) FROM t WHERE id <= 1000000"),
    ("text upper/concat/length", "SELECT sum(length(upper(c) || c)) FROM t"),
    ("int to text and back", "SELECT sum((id::text || '0')::bigint) FROM t"),
    ("jsonb extract", "SELECT sum((doc->'a'->>'b')::int) FROM j"),
    ("jsonb containment", "SELECT count(*) FROM j WHERE doc @> '{\"k\": 5}'"),
    ("jsonb out and parse", "SELECT count(doc::text::jsonb) FROM j"),
    ("generate_series expr", "SELECT sum(g * 2 + 1) FROM generate_series(1, 5000000) g"),
    ("case/coalesce expr", "SELECT sum(CASE WHEN a % 3 = 0 THEN b WHEN a % 3 = 1 THEN -b ELSE coalesce(nullif(a, 5), 0) END) FROM t"),
    ("subplan hashed IN", "SELECT count(*) FROM t WHERE a IN (SELECT t_id % 700 FROM u)"),
    ("distinct", "SELECT count(*) FROM (SELECT DISTINCT a, b % 10 FROM t) s"),
    ("copy out", "COPY t TO '/dev/null'"),
    ("copy out csv", "COPY t TO '/dev/null' (FORMAT csv)"),
    ("copy in", "BEGIN; CREATE TEMP TABLE t2 (LIKE t); COPY t2 FROM '@TMP@/t.copy'; ROLLBACK"),
    ("copy out narrow ints", "COPY t (id, a, b) TO '/dev/null'"),
    ("copy out text-heavy", "COPY w TO '/dev/null'"),
    ("copy out csv text-heavy", "COPY w TO '/dev/null' (FORMAT csv)"),
    ("copy in csv", "BEGIN; CREATE TEMP TABLE t2 (LIKE t); COPY t2 FROM '@TMP@/t.csv' (FORMAT csv); ROLLBACK"),
    ("copy in text-heavy", "BEGIN; CREATE TEMP TABLE w2 (LIKE w); COPY w2 FROM '@TMP@/w.copy'; ROLLBACK"),
    ("copy in csv text-heavy", "BEGIN; CREATE TEMP TABLE w2 (LIKE w); COPY w2 FROM '@TMP@/w.csv' (FORMAT csv); ROLLBACK"),
    ("insert select with index", "BEGIN; CREATE TEMP TABLE t3 (id int PRIMARY KEY, c text); "
                                 "INSERT INTO t3 SELECT id, c FROM t WHERE id <= 500000; ROLLBACK"),
    ("create index int", "BEGIN; CREATE INDEX ON t (b); ROLLBACK"),
    ("create index text", "BEGIN; CREATE INDEX ON t (c); ROLLBACK"),
    ("update 10%", "BEGIN; UPDATE t SET b = b + 1 WHERE a < 100; ROLLBACK"),
    ("delete 10%", "BEGIN; DELETE FROM t WHERE a >= 900; ROLLBACK"),
    ("plpgsql loop", "DO $$ DECLARE s bigint := 0; i int; BEGIN FOR i IN 1..3000000 LOOP "
                     "s := s + i % 7; IF s > 1000000000 THEN s := 0; END IF; END LOOP; END $$"),
    ("sql function calls", "CREATE FUNCTION pg_temp.f(x int) RETURNS int LANGUAGE plpgsql IMMUTABLE AS "
                           "'BEGIN RETURN x * 2 + 1; END'; SELECT sum(pg_temp.f(a)) FROM t WHERE id <= 1000000"),
    ("recursive cte", "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 1000000) SELECT sum(n) FROM r"),
    ("array ops", "SELECT sum(array_length(string_to_array(c, 'a'), 1)) FROM t WHERE id <= 1000000"),
    ("text length", "SELECT sum(length(c)) FROM t"),
    ("text lower", "SELECT count(lower(c)) FROM t"),
    ("text ILIKE", "SELECT count(*) FROM t WHERE c ILIKE '%ABC%'"),
    ("text LIKE prefix", "SELECT count(*) FROM t WHERE c LIKE 'ab%'"),
    ("text position/replace", "SELECT sum(position('ab' in c)), count(replace(c, 'a', 'xy')) FROM t"),
    ("text substr middle", "SELECT count(substr(c, 10, 8)) FROM t"),
    ("text split_part", "SELECT count(split_part(c, 'b', 2)) FROM t"),
    ("text lpad/reverse/left", "SELECT count(lpad(c, 40, '*')), count(reverse(c)), sum(length(left(c, -3))) FROM t"),
    ("multibyte length/substr", "SELECT sum(length(s)), count(substr(s, 30, 10)) FROM m"),
    ("multibyte LIKE", "SELECT count(*) FROM m WHERE s LIKE '%ü€%'"),
    ("multibyte upper/position", "SELECT sum(length(upper(s))), sum(position('語' in s)) FROM m"),
    ("numeric add/sub", "SELECT sum(d + 1.5 - d) FROM t"),
    ("numeric mul", "SELECT sum(d * 1.07) FROM t"),
    ("numeric div", "SELECT sum(d / 3) FROM t"),
    ("numeric round", "SELECT sum(round(d, 1)) FROM t"),
    ("numeric sum/avg", "SELECT sum(d), avg(d) FROM t"),
    ("numeric max", "SELECT max(d), min(d) FROM t"),
    ("numeric compare filter", "SELECT count(*) FROM t WHERE d > 500.5"),
    ("numeric to text", "SELECT count(d::text) FROM t"),
    ("text to numeric", "SELECT sum(c2::numeric) FROM (SELECT (id % 100000)::text || '.25' c2 FROM t) s"),
    ("numeric large values", "SELECT sum(x * 1.0000001 + x / 7) FROM (SELECT d * 1e40 + 123456789.123456789 x FROM t WHERE id <= 500000) s"),
    ("numeric mixed int", "SELECT sum(a * d + b) FROM t"),
]

# Whole psql scripts, timed by the clock: many short statements, where the
# parser, the planner, the catalog caches and the protocol are the cost.
def small_statements():
    out = []
    for i in range(1, 12001):
        k = i % 6
        if k == 0:
            out.append(f"SELECT a, b FROM t WHERE id = {i * 13} AND a > {i % 50} ORDER BY b LIMIT 3;")
        elif k == 1:
            out.append(f"SELECT u.v, t.c FROM u JOIN t ON t.id = u.t_id WHERE u.id = {i * 7};")
        elif k == 2:
            out.append(f"SELECT count(*), max(d) FROM t WHERE id BETWEEN {i} AND {i + 20} AND c <> 'x{i}';")
        elif k == 3:
            out.append(f"SELECT {i} + 1 AS x, 'v{i}'::text || 'w', now() > '2020-01-01', ARRAY[{i},2,3];")
        elif k == 4:
            out.append(f"SELECT id, CASE WHEN a > {i % 900} THEN 'hi' ELSE 'lo' END FROM t WHERE id IN ({i}, {i+1}, {i+2}) ORDER BY 1;")
        else:
            out.append(f"WITH x AS (SELECT * FROM u WHERE id < {i % 100 + 5}) SELECT count(*) FROM x, (VALUES (1),(2)) v(n) WHERE x.id > n;")
    return "\n".join(out) + "\n"

def catalog_statements():
    out = []
    for i in range(400):
        out.append("SELECT c.relname, a.attname, format_type(a.atttypid, a.atttypmod) FROM pg_class c "
                   "JOIN pg_attribute a ON a.attrelid = c.oid JOIN pg_namespace n ON n.oid = c.relnamespace "
                   f"WHERE n.nspname = 'pg_catalog' AND a.attnum > 0 AND c.relname LIKE 'pg_{chr(97 + i % 26)}%' ORDER BY 1, a.attnum;")
        out.append(f"CREATE TEMP TABLE tmp_{i} (a int PRIMARY KEY, b text, c numeric DEFAULT 0); "
                   f"INSERT INTO tmp_{i} VALUES (1, 'x'), (2, 'y'); ALTER TABLE tmp_{i} ADD COLUMN d int; DROP TABLE tmp_{i};")
    return "\n".join(out) + "\n"

SCRIPTS = [
    ("script: 12k short selects", small_statements),
    ("script: catalog queries and DDL", catalog_statements),
]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--a", default=os.environ.get("PERF_A"))
    ap.add_argument("--b", default=os.environ.get("PERF_B"))
    ap.add_argument("--rounds", type=int, default=5)
    ap.add_argument("--only", default=None)
    ap.add_argument("--out", default=None)
    ap.add_argument("--label", default="")
    ap.add_argument("--in-turn", action="store_true",
                    help="only one server exists at any time: a pass runs everything on one side, then on the other")
    ap.add_argument("--passes", type=int, default=2, help="with --in-turn: passes, alternating which side goes first")
    args = ap.parse_args()
    if not args.a or not args.b:
        sys.exit("give --a and --b, or set PERF_A and PERF_B")
    only = re.compile(args.only) if args.only else None
    sides = {"a": args.a, "b": args.b}
    tmp = tempfile.mkdtemp(prefix="rsqb.", dir="/tmp")
    port = {"a": 55471, "b": 55472}
    env = dict(os.environ, PGOPTIONS="", LC_ALL="C")

    def psql(side, sql=None, file=None):
        cmd = [f"{sides['a']}/bin/psql", "-X", "-q", "-v", "ON_ERROR_STOP=1", "-h", f"{tmp}/{side}/s",
               "-p", str(port[side]), "-d", "postgres", "-o", "/dev/null"]
        if file:
            cmd += ["-f", file]
            t0 = time.time()
            subprocess.run(cmd, check=True, env=env, stdout=subprocess.DEVNULL)
            return (time.time() - t0) * 1000
        cmd += ["-c", "\\timing on", "-c", sql.replace("@TMP@", f"{tmp}/{side}")]
        r = subprocess.run(cmd, check=True, env=env, capture_output=True, text=True)
        ms = [float(m) for m in re.findall(r"^Time: ([0-9.]+) ms", r.stdout, re.M)]
        if not ms:
            sys.exit(f"no timing for {sql!r}: {r.stdout} {r.stderr}")
        return sum(ms)

    def create(side):
        prefix = sides[side]
        d = f"{tmp}/{side}"
        os.makedirs(f"{d}/s")
        subprocess.run([f"{prefix}/bin/initdb", "-D", f"{d}/data", "--auth", "trust", "--no-sync",
                        "--no-instructions", "--encoding=UTF8", "--locale=C"],
                       check=True, stdout=subprocess.DEVNULL, env=env)
        with open(f"{d}/data/postgresql.conf", "a") as f:
            f.write(SETTINGS + f"unix_socket_directories = '{d}/s'\nport = {port[side]}\n")
        subprocess.run([f"{prefix}/bin/pg_ctl", "-D", f"{d}/data", "-l", f"{d}/log", "-w", "start"],
                       check=True, stdout=subprocess.DEVNULL, env=env)

    def destroy(side):
        subprocess.run([f"{sides[side]}/bin/pg_ctl", "-D", f"{tmp}/{side}/data", "-m", "fast", "-w", "stop"],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env)
        shutil.rmtree(f"{tmp}/{side}", ignore_errors=True)

    results = []  # (name, [a times], [b times])
    try:
        scripts = {}
        for name, gen in SCRIPTS:
            path = f"{tmp}/{re.sub(r'[^a-z0-9]+', '_', name)}.sql"
            with open(path, "w") as f:
                f.write(gen())
            scripts[name] = path
        todo = [(n, s, None) for n, s in WORKLOADS] + [(n, None, scripts[n]) for n, _ in SCRIPTS]
        if args.in_turn:
            # One server at a time.  A pass is, for one side and then the
            # other: a new data directory, the setup, every workload
            # (one untimed run, then --rounds timed ones), server stopped
            # and data directory removed.  Passes alternate the order.
            setup = {n: {"a": [], "b": []} for n, _ in SETUP}
            timed = {n: {"a": [], "b": []} for n, _, _ in todo if not only or only.search(n)}
            for p in range(args.passes):
                for side in ("ab" if p % 2 == 0 else "ba"):
                    create(side)
                    try:
                        for name, sql in SETUP:
                            setup[name][side].append(psql(side, sql))
                        for name, sql, path in todo:
                            if name not in timed:
                                continue
                            for i in range(args.rounds + 1):
                                ms = psql(side, sql, path)
                                if i > 0:
                                    timed[name][side].append(ms)
                    finally:
                        destroy(side)
                    print(f"pass {p + 1}, side {side} done", file=sys.stderr, flush=True)
            for name, t in setup.items():
                ta, tb = statistics.median(t["a"]), statistics.median(t["b"])
                results.append((name, [ta], [tb]))
                print(f"{name:36s} a {ta:9.1f}  b {tb:9.1f}", flush=True)
            for name, t in timed.items():
                # at least two entries each, which is what marks a timed workload below
                ta, tb = t["a"] * (1 + (len(t["a"]) == 1)), t["b"] * (1 + (len(t["b"]) == 1))
                results.append((name, ta, tb))
                ma, mb = statistics.median(ta), statistics.median(tb)
                print(f"{name:36s} a {ma:9.1f}  b {mb:9.1f}  b/a {mb / ma:6.3f}", flush=True)
            todo = []
        else:
            for side in sides:
                create(side)
            for name, sql in SETUP:
                ta = psql("a", sql)
                tb = psql("b", sql)
                results.append((name, [ta], [tb]))
                print(f"{name:36s} a {ta:9.1f}  b {tb:9.1f}", flush=True)
        for name, sql, path in todo:
            if only and not only.search(name):
                continue
            ta, tb = [], []
            for i in range(args.rounds + 1):
                order = ("a", "b") if i % 2 == 0 else ("b", "a")
                for side in order:
                    ms = psql(side, sql, path)
                    if i == 0:
                        continue  # warm-up round
                    (ta if side == "a" else tb).append(ms)
            results.append((name, ta, tb))
            ma, mb = statistics.median(ta), statistics.median(tb)
            print(f"{name:36s} a {ma:9.1f}  b {mb:9.1f}  b/a {mb / ma:6.3f}", flush=True)
    finally:
        for side, prefix in sides.items():
            subprocess.run([f"{prefix}/bin/pg_ctl", "-D", f"{tmp}/{side}/data", "-m", "fast", "-w", "stop"],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env)
        shutil.rmtree(tmp, ignore_errors=True)

    ratios = [statistics.median(b) / statistics.median(a) for n, a, b in results if len(a) > 1]
    if ratios:
        gm = math.exp(sum(math.log(r) for r in ratios) / len(ratios))
        print(f"\ngeometric mean of b/a over {len(ratios)} workloads: {gm:.4f}")
    if args.out:
        with open(args.out, "w") as f:
            f.write(f"# {args.label}\nworkload\ta_ms\tb_ms\tb_over_a\ta_runs\tb_runs\n")
            for n, a, b in results:
                ma, mb = statistics.median(a), statistics.median(b)
                f.write(f"{n}\t{ma:.1f}\t{mb:.1f}\t{mb / ma:.4f}\t{','.join(f'{x:.1f}' for x in a)}\t{','.join(f'{x:.1f}' for x in b)}\n")


if __name__ == "__main__":
    main()

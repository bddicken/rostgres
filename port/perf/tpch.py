#!/usr/bin/env python3
"""TPC-H on two installs: the 22 queries, timed by the clock, B against A.

    port/perf/tpch.py gen     --sf 2 --data DIR
    port/perf/tpch.py prepare --install A --data DIR --template TDIR
    port/perf/tpch.py run     --a A --b B --template TDIR [--rounds 3]
                              [--out FILE.tsv] [--label L] [--workers N]
                              [--shared-buffers 1GB] [--only 1,6,14]
    port/perf/tpch.py icount  --template TDIR [--only 1,6,14] [--out FILE.tsv]
                              LABEL=INSTALL ...

gen      writes the eight tables as CSV with DuckDB's port of dbgen
         (`pip install duckdb`; run this step with that Python).  It also
         rewrites tpch/qNN.sql from DuckDB's copy of the 22 queries with the
         specification's validation parameters, when --queries is given.
prepare  builds a data directory with install A: schema, COPY, primary keys
         and three foreign-key indexes, VACUUM (FREEZE, ANALYZE), CHECKPOINT.
         It is never written afterwards.
run      gives each side its own copy of the template (a clone on APFS), so
         both have the very same pages and the very same statistics, and
         therefore the same plans.  One server runs at a time.  Each side
         first runs all queries once untimed, then the rounds alternate
         which side goes first.  Prints the median per query, B/A, the
         geometric mean of B/A and the ratio of the summed medians, and
         says whether both sides returned the same rows.
icount   instructions retired by each query in a single-user backend (so no
         parallel workers), on any number of installs, the first being the
         reference.  Hardly moved by what else the machine does, so this is
         the comparison to run while other jobs compile.  macOS only.

The point of the default sizes: scale factor 2 is about 5 GB of tables and
indexes, against shared_buffers = 1GB, so the buffer pool turns over all
the time and the queries read through the kernel's page cache; on a machine
whose memory holds the whole database that is not disk I/O, and on one that
does not, it is.  Queries run with up to --workers parallel workers per
Gather (default 2, PostgreSQL's default).

This is not an audited TPC-H result: no refresh functions, no throughput
test, one query stream, and the timings are of single queries.
"""
import argparse, hashlib, math, os, re, shutil, statistics, subprocess, sys, tempfile, time

HERE = os.path.dirname(os.path.abspath(__file__))
QDIR = os.path.join(HERE, "tpch")
TABLES = ["region", "nation", "supplier", "customer", "part", "partsupp", "orders", "lineitem"]

SCHEMA = """
CREATE TABLE region (r_regionkey integer NOT NULL, r_name char(25) NOT NULL, r_comment varchar(152));
CREATE TABLE nation (n_nationkey integer NOT NULL, n_name char(25) NOT NULL, n_regionkey integer NOT NULL,
    n_comment varchar(152));
CREATE TABLE supplier (s_suppkey integer NOT NULL, s_name char(25) NOT NULL, s_address varchar(40) NOT NULL,
    s_nationkey integer NOT NULL, s_phone char(15) NOT NULL, s_acctbal numeric(15,2) NOT NULL,
    s_comment varchar(101) NOT NULL);
CREATE TABLE customer (c_custkey integer NOT NULL, c_name varchar(25) NOT NULL, c_address varchar(40) NOT NULL,
    c_nationkey integer NOT NULL, c_phone char(15) NOT NULL, c_acctbal numeric(15,2) NOT NULL,
    c_mktsegment char(10) NOT NULL, c_comment varchar(117) NOT NULL);
CREATE TABLE part (p_partkey integer NOT NULL, p_name varchar(55) NOT NULL, p_mfgr char(25) NOT NULL,
    p_brand char(10) NOT NULL, p_type varchar(25) NOT NULL, p_size integer NOT NULL, p_container char(10) NOT NULL,
    p_retailprice numeric(15,2) NOT NULL, p_comment varchar(23) NOT NULL);
CREATE TABLE partsupp (ps_partkey integer NOT NULL, ps_suppkey integer NOT NULL, ps_availqty integer NOT NULL,
    ps_supplycost numeric(15,2) NOT NULL, ps_comment varchar(199) NOT NULL);
CREATE TABLE orders (o_orderkey bigint NOT NULL, o_custkey integer NOT NULL, o_orderstatus char(1) NOT NULL,
    o_totalprice numeric(15,2) NOT NULL, o_orderdate date NOT NULL, o_orderpriority char(15) NOT NULL,
    o_clerk char(15) NOT NULL, o_shippriority integer NOT NULL, o_comment varchar(79) NOT NULL);
CREATE TABLE lineitem (l_orderkey bigint NOT NULL, l_partkey integer NOT NULL, l_suppkey integer NOT NULL,
    l_linenumber integer NOT NULL, l_quantity numeric(15,2) NOT NULL, l_extendedprice numeric(15,2) NOT NULL,
    l_discount numeric(15,2) NOT NULL, l_tax numeric(15,2) NOT NULL, l_returnflag char(1) NOT NULL,
    l_linestatus char(1) NOT NULL, l_shipdate date NOT NULL, l_commitdate date NOT NULL,
    l_receiptdate date NOT NULL, l_shipinstruct char(25) NOT NULL, l_shipmode char(10) NOT NULL,
    l_comment varchar(44) NOT NULL);
"""

INDEXES = """
ALTER TABLE region ADD PRIMARY KEY (r_regionkey);
ALTER TABLE nation ADD PRIMARY KEY (n_nationkey);
ALTER TABLE supplier ADD PRIMARY KEY (s_suppkey);
ALTER TABLE customer ADD PRIMARY KEY (c_custkey);
ALTER TABLE part ADD PRIMARY KEY (p_partkey);
ALTER TABLE partsupp ADD PRIMARY KEY (ps_partkey, ps_suppkey);
ALTER TABLE orders ADD PRIMARY KEY (o_orderkey);
ALTER TABLE lineitem ADD PRIMARY KEY (l_orderkey, l_linenumber);
CREATE INDEX orders_custkey ON orders (o_custkey);
CREATE INDEX lineitem_part_supp ON lineitem (l_partkey, l_suppkey);
CREATE INDEX partsupp_suppkey ON partsupp (ps_suppkey);
"""

SETTINGS = """
listen_addresses = ''
shared_buffers = {shared_buffers}
work_mem = 64MB
maintenance_work_mem = 1GB
max_wal_size = 32GB
checkpoint_timeout = 1h
synchronous_commit = off
autovacuum = off
jit = off
max_parallel_workers_per_gather = {workers}
"""


def gen(args):
    import duckdb  # only this step needs it

    os.makedirs(args.data, exist_ok=True)
    con = duckdb.connect()
    con.execute("INSTALL tpch; LOAD tpch")
    con.execute(f"CALL dbgen(sf={args.sf})")
    for t in TABLES:
        con.execute(f"COPY {t} TO '{args.data}/{t}.csv' (FORMAT CSV, HEADER false)")
        n = con.execute(f"SELECT count(*) FROM {t}").fetchone()[0]
        print(f"{t:9s} {n:10d} rows")
    with open(os.path.join(args.data, "sf"), "w") as f:
        f.write(str(args.sf) + "\n")
    if args.queries:
        os.makedirs(QDIR, exist_ok=True)
        for nr, text in con.execute("SELECT query_nr, query FROM tpch_queries() ORDER BY 1").fetchall():
            with open(os.path.join(QDIR, f"q{nr:02d}.sql"), "w") as f:
                f.write(text.rstrip().rstrip(";") + ";\n")


def pg(prefix, tool, *a, **kw):
    return subprocess.run([os.path.join(prefix, "bin", tool), *a], **kw)


def start(prefix, data, sock, port, conf):
    with open(os.path.join(data, "postgresql.auto.conf"), "w") as f:
        f.write(conf + f"unix_socket_directories = '{sock}'\nport = {port}\n")
    pg(prefix, "pg_ctl", "-D", data, "-l", os.path.join(sock, "log"), "-w", "-t", "600", "start",
       check=True, stdout=subprocess.DEVNULL)


def stop(prefix, data):
    pg(prefix, "pg_ctl", "-D", data, "-w", "-t", "600", "-m", "fast", "stop", stdout=subprocess.DEVNULL)


def psql(prefix, sock, port, *a, **kw):
    return pg(prefix, "psql", "-X", "-q", "-h", sock, "-p", str(port), "-d", "postgres",
              "-v", "ON_ERROR_STOP=1", *a, **kw)


def prepare(args):
    data = os.path.abspath(args.template)
    if os.path.exists(data):
        sys.exit(f"{data} exists: remove it to prepare again")
    sock = tempfile.mkdtemp(prefix="rstp.", dir="/tmp")
    pg(args.install, "initdb", "-D", data, "--auth", "trust", "--no-sync", "--no-instructions",
       "--encoding=UTF8", "--locale=C", check=True, stdout=subprocess.DEVNULL)
    conf = SETTINGS.format(shared_buffers="2GB", workers=0) + "fsync = off\n"
    start(args.install, data, sock, 55471, conf)
    try:
        psql(args.install, sock, 55471, "-c", SCHEMA, check=True)
        for t in TABLES:
            t0 = time.time()
            psql(args.install, sock, 55471, "-c",
                 f"COPY {t} FROM '{os.path.abspath(args.data)}/{t}.csv' (FORMAT csv)", check=True)
            print(f"load {t:9s} {time.time() - t0:7.1f} s", flush=True)
        t0 = time.time()
        psql(args.install, sock, 55471, "-c", INDEXES, check=True)
        print(f"indexes        {time.time() - t0:7.1f} s", flush=True)
        t0 = time.time()
        psql(args.install, sock, 55471, "-c", "VACUUM (FREEZE, ANALYZE)", check=True)
        psql(args.install, sock, 55471, "-c", "CHECKPOINT", check=True)
        print(f"vacuum analyze {time.time() - t0:7.1f} s", flush=True)
        size = psql(args.install, sock, 55471, "-A", "-t", "-c",
                    "SELECT pg_size_pretty(pg_database_size('postgres')), pg_database_size('postgres')",
                    check=True, stdout=subprocess.PIPE).stdout.decode().strip()
        print("database size", size)
        with open(os.path.join(data, "tpch-size"), "w") as f:
            f.write(size + "\n")
    finally:
        stop(args.install, data)
        shutil.rmtree(sock, ignore_errors=True)
    os.remove(os.path.join(data, "postgresql.auto.conf"))
    shutil.copy(os.path.join(os.path.abspath(args.data), "sf"), os.path.join(data, "tpch-sf"))


def clone(src, dst):
    # APFS: a clone, instant and sharing blocks; elsewhere a copy
    if subprocess.run(["cp", "-c", "-R", src, dst], stderr=subprocess.DEVNULL).returncode != 0:
        shutil.rmtree(dst, ignore_errors=True)
        subprocess.run(["cp", "-R", src, dst], check=True)


def chosen(args):
    queries = sorted(f for f in os.listdir(QDIR) if re.fullmatch(r"q\d\d\.sql", f))
    if args.only:
        want = {int(x) for x in args.only.split(",")}
        queries = [q for q in queries if int(q[1:3]) in want]
    return queries


def icount(args):
    queries = chosen(args)
    labels = [a.split("=", 1) for a in args.installs]
    work = tempfile.mkdtemp(prefix="rstp.", dir=args.workdir)
    conf = SETTINGS.format(shared_buffers=args.shared_buffers, workers=0)
    res = {}

    def single(prefix, data, text):
        p = subprocess.run(["/usr/bin/time", "-l", os.path.join(prefix, "bin", "postgres"), "--single",
                            "-D", data, "postgres"],
                           input=text.encode(), stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        err = p.stderr.decode(errors="replace")
        ins = re.search(r"(\d+)\s+instructions retired", err)
        if p.returncode != 0 or not ins:
            sys.exit(f"backend failed in {data}:\n{err[-2000:]}")
        return int(ins.group(1))

    try:
        for label, prefix in labels:
            data = f"{work}/{label}"
            clone(os.path.abspath(args.template), data)
            with open(os.path.join(data, "postgresql.auto.conf"), "w") as f:
                f.write(conf)
            idle = min(single(prefix, data, "select 1\n") for _ in range(3))
            for q in queries:
                # the single-user backend takes one query per line
                text = re.sub(r"\s+", " ", open(os.path.join(QDIR, q)).read()).strip().rstrip(";") + "\n"
                res[q, label] = single(prefix, data, text) - idle
            print(f"{label}: done", file=sys.stderr, flush=True)
            shutil.rmtree(data)
    finally:
        shutil.rmtree(work, ignore_errors=True)

    ref = labels[0][0]
    if args.out:
        with open(args.out, "w") as f:
            f.write("query\tlabel\tinstructions\n")
            for q in queries:
                for label, _ in labels:
                    f.write(f"{q[:3]}\t{label}\t{res[q, label]}\n")
    print(f"{'instructions retired':22s} {ref + ' (M)':>12s}" + "".join(f" {l:>8s}" for l, _ in labels[1:]))
    logs = {l: [] for l, _ in labels[1:]}
    for q in queries:
        a = res[q, ref]
        row = f"{q[:3]:22s} {a / 1e6:12.0f}"
        for l, _ in labels[1:]:
            r = res[q, l] / a
            logs[l].append(math.log(r))
            row += f" {r:8.3f}"
        print(row)
    print(f"{'geometric mean':22s} {'':12s}" + "".join(f" {math.exp(sum(v) / len(v)):8.3f}" for v in logs.values()))


def run(args):
    queries = chosen(args)
    work = tempfile.mkdtemp(prefix="rstp.", dir=args.workdir)
    prefix = {"a": args.a, "b": args.b}
    port = {"a": 55472, "b": 55473}
    conf = SETTINGS.format(shared_buffers=args.shared_buffers, workers=args.workers)
    times = {(s, q): [] for s in "ab" for q in queries}
    digest = {}
    try:
        for s in "ab":
            os.makedirs(f"{work}/{s}s")
            clone(os.path.abspath(args.template), f"{work}/{s}")

        def one_pass(s, record):
            start(prefix[s], f"{work}/{s}", f"{work}/{s}s", port[s], conf)
            try:
                for q in queries:
                    t0 = time.perf_counter()
                    p = psql(prefix[s], f"{work}/{s}s", port[s], "-A", "-t", "-f", os.path.join(QDIR, q),
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                    dt = time.perf_counter() - t0
                    if p.returncode != 0:
                        sys.exit(f"{q} failed on side {s}:\n{p.stderr.decode()[-2000:]}")
                    h = hashlib.md5(p.stdout).hexdigest()
                    digest.setdefault((s, q), set()).add(h)
                    if record:
                        times[s, q].append(dt)
            finally:
                stop(prefix[s], f"{work}/{s}")

        for s in "ab":
            one_pass(s, False)
            print(f"warm-up of {s} done", file=sys.stderr, flush=True)
        for r in range(args.rounds):
            for s in ("ab" if r % 2 == 0 else "ba"):
                one_pass(s, True)
            print(f"round {r + 1} done", file=sys.stderr, flush=True)
    finally:
        for s in "ab":
            stop(prefix[s], f"{work}/{s}")
        shutil.rmtree(work, ignore_errors=True)

    size = open(os.path.join(args.template, "tpch-size")).read().split("|")[0]
    sf = open(os.path.join(args.template, "tpch-sf")).read().strip()
    print(f"# TPC-H scale factor {sf}, database {size}, shared_buffers {args.shared_buffers}, "
          f"{args.workers} workers per Gather, {args.rounds} rounds")
    print(f"{'query':8s} {'A s':>8s} {'B s':>8s} {'B/A':>7s} {'speed-up':>9s}  rows")
    logs, ta, tb, same = [], 0.0, 0.0, 0
    rows = []
    for q in queries:
        a, b = statistics.median(times["a", q]), statistics.median(times["b", q])
        ok = len(digest["a", q] | digest["b", q]) == 1
        same += ok
        logs.append(math.log(b / a))
        ta += a
        tb += b
        rows.append((q[:3], a, b, times["a", q], times["b", q]))
        print(f"{q[:3]:8s} {a:8.3f} {b:8.3f} {b / a:7.3f} {a / b:8.2f}x  {'same' if ok else 'DIFFERENT'}")
    g = math.exp(sum(logs) / len(logs))
    print(f"{'total':8s} {ta:8.3f} {tb:8.3f} {tb / ta:7.3f} {ta / tb:8.2f}x")
    print(f"geometric mean of B/A over {len(queries)} queries: {g:.4f}  (speed-up {1 / g:.2f}x); "
          f"{same} of {len(queries)} queries returned the same rows on both sides")
    if args.out:
        with open(args.out, "w") as f:
            f.write(f"# {args.label or ''} sf={sf} shared_buffers={args.shared_buffers} workers={args.workers}\n")
            f.write("query\ta_s\tb_s\tb_over_a\ta_runs\tb_runs\n")
            for q, a, b, ra, rb in rows:
                f.write(f"{q}\t{a:.4f}\t{b:.4f}\t{b / a:.4f}\t{','.join('%.4f' % x for x in ra)}\t"
                        f"{','.join('%.4f' % x for x in rb)}\n")


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    g = sub.add_parser("gen")
    g.add_argument("--sf", type=float, default=2)
    g.add_argument("--data", required=True)
    g.add_argument("--queries", action="store_true", help="rewrite tpch/qNN.sql from DuckDB's copies")
    p = sub.add_parser("prepare")
    p.add_argument("--install", required=True)
    p.add_argument("--data", required=True)
    p.add_argument("--template", required=True)
    r = sub.add_parser("run")
    r.add_argument("--a", required=True)
    r.add_argument("--b", required=True)
    r.add_argument("--template", required=True)
    r.add_argument("--rounds", type=int, default=3)
    r.add_argument("--workers", type=int, default=2)
    r.add_argument("--shared-buffers", default="1GB")
    r.add_argument("--only")
    r.add_argument("--out")
    r.add_argument("--label")
    r.add_argument("--workdir", default="/tmp")
    i = sub.add_parser("icount")
    i.add_argument("--template", required=True)
    i.add_argument("--shared-buffers", default="1GB")
    i.add_argument("--only")
    i.add_argument("--out")
    i.add_argument("--workdir", default="/tmp")
    i.add_argument("installs", nargs="+", metavar="LABEL=INSTALL")
    args = ap.parse_args()
    {"gen": gen, "prepare": prepare, "run": run, "icount": icount}[args.cmd](args)


if __name__ == "__main__":
    main()

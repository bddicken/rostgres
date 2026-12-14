#!/usr/bin/env python3
"""TPC-H on two installs: the 22 queries, timed by the clock, B against A.

    port/perf/tpch.py gen     --sf 2 --data DIR [--chunks N]
    port/perf/tpch.py prepare --install A --data DIR --template TDIR [--remove-data]
    port/perf/tpch.py run     --a A --b B --template TDIR [--rounds 3]
                              [--out FILE.tsv] [--label L] [--workers N]
                              [--shared-buffers 1GB] [--only 1,6,14]
                              [--no-warmup] [--workdir DIR]
    port/perf/tpch.py icount  --template TDIR [--only 1,6,14] [--out FILE.tsv]
                              LABEL=INSTALL ...

gen      writes the eight tables as CSV with DuckDB's port of dbgen
         (`pip install duckdb`; run this step with that Python).  It also
         rewrites tpch/qNN.sql from DuckDB's copy of the 22 queries with the
         specification's validation parameters, when --queries is given.
         Above scale factor 2 the data is generated in chunks of about that
         size (--chunks, default sf/2), so that memory use does not grow
         with the scale factor; a table is then several files, TABLE.NNN.csv.
         About 1.1 GB of CSV per unit of scale factor.
prepare  builds a data directory with install A: schema, COPY FREEZE without
         WAL (wal_level = minimal), primary keys and three foreign-key
         indexes, VACUUM (FREEZE, ANALYZE), CHECKPOINT.  It is never written
         afterwards.  About 1.7 GB per unit of scale factor; --remove-data
         deletes the CSV files once they are loaded.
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

The point of the default sizes: scale factor 2 is 3.3 GB of tables and
indexes, against shared_buffers = 1GB, so the buffer pool turns over all
the time and the queries read through the kernel's page cache; on a machine
whose memory holds the whole database that is not disk I/O, and on one that
does not, it is.  Queries run with up to --workers parallel workers per
Gather (default 2, PostgreSQL's default).  A run that does read the disk
(scale factor 30, 48 GB, on 16 GB of memory) measures the disk: see
README.md, "TPC-H".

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


# rows per unit of scale factor; lineitem's count is not a round number
ROWS = {"region": 5, "nation": 25}
ROWS_PER_SF = {"supplier": 10_000, "customer": 150_000, "part": 200_000, "partsupp": 800_000, "orders": 1_500_000}


def need_space(where, gb, what):
    d = os.path.abspath(where)
    while not os.path.exists(d):
        d = os.path.dirname(d)
    free = shutil.disk_usage(d).free / 2**30
    if free < gb:
        sys.exit(f"{what} needs about {gb:.0f} GB in {d}, which has {free:.0f} GB free")


def csv_files(data, t):
    """The file or, from a chunked gen, files of one table, in order."""
    return sorted(f for f in os.listdir(data) if re.fullmatch(re.escape(t) + r"(\.\d+)?\.csv", f))


def gen(args):
    import duckdb  # only this step needs it

    need_space(args.data, 1.2 * args.sf, "the CSV files")
    os.makedirs(args.data, exist_ok=True)
    if any(csv_files(args.data, t) for t in TABLES):
        sys.exit(f"{args.data} already holds CSV files: remove them to generate again")
    chunks = args.chunks or max(1, math.ceil(args.sf / 2))
    rows = dict.fromkeys(TABLES, 0)
    for step in range(chunks):
        # a connection per chunk: an in-memory database that is dropped with it
        con = duckdb.connect()
        con.execute("INSTALL tpch; LOAD tpch")
        if args.threads:
            con.execute(f"SET threads = {args.threads}")
        if chunks == 1:
            con.execute(f"CALL dbgen(sf={args.sf})")
        else:
            con.execute(f"CALL dbgen(sf={args.sf}, children={chunks}, step={step})")
        for t in TABLES:
            n = con.execute(f"SELECT count(*) FROM {t}").fetchone()[0]
            if n == 0:
                continue
            name = f"{t}.csv" if chunks == 1 else f"{t}.{step:03d}.csv"
            con.execute(f"COPY {t} TO '{args.data}/{name}' (FORMAT CSV, HEADER false)")
            rows[t] += n
        con.close()
        if chunks > 1:
            print(f"chunk {step + 1} of {chunks} done", file=sys.stderr, flush=True)
    for t in TABLES:
        print(f"{t:9s} {rows[t]:11d} rows")
        want = ROWS.get(t) or (t in ROWS_PER_SF and round(ROWS_PER_SF[t] * args.sf))
        if want and rows[t] != want:
            sys.exit(f"{t}: expected {want} rows at scale factor {args.sf}")
    with open(os.path.join(args.data, "sf"), "w") as f:
        f.write(str(args.sf) + "\n")
    if args.queries:
        con = duckdb.connect()
        con.execute("INSTALL tpch; LOAD tpch")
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
    if not os.path.exists(os.path.join(data, "postmaster.pid")):
        return
    pg(prefix, "pg_ctl", "-D", data, "-w", "-t", "600", "-m", "fast", "stop", stdout=subprocess.DEVNULL)


def psql(prefix, sock, port, *a, **kw):
    return pg(prefix, "psql", "-X", "-q", "-h", sock, "-p", str(port), "-d", "postgres",
              "-v", "ON_ERROR_STOP=1", *a, **kw)


def prepare(args):
    data = os.path.abspath(args.template)
    if os.path.exists(data):
        sys.exit(f"{data} exists: remove it to prepare again")
    src = os.path.abspath(args.data)
    files = {t: csv_files(src, t) for t in TABLES}
    if not all(files.values()):
        sys.exit(f"{src} lacks the CSV files of {[t for t in TABLES if not files[t]]}: run gen first")
    sf = float(open(os.path.join(src, "sf")).read())
    need_space(data, 2.0 * sf, "the template data directory")
    sock = tempfile.mkdtemp(prefix="rstp.", dir="/tmp")
    pg(args.install, "initdb", "-D", data, "--auth", "trust", "--no-sync", "--no-instructions",
       "--encoding=UTF8", "--locale=C", check=True, stdout=subprocess.DEVNULL)
    # no WAL for the load: wal_level = minimal, and each table is filled in
    # the transaction that truncates it; FREEZE so that no later reader
    # has to set hint bits
    conf = (SETTINGS.format(shared_buffers="2GB", workers=0)
            + "fsync = off\nwal_level = minimal\nmax_wal_senders = 0\nmax_wal_size = 4GB\n")
    start(args.install, data, sock, 55471, conf)
    try:
        psql(args.install, sock, 55471, "-c", SCHEMA, check=True)
        for t in TABLES:
            t0 = time.time()
            copies = "".join(f"COPY {t} FROM '{src}/{f}' (FORMAT csv, FREEZE); " for f in files[t])
            psql(args.install, sock, 55471, "-c", f"BEGIN; TRUNCATE {t}; {copies}COMMIT;", check=True)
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
    shutil.copy(os.path.join(src, "sf"), os.path.join(data, "tpch-sf"))
    if args.remove_data:
        for t in TABLES:
            for f in files[t]:
                os.remove(os.path.join(src, f))
        os.remove(os.path.join(src, "sf"))


def clone(src, dst):
    # APFS: a clone, instant and sharing blocks; elsewhere a copy
    src = os.path.realpath(src)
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
    socks = tempfile.mkdtemp(prefix="rstp.", dir="/tmp")  # a socket's path must be short
    prefix = {"a": args.a, "b": args.b}
    port = {"a": 55472, "b": 55473}
    conf = SETTINGS.format(shared_buffers=args.shared_buffers, workers=args.workers)
    times = {(s, q): [] for s in "ab" for q in queries}
    digest = {}
    try:
        for s in "ab":
            os.makedirs(f"{socks}/{s}")
            clone(os.path.abspath(args.template), f"{work}/{s}")

        def one_pass(s, record):
            start(prefix[s], f"{work}/{s}", f"{socks}/{s}", port[s], conf)
            try:
                for q in queries:
                    t0 = time.perf_counter()
                    p = psql(prefix[s], f"{socks}/{s}", port[s], "-A", "-t", "-f", os.path.join(QDIR, q),
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                    dt = time.perf_counter() - t0
                    if p.returncode != 0:
                        sys.exit(f"{q} failed on side {s}:\n{p.stderr.decode()[-2000:]}")
                    h = hashlib.md5(p.stdout).hexdigest()
                    digest.setdefault((s, q), set()).add(h)
                    if record:
                        times[s, q].append(dt)
                    if args.progress:
                        print(f"{s} {q[:3]} {dt:9.2f} s{'' if record else ' (untimed)'}", file=sys.stderr, flush=True)
            finally:
                stop(prefix[s], f"{work}/{s}")

        for s in "ab" if args.warmup else "":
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
        shutil.rmtree(socks, ignore_errors=True)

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
    g.add_argument("--chunks", type=int, help="generate in this many pieces (default: sf/2)")
    g.add_argument("--threads", type=int, help="DuckDB threads (default: all cores)")
    g.add_argument("--queries", action="store_true", help="rewrite tpch/qNN.sql from DuckDB's copies")
    p = sub.add_parser("prepare")
    p.add_argument("--install", required=True)
    p.add_argument("--data", required=True)
    p.add_argument("--template", required=True)
    p.add_argument("--remove-data", action="store_true", help="delete the CSV files once loaded")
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
    r.add_argument("--workdir", default="/tmp", help="where the two copies live; same volume as the template")
    r.add_argument("--progress", action="store_true", help="print every query's time as it finishes")
    r.add_argument("--no-warmup", dest="warmup", action="store_false", help="skip the untimed first pass")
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

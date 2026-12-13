#!/usr/bin/env python3
"""Profile workloads of sqlbench.py on one install with macOS's sample(1).

    port/perf/profile.py --install DIR [--only REGEX] [--seconds 8] --out-dir DIR

Builds the sqlbench cluster, then for every selected workload runs the
statement in a loop in one session and samples that backend.  Writes the raw
sample output to OUT/<workload>.sample.txt and prints the functions with the
most samples on top of the stack (self time).  Inlined functions are counted
in their caller.  On Linux use perf instead.
"""
import argparse, os, re, shutil, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import sqlbench


def top_of_stack(text, n):
    m = re.search(r"Sort by top of stack, same collapsed \(when >= \d+\):\n(.*?)\n\n", text, re.S)
    if not m:
        return []
    rows = []
    for line in m.group(1).splitlines():
        mm = re.match(r"\s+(.*?)\s+\(in (.*?)\)\s+(\d+)$", line)
        if mm:
            rows.append((int(mm.group(3)), mm.group(1), mm.group(2)))
    return rows[:n]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--install", required=True)
    ap.add_argument("--only", default=None)
    ap.add_argument("--seconds", type=int, default=8)
    ap.add_argument("--top", type=int, default=30)
    ap.add_argument("--out-dir", required=True)
    args = ap.parse_args()
    only = re.compile(args.only) if args.only else None
    os.makedirs(args.out_dir, exist_ok=True)
    p = args.install
    tmp = tempfile.mkdtemp(prefix="rsqp.", dir="/tmp")
    port = 55481
    env = dict(os.environ, LC_ALL="C")
    conn = ["-X", "-q", "-h", f"{tmp}/s", "-p", str(port), "-d", "postgres"]
    try:
        os.makedirs(f"{tmp}/s")
        subprocess.run([f"{p}/bin/initdb", "-D", f"{tmp}/data", "--auth", "trust", "--no-sync",
                        "--no-instructions", "--encoding=UTF8", "--locale=C"],
                       check=True, stdout=subprocess.DEVNULL, env=env)
        with open(f"{tmp}/data/postgresql.conf", "a") as f:
            f.write(sqlbench.SETTINGS + f"unix_socket_directories = '{tmp}/s'\nport = {port}\n")
        subprocess.run([f"{p}/bin/pg_ctl", "-D", f"{tmp}/data", "-l", f"{tmp}/log", "-w", "start"],
                       check=True, stdout=subprocess.DEVNULL, env=env)
        for name, sql in sqlbench.SETUP:
            subprocess.run([f"{p}/bin/psql", *conn, "-v", "ON_ERROR_STOP=1", "-c", sql.replace("@TMP@", tmp)],
                           check=True, env=env, stdout=subprocess.DEVNULL)
        todo = list(sqlbench.WORKLOADS)
        for name, gen in sqlbench.SCRIPTS:
            todo.append((name, gen()))
        for name, sql in todo:
            if only and not only.search(name):
                continue
            sql = sql.replace("@TMP@", tmp)
            slug = re.sub(r"[^a-z0-9]+", "_", name.lower()).strip("_")
            script = f"{tmp}/{slug}.sql"
            with open(script, "w") as f:
                f.write("\\o /dev/null\n" + (sql.rstrip().rstrip(";") + ";\n") * (400 if not name.startswith("script:") else 20))
            ps = subprocess.Popen([f"{p}/bin/psql", *conn, "-v", "ON_ERROR_STOP=0", "-f", script], env=env,
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            time.sleep(1.0)
            pid = subprocess.run([f"{p}/bin/psql", *conn, "-At", "-c",
                                  "SELECT pid FROM pg_stat_activity WHERE backend_type = 'client backend' "
                                  "AND pid <> pg_backend_pid() ORDER BY backend_start DESC LIMIT 1"],
                                 env=env, capture_output=True, text=True).stdout.strip()
            out = f"{args.out_dir}/{slug}.sample.txt"
            subprocess.run(["sample", pid, str(args.seconds), "1", "-file", out],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            ps.kill()
            subprocess.run([f"{p}/bin/psql", *conn, "-c", f"SELECT pg_terminate_backend({pid})"],
                           env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            time.sleep(0.5)
            rows = top_of_stack(open(out).read(), args.top)
            total = sum(r[0] for r in top_of_stack(open(out).read(), 100000)) or 1
            print(f"== {name}  ({out})")
            for cnt, fn, lib in rows:
                print(f"  {100.0 * cnt / total:5.1f}%  {fn}  [{lib}]")
            sys.stdout.flush()
    finally:
        subprocess.run([f"{p}/bin/pg_ctl", "-D", f"{tmp}/data", "-m", "immediate", "-w", "stop"],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env)
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()

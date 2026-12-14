/*
 * oltpcount: run a fixed script of short statements against a server and
 * report what the *backend* spent on it: instructions retired and cycles,
 * read from outside the backend process before and after the script, so
 * that connection start-up and shutdown are excluded.  The client's own
 * work is not counted.
 *
 *   oltpcount [-h host] [-p port] [-d db] [-M prepared|simple] [-P batch]
 *             [-n count] [-s scale] [-w] [-r repeat] select|tpcb|FILE
 *
 * select: pgbench's select-only statement, -n times.
 * tpcb:   pgbench's TPC-B-like transaction, -n times.
 * FILE:   the statements of a file, one or more per line, separated by ';'
 *         (no ';' inside literals), each sent as its own simple query, as
 *         psql -f would.  -M is ignored.
 *
 * The keys come from a fixed pseudo-random sequence, the same on every run.
 * -w runs the script once, unmeasured, before the measured run (warms the
 * buffer pool, the caches and the plan cache; for tpcb it also changes the
 * data, so start every run from the same copy of the data directory).
 * -r repeats the measured run and prints one line per repetition.
 * -P sends prepared statements in pipelines of that many, each statement
 * followed by its own Sync (so each is still its own implicit transaction):
 * the backend then reads its input in batches instead of waiting for every
 * statement.  -s is the pgbench scale the keys are drawn for.
 *
 * Output, one line per measured run:
 *   instructions <n>  cycles <n>  seconds <s>  sys <kernel time>
 * (kernel time in Mach time units on macOS, -1 elsewhere)
 *
 * macOS: proc_pid_rusage() on the backend's pid (same user, no privileges).
 * Linux: perf_event_open() on the backend's pid, user and kernel if
 * allowed, user only otherwise (perf_event_paranoid <= 2).  Elsewhere, or
 * if the counters are unavailable, the counts print as -1.
 *
 * Build (any libpq, the client is not measured):
 *   cc -O2 -o oltpcount oltpcount.c -I$(pg_config --includedir) \
 *      -L$(pg_config --libdir) -lpq
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#include "libpq-fe.h"

#if defined(__APPLE__)
#include <libproc.h>
#include <sys/resource.h>
#elif defined(__linux__)
#include <linux/perf_event.h>
#include <sys/ioctl.h>
#include <sys/syscall.h>
#endif

typedef struct
{
	long long	instructions;
	long long	cycles;
	long long	sys_ns;			/* kernel time, where known */
} Counts;

#if defined(__linux__)
static int	fd_ins = -1, fd_cyc = -1;

static int
open_counter(pid_t pid, uint64_t config)
{
	struct perf_event_attr a;
	int			fd;

	memset(&a, 0, sizeof(a));
	a.size = sizeof(a);
	a.type = PERF_TYPE_HARDWARE;
	a.config = config;
	fd = syscall(SYS_perf_event_open, &a, pid, -1, -1, 0);
	if (fd < 0)
	{
		a.exclude_kernel = 1;
		a.exclude_hv = 1;
		fd = syscall(SYS_perf_event_open, &a, pid, -1, -1, 0);
	}
	return fd;
}
#endif

static void
counters_open(pid_t pid)
{
#if defined(__linux__)
	fd_ins = open_counter(pid, PERF_COUNT_HW_INSTRUCTIONS);
	fd_cyc = open_counter(pid, PERF_COUNT_HW_CPU_CYCLES);
	if (fd_ins < 0)
		fprintf(stderr, "oltpcount: perf_event_open failed, no counts\n");
#else
	(void) pid;
#endif
}

static Counts
counters_read(pid_t pid)
{
	Counts		c = {-1, -1, -1};

#if defined(__APPLE__)
	struct rusage_info_v4 ri;

	if (proc_pid_rusage(pid, RUSAGE_INFO_V4, (rusage_info_t *) &ri) == 0)
	{
		c.instructions = (long long) ri.ri_instructions;
		c.cycles = (long long) ri.ri_cycles;
		c.sys_ns = (long long) ri.ri_system_time;
	}
#elif defined(__linux__)
	uint64_t	v;

	(void) pid;
	if (fd_ins >= 0 && read(fd_ins, &v, sizeof(v)) == sizeof(v))
		c.instructions = (long long) v;
	if (fd_cyc >= 0 && read(fd_cyc, &v, sizeof(v)) == sizeof(v))
		c.cycles = (long long) v;
#else
	(void) pid;
#endif
	return c;
}

static double
now(void)
{
	struct timespec ts;

	clock_gettime(CLOCK_MONOTONIC, &ts);
	return ts.tv_sec + ts.tv_nsec / 1e9;
}

/* xorshift64*, fixed seed: the same keys on every run */
static uint64_t rng;

static long
rnd(long lo, long hi)
{
	rng ^= rng >> 12;
	rng ^= rng << 25;
	rng ^= rng >> 27;
	return lo + (long) ((rng * 2685821657736338717ULL) % (uint64_t) (hi - lo + 1));
}

static PGconn *conn;
static int	prepared = 1;
static int	pipeline = 0;		/* -P: statements per pipeline batch */
static int	inflight = 0;
static int	scale = 20;
static long n = 30000;

static void
check(PGresult *res, const char *what)
{
	ExecStatusType s = PQresultStatus(res);

	if (s != PGRES_TUPLES_OK && s != PGRES_COMMAND_OK)
	{
		fprintf(stderr, "oltpcount: %s: %s", what, PQerrorMessage(conn));
		exit(1);
	}
	PQclear(res);
}

/* read the results of the statements sent in pipeline mode */
static void
drain(void)
{
	PGresult   *res;

	if (PQflush(conn) != 0)
		exit(1);
	while (inflight > 0)
	{
		res = PQgetResult(conn);
		if (res == NULL)
			continue;			/* end of one statement's results */
		if (PQresultStatus(res) == PGRES_PIPELINE_SYNC)
		{
			inflight--;
			PQclear(res);
			continue;
		}
		check(res, "pipeline");
	}
}

static void
prepare(const char *name, const char *sql, int nparams)
{
	check(PQprepare(conn, name, sql, nparams, NULL), name);
}

/* run statement "name" (prepared) or "sql" with $n replaced (simple) */
static void
run(const char *name, const char *sql, int nparams, const char *const *v)
{
	char		buf[1024];
	const char *p;
	char	   *o = buf;

	if (prepared && pipeline)
	{
		if (!PQsendQueryPrepared(conn, name, nparams, v, NULL, NULL, 0) ||
			!PQsendPipelineSync(conn))
		{
			fprintf(stderr, "oltpcount: %s: %s", name, PQerrorMessage(conn));
			exit(1);
		}
		if (++inflight == pipeline)
			drain();
		return;
	}
	if (prepared)
	{
		check(PQexecPrepared(conn, name, nparams, v, NULL, NULL, 0), name);
		return;
	}
	for (p = sql; *p; p++)
	{
		if (*p == '$' && p[1] >= '1' && p[1] <= '9')
		{
			const char *s = v[p[1] - '1'];

			while (*s)
				*o++ = *s++;
			p++;
		}
		else
			*o++ = *p;
	}
	*o = 0;
	check(PQexec(conn, buf), name);
}

static const char *const sel_sql = "SELECT abalance FROM pgbench_accounts WHERE aid = $1";
static const char *const tpcb_sql[] = {
	"BEGIN",
	"UPDATE pgbench_accounts SET abalance = abalance + $1 WHERE aid = $2",
	"SELECT abalance FROM pgbench_accounts WHERE aid = $1",
	"UPDATE pgbench_tellers SET tbalance = tbalance + $1 WHERE tid = $2",
	"UPDATE pgbench_branches SET bbalance = bbalance + $1 WHERE bid = $2",
	"INSERT INTO pgbench_history (tid, bid, aid, delta, mtime) VALUES ($1, $2, $3, $4, CURRENT_TIMESTAMP)",
	"END",
};

static void
script_select(void)
{
	char		aid[32];
	const char *v[1] = {aid};
	long		i;

	rng = 0x9E3779B97F4A7C15ULL;
	for (i = 0; i < n; i++)
	{
		snprintf(aid, sizeof(aid), "%ld", rnd(1, 100000L * scale));
		run("sel", sel_sql, 1, v);
	}
	if (inflight)
		drain();
}

static void
script_tpcb(void)
{
	char		aid[32], bid[32], tid[32], delta[32];
	const char *v[4];
	long		i;

	rng = 0x9E3779B97F4A7C15ULL;
	for (i = 0; i < n; i++)
	{
		snprintf(aid, sizeof(aid), "%ld", rnd(1, 100000L * scale));
		snprintf(bid, sizeof(bid), "%ld", rnd(1, scale));
		snprintf(tid, sizeof(tid), "%ld", rnd(1, 10L * scale));
		snprintf(delta, sizeof(delta), "%ld", rnd(-5000, 5000));
		run("t0", tpcb_sql[0], 0, v);
		v[0] = delta; v[1] = aid;
		run("t1", tpcb_sql[1], 2, v);
		v[0] = aid;
		run("t2", tpcb_sql[2], 1, v);
		v[0] = delta; v[1] = tid;
		run("t3", tpcb_sql[3], 2, v);
		v[0] = delta; v[1] = bid;
		run("t4", tpcb_sql[4], 2, v);
		v[0] = tid; v[1] = bid; v[2] = aid; v[3] = delta;
		run("t5", tpcb_sql[5], 4, v);
		run("t6", tpcb_sql[6], 0, v);
	}
	if (inflight)
		drain();
}

static char **stmts;
static long nstmts;

static void
load_file(const char *path)
{
	FILE	   *f = fopen(path, "r");
	long		size, cap = 1024;
	char	   *text, *p, *start;

	if (!f)
	{
		perror(path);
		exit(1);
	}
	fseek(f, 0, SEEK_END);
	size = ftell(f);
	fseek(f, 0, SEEK_SET);
	text = malloc(size + 1);
	if (fread(text, 1, size, f) != (size_t) size)
		exit(1);
	text[size] = 0;
	fclose(f);
	stmts = malloc(cap * sizeof(char *));
	for (start = p = text;; p++)
	{
		if (*p == ';' || *p == 0)
		{
			int			end = (*p == 0);

			*p = 0;
			while (*start == ' ' || *start == '\n' || *start == '\t')
				start++;
			if (*start)
			{
				if (nstmts == cap)
					stmts = realloc(stmts, (cap *= 2) * sizeof(char *));
				stmts[nstmts++] = start;
			}
			if (end)
				break;
			start = p + 1;
		}
	}
}

static void
script_file(void)
{
	long		i;

	for (i = 0; i < nstmts; i++)
		check(PQexec(conn, stmts[i]), stmts[i]);
}

int
main(int argc, char **argv)
{
	const char *host = NULL, *port = NULL, *db = "postgres";
	int			warm = 0, repeat = 1, c, i;
	void		(*script) (void);
	pid_t		pid;
	char		conninfo[1024];

	while ((c = getopt(argc, argv, "h:p:d:M:n:s:wr:P:")) != -1)
	{
		switch (c)
		{
			case 'h': host = optarg; break;
			case 'p': port = optarg; break;
			case 'd': db = optarg; break;
			case 'M': prepared = strcmp(optarg, "simple") != 0; break;
			case 'n': n = atol(optarg); break;
			case 's': scale = atoi(optarg); break;
			case 'w': warm = 1; break;
			case 'r': repeat = atoi(optarg); break;
			case 'P': pipeline = atoi(optarg); break;
			default:
				fprintf(stderr, "usage: oltpcount [-h host] [-p port] [-d db] [-M prepared|simple] [-P batch] [-n count] [-s scale] [-w] [-r repeat] select|tpcb|FILE\n");
				return 2;
		}
	}
	if (optind != argc - 1)
	{
		fprintf(stderr, "oltpcount: give one script\n");
		return 2;
	}
	snprintf(conninfo, sizeof(conninfo), "%s%s %s%s dbname=%s",
			 host ? "host=" : "", host ? host : "", port ? "port=" : "", port ? port : "", db);
	conn = PQconnectdb(conninfo);
	if (PQstatus(conn) != CONNECTION_OK)
	{
		fprintf(stderr, "oltpcount: %s", PQerrorMessage(conn));
		return 1;
	}
	if (strcmp(argv[optind], "select") == 0)
	{
		script = script_select;
		if (prepared)
			prepare("sel", sel_sql, 1);
	}
	else if (strcmp(argv[optind], "tpcb") == 0)
	{
		static const int np[] = {0, 2, 1, 2, 2, 4, 0};
		char		name[4];

		script = script_tpcb;
		for (i = 0; prepared && i < 7; i++)
		{
			snprintf(name, sizeof(name), "t%d", i);
			prepare(name, tpcb_sql[i], np[i]);
		}
	}
	else
	{
		load_file(argv[optind]);
		script = script_file;
	}
	pid = PQbackendPID(conn);
	if (pipeline && prepared && PQenterPipelineMode(conn) != 1)
		exit(1);
	counters_open(pid);
	if (warm)
		script();
	for (i = 0; i < repeat; i++)
	{
		Counts		c0, c1;
		double		t0, t1;

		t0 = now();
		c0 = counters_read(pid);
		script();
		c1 = counters_read(pid);
		t1 = now();
		printf("instructions %lld  cycles %lld  seconds %.3f  sys %lld\n",
			   c0.instructions < 0 ? -1 : c1.instructions - c0.instructions,
			   c0.cycles < 0 ? -1 : c1.cycles - c0.cycles, t1 - t0,
			   c0.sys_ns < 0 ? -1 : c1.sys_ns - c0.sys_ns);
		fflush(stdout);
	}
	PQfinish(conn);
	return 0;
}

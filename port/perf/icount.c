/*
 * icount: SQL functions that read the calling backend's own counters.
 *
 *   CREATE FUNCTION icount() RETURNS bigint LANGUAGE c AS '<dir>/icount', 'icount';
 *   CREATE FUNCTION ccount() RETURNS bigint LANGUAGE c AS '<dir>/icount', 'ccount';
 *
 * icount() is the number of instructions the backend has retired so far,
 * ccount() the number of cycles.  The difference between two calls in one
 * session is the cost of what ran in between, without process start-up and
 * shutdown; port/perf/oltp.sh uses it for its single-user scripts.
 *
 * macOS: proc_pid_rusage() on the process itself; user and kernel work.
 * Linux: perf_event_open() on the process, opened at the first call, so
 * the counts start there; user and kernel if perf_event_paranoid allows,
 * user only otherwise.  Elsewhere both functions raise an error.
 *
 * Build (a loadable module of the install it is used with):
 *   macOS: cc -O2 -bundle -undefined dynamic_lookup -I$(pg_config --includedir-server) -o icount.so icount.c
 *   Linux: cc -O2 -shared -fPIC -I$(pg_config --includedir-server) -o icount.so icount.c
 */
#include "postgres.h"

#include <unistd.h>

#include "fmgr.h"

#if defined(__APPLE__)
#include <libproc.h>
#include <sys/resource.h>
#elif defined(__linux__)
#include <linux/perf_event.h>
#include <sys/syscall.h>
#endif

PG_MODULE_MAGIC;

#if defined(__linux__)
static int	fds[2] = {-1, -1};

static int64
read_counter(int which)
{
	uint64		v;

	if (fds[which] < 0)
	{
		struct perf_event_attr a;

		memset(&a, 0, sizeof(a));
		a.size = sizeof(a);
		a.type = PERF_TYPE_HARDWARE;
		a.config = which == 0 ? PERF_COUNT_HW_INSTRUCTIONS : PERF_COUNT_HW_CPU_CYCLES;
		fds[which] = syscall(SYS_perf_event_open, &a, 0, -1, -1, 0);
		if (fds[which] < 0)
		{
			a.exclude_kernel = 1;
			a.exclude_hv = 1;
			fds[which] = syscall(SYS_perf_event_open, &a, 0, -1, -1, 0);
		}
		if (fds[which] < 0)
			elog(ERROR, "perf_event_open failed: %m");
	}
	if (read(fds[which], &v, sizeof(v)) != sizeof(v))
		elog(ERROR, "could not read performance counter: %m");
	return (int64) v;
}
#endif

static int64
counter(int which)
{
#if defined(__APPLE__)
	struct rusage_info_v4 ri;

	if (proc_pid_rusage(getpid(), RUSAGE_INFO_V4, (rusage_info_t *) &ri) != 0)
		elog(ERROR, "proc_pid_rusage failed: %m");
	return (int64) (which == 0 ? ri.ri_instructions : ri.ri_cycles);
#elif defined(__linux__)
	return read_counter(which);
#else
	elog(ERROR, "no instruction counter on this platform");
	return 0;
#endif
}

PG_FUNCTION_INFO_V1(icount);
Datum
icount(PG_FUNCTION_ARGS)
{
	PG_RETURN_INT64(counter(0));
}

PG_FUNCTION_INFO_V1(ccount);
Datum
ccount(PG_FUNCTION_ARGS)
{
	PG_RETURN_INT64(counter(1));
}

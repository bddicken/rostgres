/*-------------------------------------------------------------------------
 *
 * pgo_generate.c
 *	  Linked into postgres only when it is built with -Drostgres_pgo=generate
 *	  (port/tools/pgo-build.sh), never into a build anyone runs as a server.
 *
 * The Rust of an instrumented build counts in memory and the LLVM profiler
 * runtime (rustc's profiler_builtins, in the Rust library) adds the counts
 * to the profile file when the process calls exit(), which proc_exit()
 * does.  A child of the postmaster begins as a copy of it, counts
 * included, so without this every child would add the postmaster's counts
 * up to its fork once more: the postmaster's code would look as hot as
 * the number of connections times its own work.  The handler resets the
 * counts in the child.  fork_process() calls fork(), which runs the
 * handlers pthread_atfork() registers, on macOS as on Linux.
 *
 * A process that leaves by _exit() (quickdie() after SIGQUIT, a crash)
 * writes nothing; training stops the server with a fast shutdown.
 *
 *-------------------------------------------------------------------------
 */
#include "c.h"

#include <pthread.h>

/* compiler-rt's lib/profile/InstrProfiling.h */
extern void __llvm_profile_reset_counters(void);

static void
pgo_reset_in_child(void)
{
	__llvm_profile_reset_counters();
}

static void pgo_register_atfork(void) __attribute__((constructor));

static void
pgo_register_atfork(void)
{
	pthread_atfork(NULL, NULL, pgo_reset_in_child);
}

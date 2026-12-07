/*-------------------------------------------------------------------------
 *
 * pg_rust_try.c
 *	  The C half of the Rust form of PG_TRY / PG_CATCH / PG_FINALLY, and of
 *	  the sigsetjmp() block at the bottom of a process's exception stack.
 *
 * Why this is C: PG_TRY is built on sigsetjmp(), a function that returns
 * twice.  A C compiler knows that and keeps the caller's frame valid for
 * the second return; stable Rust has no way to call such a function
 * soundly.  So the sigsetjmp() stays here, in the real PG_TRY macros, and
 * the body of a Rust TRY block is a closure that this function calls.  An
 * ereport(ERROR) inside the body longjmps over the body's Rust frames,
 * which hold nothing with a destructor (port/RULES.md, sections 6 and 7),
 * and lands in this C frame.  The Rust function that wrote the TRY block
 * sees an ordinary call that returns once.  The Rust side, and the rules
 * for using it, are in src/pg_sys/include/utils/elog.rs.
 *
 * The main functions of the postmaster's children do not use PG_TRY at the
 * bottom of the exception stack; they call sigsetjmp() themselves and point
 * PG_exception_stack at their own buffer.  pg_rust_sigsetjmp_block() and
 * pg_rust_sigsetjmp_if_else() below are that code, for the same reason.
 *
 * This file is not part of the port: it is not in pristine Postgres, and
 * it goes away with the switch from longjmp to Rust unwinding in the
 * cleanup phase (PLAN.md, phase F), after which a TRY block is a
 * catch_unwind.
 *
 * src/pg_sys/pg_rust_try.c
 *
 *-------------------------------------------------------------------------
 */
#include "postgres.h"

#include "pg_rust_try.h"

/*
 * pg_rust_try
 *		Run body(arg) inside PG_TRY.  Returns true if it raised an error.
 *
 * On return, on either path, PG_exception_stack and error_context_stack
 * have the values they had on entry: the PG_CATCH and PG_END_TRY macros
 * below restore them, exactly as they do around a C TRY block.  If body
 * raised, the error is still current, as it is inside PG_CATCH(); the
 * caller handles it or re-throws it.
 *
 * It must never be inlined into its Rust caller: the caller relies on
 * seeing a call that returns once.  Nothing could inline it today (no
 * link-time optimization crosses from C into Rust in this build), and
 * pg_noinline keeps it that way if that changes.
 */
pg_noinline bool
pg_rust_try(void (*body) (void *arg), void *arg)
{
	bool		raised = false;

	PG_TRY();
	{
		body(arg);
	}
	PG_CATCH();
	{
		/* Set only after the longjmp, so it need not be volatile. */
		raised = true;
	}
	PG_END_TRY();

	return raised;
}

/*
 * pg_rust_sigsetjmp_block
 *		Run the error handler at the bottom of a process's exception stack.
 *
 * This is the C half of sigsetjmp_block() in utils/elog.rs, the Rust form of
 * the block that the main function of a postmaster child writes instead of
 * PG_TRY (walwriter.c, bgwriter.c, checkpointer.c, autovacuum.c,
 * bgworker.c, walsummarizer.c, slotsync.c, method_worker.c and postgres.c):
 *
 *		sigjmp_buf	local_sigjmp_buf;
 *		...
 *		if (sigsetjmp(local_sigjmp_buf, 1) != 0)
 *		{
 *			recovery
 *		}
 *
 *		PG_exception_stack = &local_sigjmp_buf;
 *		rest
 *
 * where "rest" is every statement after the assignment, to the end of the
 * function.  This function is those statements, with recovery(recovery_arg)
 * as the block of the if and rest(rest_arg) as the rest; local_sigjmp_buf is
 * its own local, as it is the C function's.
 *
 * First pass: sigsetjmp() records the registers and, because its second
 * argument is 1, the signal mask in force on entry, and returns 0.  recovery
 * is not called.  PG_exception_stack is set to local_sigjmp_buf, and rest is
 * called.
 *
 * Every siglongjmp() to local_sigjmp_buf (an ereport(ERROR) while
 * PG_exception_stack points at it, raised in rest or in recovery itself)
 * comes back to the sigsetjmp() with the signal mask restored to the one
 * saved on entry; it then returns nonzero.  recovery is called; if it
 * returns, PG_exception_stack is set again and rest is called again, from
 * its start, as the C function goes on to the statements after the if.  An
 * error inside recovery lands here again and recovery starts over, as in C,
 * because nothing changes PG_exception_stack before the jump.  If recovery
 * does not return (proc_exit()), neither does this function.
 *
 * Nothing else is touched: not error_context_stack, not
 * InterruptHoldoffCount, not the signal mask on the first pass.  recovery
 * resets error_context_stack and holds interrupts by hand, as the C does.
 *
 * If rest returns, this function returns, and PG_exception_stack is left
 * pointing at local_sigjmp_buf, which ends with this frame, just as the C
 * function's return leaves it pointing at its own dead local_sigjmp_buf.
 * The Rust caller must therefore return right after this call (rest is the
 * end of the function), and can be no worse off than the C.
 *
 * The four arguments are not modified after the sigsetjmp(), so their values
 * are still determinate after a longjmp without being volatile.
 *
 * It must never be inlined into its Rust caller; see pg_rust_try().  Its
 * last call is never a tail call: local_sigjmp_buf's address escapes into
 * PG_exception_stack, which forbids it.
 */
pg_noinline void
pg_rust_sigsetjmp_block(void (*recovery) (void *arg), void *recovery_arg,
						void (*rest) (void *arg), void *rest_arg)
{
	sigjmp_buf	local_sigjmp_buf;

	if (sigsetjmp(local_sigjmp_buf, 1) != 0)
	{
		recovery(recovery_arg);
	}

	PG_exception_stack = &local_sigjmp_buf;
	rest(rest_arg);
}

/*
 * pg_rust_sigsetjmp_if_else
 *		The same handler, in the if/else form of pgarch.c.
 *
 * This is the C half of sigsetjmp_if_else() in utils/elog.rs.
 * pgarch_archiveXlog() catches errors in an archive module's callback with
 * a handler that runs once and does not resume the code it interrupted:
 *
 *		sigjmp_buf	local_sigjmp_buf;
 *		...
 *		if (sigsetjmp(local_sigjmp_buf, 1) != 0)
 *		{
 *			recovery
 *		}
 *		else
 *		{
 *			PG_exception_stack = &local_sigjmp_buf;
 *			body
 *		}
 *		... code after the if/else ...
 *
 * This function is the if/else, with recovery(recovery_arg) as the first
 * block and body(body_arg) as the second block after its first statement.
 *
 * First pass: as in pg_rust_sigsetjmp_block(): the registers and the
 * signal mask in force on entry are saved, PG_exception_stack is set to
 * local_sigjmp_buf, and body is called.  If body returns, this function
 * returns, and PG_exception_stack is what body left it (pgarch.c sets it to
 * NULL at the end of the block).
 *
 * A siglongjmp() to local_sigjmp_buf comes back with the signal mask saved
 * on entry, and recovery is called.  An error inside recovery, while
 * PG_exception_stack still points at local_sigjmp_buf, lands here again and
 * recovery starts over, as in C.  When recovery returns, so does this
 * function: body is not called again.  PG_exception_stack is then what
 * recovery left it (pgarch.c sets it to NULL), and the caller goes on with
 * the code after the if/else.
 *
 * As in pg_rust_sigsetjmp_block(), nothing else is touched, and the
 * arguments are not modified after the sigsetjmp().  If either block
 * returns with PG_exception_stack still pointing at local_sigjmp_buf, it
 * points at a dead frame once this function returns, where in C it would
 * point at one that lives until the enclosing function returns; no site
 * does that.
 *
 * As there, the last call (of recovery or of body) is never a tail call:
 * local_sigjmp_buf's address escapes into PG_exception_stack, which forbids
 * it.
 */
pg_noinline void
pg_rust_sigsetjmp_if_else(void (*recovery) (void *arg), void *recovery_arg,
						  void (*body) (void *arg), void *body_arg)
{
	sigjmp_buf	local_sigjmp_buf;

	if (sigsetjmp(local_sigjmp_buf, 1) != 0)
	{
		recovery(recovery_arg);
	}
	else
	{
		PG_exception_stack = &local_sigjmp_buf;
		body(body_arg);
	}
}

/* added by c3 */

/*
 * The sigsetjmp() of src/common/pg_get_line.c's pg_get_line_append(), for
 * its Rust port (src/common/pg_get_line.rs; the twin is sigsetjmp_into() in
 * include/utils/elog.rs).  Unlike the blocks above, the buffer is not ours
 * and not PG_exception_stack: it is the caller's PromptInterruptContext
 * jmpbuf, which a SIGINT handler of the caller's siglongjmp()s to while
 * *(prompt_ctx->enabled) is true.  The C sets it, with the signal mask
 * saved, and then runs its read loop in the same frame; when the handler
 * jumps, sigsetjmp() returns again, nonzero, and the C returns false after
 * restoring the buffer.
 *
 * Here: sigsetjmp() into jmpbuf, then body(arg), the read loop; return
 * false when it returns, true when control came back through jmpbuf, and
 * the caller then does what the C does after the jump.  Nothing else is
 * touched, and the arguments are not modified after the sigsetjmp().  As
 * in C, jmpbuf points at a dead frame once this returns; the caller's
 * enabled flag is false by then (the read loop clears it after each
 * fgets()), so the handler never jumps there.  The call of body is not a
 * tail call: false is returned after it.
 */
pg_noinline bool
pg_rust_sigsetjmp_into(void *jmpbuf, void (*body) (void *arg), void *arg)
{
	if (sigsetjmp(*((sigjmp_buf *) jmpbuf), 1) != 0)
		return true;
	body(arg);
	return false;
}

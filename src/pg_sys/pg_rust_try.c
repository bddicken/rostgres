/*-------------------------------------------------------------------------
 *
 * pg_rust_try.c
 *	  The C half of the Rust form of PG_TRY / PG_CATCH / PG_FINALLY.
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

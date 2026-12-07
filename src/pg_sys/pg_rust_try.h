/*
 * pg_rust_try.h
 *	  The C half of the Rust form of PG_TRY, and of the sigsetjmp() block at
 *	  the bottom of a process's exception stack; see pg_rust_try.c.
 *
 * wrapper.h includes this file and build.rs allowlists it, so the
 * declaration reaches Rust through bindgen like every other one.
 */
#ifndef PG_RUST_TRY_H
#define PG_RUST_TRY_H

extern bool pg_rust_try(void (*body) (void *arg), void *arg);
extern void pg_rust_sigsetjmp_block(void (*recovery) (void *arg),
									void *recovery_arg,
									void (*rest) (void *arg),
									void *rest_arg);
extern void pg_rust_sigsetjmp_if_else(void (*recovery) (void *arg),
									  void *recovery_arg,
									  void (*body) (void *arg),
									  void *body_arg);

/* added by c3 */
extern bool pg_rust_sigsetjmp_into(void *jmpbuf,
								   void (*body) (void *arg),
								   void *arg);

#endif							/* PG_RUST_TRY_H */

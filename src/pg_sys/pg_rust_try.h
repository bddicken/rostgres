/*
 * pg_rust_try.h
 *	  The C half of the Rust form of PG_TRY; see pg_rust_try.c.
 *
 * wrapper.h includes this file and build.rs allowlists it, so the
 * declaration reaches Rust through bindgen like every other one.
 */
#ifndef PG_RUST_TRY_H
#define PG_RUST_TRY_H

extern bool pg_rust_try(void (*body) (void *arg), void *arg);

#endif							/* PG_RUST_TRY_H */

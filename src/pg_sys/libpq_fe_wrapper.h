/*
 * libpq_fe_wrapper.h
 *	  libpq's client headers, as a loadable module of the server sees them,
 *	  which pg_sys binds apart from wrapper.h.  added by w1.
 *
 * libpq-fe.h and pqexpbuffer.h are headers of src/interfaces/libpq, not of
 * src/include, and the server binary does not link libpq: in C only the
 * modules that link libpq include them (libpqwalreceiver.c), together with
 * libpq/libpq-be-fe.h, which wraps PGresult for backend code.  So they are
 * bound in a translation unit of their own, as libpqwalreceiver.c includes
 * them, into the module pg_sys::libpq_fe, which is not glob-imported at the
 * crate root: no PQ* name reaches the backend crates.  Only the items these
 * three headers declare are emitted; the types they refer to (Oid, FILE,
 * MemoryContext, MemoryContextCallback) are the main bindings', which
 * lib.rs brings into scope.  See build.rs.
 */
#include "postgres.h"

#include "libpq-fe.h"
#include "libpq/libpq-be-fe.h"
#include "pqexpbuffer.h"

/*
 * tz_wrapper.h
 *	  The time zone library's private headers, which pg_sys binds apart
 *	  from wrapper.h.
 *
 * src/timezone/pgtz.h (with tzfile.h, which it includes) and
 * src/timezone/private.h are headers of the timezone directory, not of
 * src/include.  pgtz.h defines `struct state`, the parsed contents of a
 * time zone file, and regex/regguts.h, which wrapper.h includes, defines
 * another `struct state`; in C the two never meet in one translation unit.
 * So they are bound in a translation unit of their own, with the includes
 * of pgtz.c and strftime.c that they need, into the module pg_sys::pgtz.
 * See build.rs and lib.rs.  added by e75.
 */
#include "postgres.h"

#include "private.h"
#include "pgtz.h"

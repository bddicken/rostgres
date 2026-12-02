/*
 * gram_wrapper.h
 *	  The raw parser's private header, which pg_sys binds apart from
 *	  wrapper.h.
 *
 * src/backend/parser/gramparse.h includes gram.h, which bison generates in
 * the build directory.  Its token names would collide with declarations of
 * other backend headers, so it is bound in a translation unit of its own,
 * with the includes of parser.c that it needs.  See build.rs.
 */
#include "postgres.h"

#include "gramparse.h"

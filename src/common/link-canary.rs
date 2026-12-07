/*-------------------------------------------------------------------------
 * link-canary.rs
 *	  Detect whether src/common functions came from frontend or backend.
 *
 * Copyright (c) 2018-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/common/link-canary.rs
 *
 * Ported from link-canary.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use pg_sys::*;

pg_check_decl!(pg_link_canary_is_frontend());

/*
 * This function just reports whether this file was compiled for frontend
 * or backend environment.  We need this because in some systems, mainly
 * ELF-based platforms, it is possible for a shlib (such as libpq) loaded
 * into the backend to call a backend function named XYZ in preference to
 * the shlib's own function XYZ.  That's bad if the two functions don't
 * act identically.  This exact situation comes up for many functions in
 * src/common and src/port, where the same function names exist in both
 * libpq and the backend but they don't act quite identically.  To verify
 * that appropriate measures have been taken to prevent incorrect symbol
 * resolution, libpq should test that this function returns true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_link_canary_is_frontend() -> bool {
    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    false
}

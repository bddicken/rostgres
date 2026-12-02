/*-------------------------------------------------------------------------
 *
 * parse_enr.rs
 *	  parser support routines dealing with ephemeral named relations
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/parser/parse_enr.rs
 *
 * Ported from parse_enr.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_char;

use pg_sys::*;

pg_check_decl!(name_matches_visible_ENR(_, _));
pg_check_decl!(get_visible_ENR(_, _));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn name_matches_visible_ENR(
    pstate: *mut ParseState,
    refname: *const c_char,
) -> bool {
    !get_visible_ENR_metadata((*pstate).p_queryEnv, refname).is_null()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_visible_ENR(
    pstate: *mut ParseState,
    refname: *const c_char,
) -> EphemeralNamedRelationMetadata {
    get_visible_ENR_metadata((*pstate).p_queryEnv, refname)
}

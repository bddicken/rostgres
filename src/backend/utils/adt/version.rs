/*-------------------------------------------------------------------------
 *
 * version.rs
 *	 Returns the PostgreSQL version string
 *
 * Copyright (c) 1998-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *
 * src/backend/utils/adt/version.rs
 *
 * Ported from version.c.
 *
 *-------------------------------------------------------------------------
 */

use pg_sys::*;

pg_check_decl!(pgsql_version(_));

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn pgsql_version(fcinfo: FunctionCallInfo) -> Datum {
    PointerGetDatum(cstring_to_text(PG_VERSION_STR.as_ptr()))
}

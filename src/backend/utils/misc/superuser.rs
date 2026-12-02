/*-------------------------------------------------------------------------
 *
 * superuser.rs
 *	  The superuser() function.  Determines if user has superuser privilege.
 *
 * All code should use either of these two functions to find out
 * whether a given user is a superuser, rather than examining
 * pg_authid.rolsuper directly, so that the escape hatch built in for
 * the single-user case works.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/misc/superuser.rs
 *
 * Ported from superuser.c.
 *
 * Port notes.
 *
 * The C's forward declaration of RoleidCallback() has no counterpart.
 * RoleidCallback() is registered as a syscache callback, so it has the C
 * ABI although it is static in the C.  BOOTSTRAP_SUPERUSERID is a plain
 * `10` in the generated catalog/pg_authid_d.h, an int converted to Oid for
 * the comparison.
 *
 *-------------------------------------------------------------------------
 */

use pg_sys::*;

pg_check_decl!(superuser());
pg_check_decl!(superuser_arg(_));

/*
 * In common cases the same roleid (ie, the session or current ID) will
 * be queried repeatedly.  So we maintain a simple one-entry cache for
 * the status of the last requested roleid.  The cache can be flushed
 * at need by watching for cache update events on pg_authid.
 */
static mut last_roleid: Oid = InvalidOid; /* InvalidOid == cache not valid */
static mut last_roleid_is_super: bool = false;
static mut roleid_callback_registered: bool = false;

/*
 * The Postgres user running this command has Postgres superuser privileges
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn superuser() -> bool {
    return superuser_arg(GetUserId());
}

/*
 * The specified role has Postgres superuser privileges
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn superuser_arg(roleid: Oid) -> bool {
    let result: bool;
    let rtup: HeapTuple;

    /* Quick out for cache hit */
    if OidIsValid(last_roleid) && last_roleid == roleid {
        return last_roleid_is_super;
    }

    /* Special escape path in case you deleted all your users. */
    if !IsUnderPostmaster && roleid == BOOTSTRAP_SUPERUSERID as Oid {
        return true;
    }

    /* OK, look up the information in pg_authid */
    rtup = SearchSysCache1(AUTHOID, ObjectIdGetDatum(roleid));
    if HeapTupleIsValid(rtup) {
        result = (*(GETSTRUCT(rtup) as Form_pg_authid)).rolsuper;
        ReleaseSysCache(rtup);
    } else {
        /* Report "not superuser" for invalid roleids */
        result = false;
    }

    /* If first time through, set up callback for cache flushes */
    if !roleid_callback_registered {
        CacheRegisterSyscacheCallback(AUTHOID, Some(RoleidCallback), 0 as Datum);
        roleid_callback_registered = true;
    }

    /* Cache the result for next time */
    last_roleid = roleid;
    last_roleid_is_super = result;

    return result;
}

/*
 * RoleidCallback
 *		Syscache inval callback function
 */
unsafe extern "C" fn RoleidCallback(_arg: Datum, _cacheid: SysCacheIdentifier, _hashvalue: uint32) {
    /* Invalidate our local cache in case role's superuserness changed */
    last_roleid = InvalidOid;
}

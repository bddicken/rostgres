/*-------------------------------------------------------------------------
 *
 * discard.rs
 *	  The implementation of the DISCARD command
 *
 * Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/discard.rs
 *
 * Ported from discard.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_int;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(DiscardCommand(_, _));

/*
 * DISCARD { ALL | SEQUENCES | TEMP | PLANS }
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DiscardCommand(stmt: *mut DiscardStmt, isTopLevel: bool) {
    pg_func!(DiscardCommand);

    match (*stmt).target {
        DISCARD_ALL => {
            DiscardAll(isTopLevel);
        }

        DISCARD_PLANS => {
            ResetPlanCache();
        }

        DISCARD_SEQUENCES => {
            ResetSequenceCaches();
        }

        DISCARD_TEMP => {
            ResetTempTableNamespace();
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized DISCARD target: %d",
                (*stmt).target as c_int
            );
        }
    }
}

unsafe fn DiscardAll(isTopLevel: bool) {
    /*
     * Disallow DISCARD ALL in a transaction block. This is arguably
     * inconsistent (we don't make a similar check in the command sequence
     * that DISCARD ALL is equivalent to), but the idea is to catch mistakes:
     * DISCARD ALL inside a transaction block would leave the transaction
     * still uncommitted.
     */
    PreventInTransactionBlock(isTopLevel, c"DISCARD ALL".as_ptr());

    /* Closing portals might run user-defined code, so do that first. */
    PortalHashTableDeleteAll();
    SetPGVariable(c"session_authorization".as_ptr(), null_mut(), false);
    ResetAllOptions();
    DropAllPreparedStatements();
    Async_UnlistenAll();
    /* USER_LOCKMETHOD, an int, is converted to LOCKMETHODID (uint16) */
    LockReleaseAll(USER_LOCKMETHOD as LOCKMETHODID, true);
    ResetPlanCache();
    ResetTempTableNamespace();
    ResetSequenceCaches();
}

/*-------------------------------------------------------------------------
 *
 * multixactfuncs.rs
 *	  Functions for accessing multixact-related data.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/multixactfuncs.rs
 *
 * Ported from multixactfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(pg_get_multixact_members(_));
pg_check_decl!(pg_get_multixact_stats(_));

/*
 * pg_get_multixact_members
 *
 * Returns information about the MultiXactMembers of the specified
 * MultiXactId.
 */
/*
 * The while loop below returns from its first iteration, as in the C; it is
 * kept a loop so that the two read alike.
 */
#[allow(clippy::never_loop)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_multixact_members(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_get_multixact_members);
    #[repr(C)]
    struct mxact {
        members: *mut MultiXactMember,
        nmembers: c_int,
        iter: c_int,
    }
    let mxid: MultiXactId = PG_GETARG_TRANSACTIONID(fcinfo, 0);
    let mut multi: *mut mxact;
    let mut funccxt: *mut FuncCallContext;

    if mxid < FirstMultiXactId {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid MultiXactId: %u", mxid)
        );
    }

    if SRF_IS_FIRSTCALL(fcinfo) {
        let oldcxt: MemoryContext;
        let mut tupdesc: TupleDesc = null_mut();

        funccxt = SRF_FIRSTCALL_INIT(fcinfo);
        oldcxt = MemoryContextSwitchTo((*funccxt).multi_call_memory_ctx);

        multi = palloc_object::<mxact>();
        /* no need to allow for old values here */
        (*multi).nmembers = GetMultiXactIdMembers(mxid, &raw mut (*multi).members, false, false);
        (*multi).iter = 0;

        if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
            elog!(ERROR, "return type must be a row type");
        }
        (*funccxt).tuple_desc = tupdesc;
        (*funccxt).attinmeta = TupleDescGetAttInMetadata(tupdesc);
        (*funccxt).user_fctx = multi as *mut c_void;

        MemoryContextSwitchTo(oldcxt);
    }

    funccxt = SRF_PERCALL_SETUP(fcinfo);
    multi = (*funccxt).user_fctx as *mut mxact;

    while (*multi).iter < (*multi).nmembers {
        let tuple: HeapTuple;
        let mut values: [*mut c_char; 2] = [null_mut(); 2];

        values[0] = psprintf!("%u", (*(*multi).members.offset((*multi).iter as isize)).xid);
        values[1] = mxstatus_to_string((*(*multi).members.offset((*multi).iter as isize)).status);

        tuple = BuildTupleFromCStrings((*funccxt).attinmeta, values.as_mut_ptr());

        (*multi).iter += 1;
        pfree(values[0].cast());
        SRF_RETURN_NEXT!(fcinfo, funccxt, HeapTupleGetDatum(tuple));
    }

    SRF_RETURN_DONE!(fcinfo, funccxt);
}

/*
 * pg_get_multixact_stats
 *
 * Returns statistics about current multixact usage.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_multixact_stats(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_get_multixact_stats);
    let mut tupdesc: TupleDesc = null_mut();
    let mut values: [Datum; 4] = [0; 4];
    let mut nulls: [bool; 4] = [false; 4];

    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!(
                "%s cannot be executed during recovery.",
                c"pg_get_multixact_stats()"
            )
        );
    }

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("return type must be a row type")
        );
    }

    if !has_privs_of_role(GetUserId(), ROLE_PG_READ_ALL_STATS as Oid) {
        /*
         * Only superusers and roles with privileges of pg_read_all_stats can
         * see details.
         */
        /* sizeof(bool) * int is computed as size_t */
        memset(
            nulls.as_mut_ptr().cast(),
            true as c_int,
            size_of::<bool>().wrapping_mul((*tupdesc).natts as usize),
        );
    } else {
        let members: uint64;
        let mut oldestMultiXactId: MultiXactId = 0;
        let mut multixacts: uint32 = 0;
        let mut oldestOffset: MultiXactOffset = 0;
        let mut nextOffset: MultiXactOffset = 0;
        let membersBytes: uint64;

        GetMultiXactInfo(
            &raw mut multixacts,
            &raw mut nextOffset,
            &raw mut oldestMultiXactId,
            &raw mut oldestOffset,
        );
        members = nextOffset.wrapping_sub(oldestOffset);
        membersBytes = MultiXactOffsetStorageSize(nextOffset, oldestOffset);

        values[0] = UInt32GetDatum(multixacts);
        values[1] = Int64GetDatum(members as int64);
        values[2] = Int64GetDatum(membersBytes as int64);
        values[3] = UInt32GetDatum(oldestMultiXactId);
        memset(
            nulls.as_mut_ptr().cast(),
            false as c_int,
            size_of::<[bool; 4]>(),
        );
    }

    HeapTupleGetDatum(heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr()))
}

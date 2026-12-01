/*-------------------------------------------------------------------------
 * xid8funcs.rs
 *
 *	Export internal transaction IDs to user level.
 *
 * Note that only top-level transaction IDs are exposed to user sessions.
 * This is important because xid8s frequently persist beyond the global
 * xmin horizon, or may even be shipped to other machines, so we cannot
 * rely on being able to correlate subtransaction IDs with their parents
 * via functions such as SubTransGetTopmostTransaction().
 *
 * These functions are used to support the txid_XXX functions and the newer
 * pg_current_xact_id, pg_current_snapshot and related fmgr functions, since
 * the only difference between them is whether they expose xid8 or int8 values
 * to users.  The txid_XXX variants should eventually be dropped.
 *
 *
 *	Copyright (c) 2003-2026, PostgreSQL Global Development Group
 *	Author: Jan Wieck, Afilias USA INC.
 *	64-bit txids: Marko Kreen, Skype Technologies
 *
 *	src/backend/utils/adt/xid8funcs.rs
 *
 * Ported from xid8funcs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{bsearch, memcpy};
use pg_sys::*;

pg_check_decl!(pg_current_xact_id(_));
pg_check_decl!(pg_current_xact_id_if_assigned(_));
pg_check_decl!(pg_current_snapshot(_));
pg_check_decl!(pg_snapshot_in(_));
pg_check_decl!(pg_snapshot_out(_));
pg_check_decl!(pg_snapshot_recv(_));
pg_check_decl!(pg_snapshot_send(_));
pg_check_decl!(pg_visible_in_snapshot(_));
pg_check_decl!(pg_snapshot_xmin(_));
pg_check_decl!(pg_snapshot_xmax(_));
pg_check_decl!(pg_snapshot_xip(_));
pg_check_decl!(pg_xact_status(_));

/*
 * If defined, use bsearch() function for searching for xid8s in snapshots
 * that have more than the specified number of values.
 */
/* #define USE_BSEARCH_IF_NXIP_GREATER 30 */
const USE_BSEARCH_IF_NXIP_GREATER: c_int = 30;

/*
 * Snapshot containing FullTransactionIds.
 */
#[repr(C)]
struct pg_snapshot {
    /*
     * 4-byte length hdr, should not be touched directly.
     *
     * Explicit embedding is ok as we want always correct alignment anyway.
     */
    #[allow(dead_code)] /* written and read only through SET_VARSIZE/VARSIZE */ __varsz: int32,

    nxip: uint32, /* number of fxids in xip array */
    xmin: FullTransactionId,
    xmax: FullTransactionId,
    /* in-progress fxids, xmin <= xip[i] < xmax: */
    xip: [FullTransactionId; 0],
}

/*
 * snap->xip[i], as a pointer: the flexible array member, addressed with
 * &raw mut.
 */
#[inline(always)]
unsafe fn xip_at(snap: *const pg_snapshot, i: usize) -> *mut FullTransactionId {
    (&raw const (*snap).xip)
        .cast::<FullTransactionId>()
        .cast_mut()
        .add(i)
}

/*
 * #define PG_SNAPSHOT_SIZE(nxip) \
 *	(offsetof(pg_snapshot, xip) + sizeof(FullTransactionId) * (nxip))
 *
 * Computed in size_t; every caller writes the conversion of nxip to size_t.
 */
#[inline(always)]
const fn PG_SNAPSHOT_SIZE(nxip: usize) -> usize {
    offset_of!(pg_snapshot, xip).wrapping_add(size_of::<FullTransactionId>().wrapping_mul(nxip))
}

/*
 * #define PG_SNAPSHOT_MAX_NXIP \
 *	((MaxAllocSize - offsetof(pg_snapshot, xip)) / sizeof(FullTransactionId))
 */
const PG_SNAPSHOT_MAX_NXIP: usize =
    (MaxAllocSize - offset_of!(pg_snapshot, xip)) / size_of::<FullTransactionId>();

/*
 * Compile-time limits on the procarray (MAX_BACKENDS processes plus
 * MAX_BACKENDS prepared transactions) guarantee nxip won't be too large.
 */
/* MAX_BACKENDS * 2 is an unsigned int, converted to size_t for the <= */
const _: () = assert!(
    (MAX_BACKENDS * 2) as usize <= PG_SNAPSHOT_MAX_NXIP,
    "possible overflow in pg_current_snapshot()"
);

/*
 * Helper to get a TransactionId from a 64-bit xid with wraparound detection.
 *
 * It is an ERROR if the xid is in the future.  Otherwise, returns true if
 * the transaction is still new enough that we can determine whether it
 * committed and false otherwise.  If *extracted_xid is not NULL, it is set
 * to the low 32 bits of the transaction ID (i.e. the actual XID, without the
 * epoch).
 *
 * The caller must hold XactTruncationLock since it's dealing with arbitrary
 * XIDs, and must continue to hold it until it's done with any clog lookups
 * relating to those XIDs.
 */
unsafe fn TransactionIdInRecentPast(
    fxid: FullTransactionId,
    extracted_xid: *mut TransactionId,
) -> bool {
    pg_func!(TransactionIdInRecentPast);
    let xid: TransactionId = XidFromFullTransactionId(fxid);
    let now_fullxid: FullTransactionId;
    let oldest_clog_xid: TransactionId;
    let oldest_clog_fxid: FullTransactionId;

    now_fullxid = ReadNextFullTransactionId();

    if !extracted_xid.is_null() {
        *extracted_xid = xid;
    }

    if !TransactionIdIsValid(xid) {
        return false;
    }

    /* For non-normal transaction IDs, we can ignore the epoch. */
    if !TransactionIdIsNormal(xid) {
        return true;
    }

    /* If the transaction ID is in the future, throw an error. */
    if !FullTransactionIdPrecedes(fxid, now_fullxid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "transaction ID %llu is in the future",
                U64FromFullTransactionId(fxid)
            )
        );
    }

    /*
     * TransamVariables->oldestClogXid is protected by XactTruncationLock, but
     * we don't acquire that lock here.  Instead, we require the caller to
     * acquire it, because the caller is presumably going to look up the
     * returned XID.  If we took and released the lock within this function, a
     * CLOG truncation could occur before the caller finished with the XID.
     */
    Assert!(LWLockHeldByMe(XactTruncationLock()));

    /*
     * If fxid is not older than TransamVariables->oldestClogXid, the relevant
     * CLOG entry is guaranteed to still exist.
     *
     * TransamVariables->oldestXid governs allowable XIDs.  Usually,
     * oldestClogXid==oldestXid.  It's also possible for oldestClogXid to
     * follow oldestXid, in which case oldestXid might advance after our
     * ReadNextFullTransactionId() call.  If oldestXid has advanced, that
     * advancement reinstated the usual oldestClogXid==oldestXid.  Whether or
     * not that happened, oldestClogXid is allowable relative to now_fullxid.
     */
    oldest_clog_xid = (*TransamVariables).oldestClogXid;
    oldest_clog_fxid = FullTransactionIdFromAllowableAt(now_fullxid, oldest_clog_xid);
    !FullTransactionIdPrecedes(fxid, oldest_clog_fxid)
}

/*
 * txid comparator for qsort/bsearch
 */
/* Called from qsort, qunique and bsearch: hence the C ABI. */
unsafe extern "C" fn cmp_fxid(aa: *const c_void, bb: *const c_void) -> c_int {
    let a: FullTransactionId = *(aa as *const FullTransactionId);
    let b: FullTransactionId = *(bb as *const FullTransactionId);

    if FullTransactionIdPrecedes(a, b) {
        return -1;
    }
    if FullTransactionIdPrecedes(b, a) {
        return 1;
    }
    0
}

/*
 * Sort a snapshot's txids, so we can use bsearch() later.  Also remove
 * any duplicates.
 *
 * For consistency of on-disk representation, we always sort even if bsearch
 * will not be used.
 */
unsafe fn sort_snapshot(snap: *mut pg_snapshot) {
    if (*snap).nxip > 1 {
        /* nxip is converted to size_t for both calls */
        qsort(
            xip_at(snap, 0),
            (*snap).nxip as usize,
            size_of::<FullTransactionId>(),
            cmp_fxid,
        );
        /* the size_t result is converted to uint32 by the assignment */
        (*snap).nxip = qunique(
            xip_at(snap, 0),
            (*snap).nxip as usize,
            size_of::<FullTransactionId>(),
            cmp_fxid,
        ) as uint32;
    }
}

/*
 * check fxid visibility.
 */
unsafe fn is_visible_fxid(value: FullTransactionId, snap: *const pg_snapshot) -> bool {
    if FullTransactionIdPrecedes(value, (*snap).xmin) {
        true
    } else if !FullTransactionIdPrecedes(value, (*snap).xmax) {
        false
    }
    /*
     * #ifdef USE_BSEARCH_IF_NXIP_GREATER: always defined, above.  The int
     * constant is converted to uint32 for the comparison.
     */
    else if (*snap).nxip > USE_BSEARCH_IF_NXIP_GREATER as uint32 {
        let res: *const c_void;

        res = bsearch(
            (&raw const value).cast(),
            xip_at(snap, 0) as *const c_void,
            (*snap).nxip as usize,
            size_of::<FullTransactionId>(),
            Some(cmp_fxid),
        );
        /* if found, transaction is still in progress */
        /* return (res) ? false : true; */
        res.is_null()
    }
    /* #endif */
    else {
        let mut i: uint32;

        i = 0;
        while i < (*snap).nxip {
            if FullTransactionIdEquals(value, *xip_at(snap, i as usize)) {
                return false;
            }
            i += 1;
        }
        true
    }
}

/*
 * helper functions to use StringInfo for pg_snapshot creation.
 */

unsafe fn buf_init(xmin: FullTransactionId, xmax: FullTransactionId) -> StringInfo {
    let mut snap = MaybeUninit::<pg_snapshot>::uninit();
    let buf: StringInfo;

    (*snap.as_mut_ptr()).xmin = xmin;
    (*snap.as_mut_ptr()).xmax = xmax;
    (*snap.as_mut_ptr()).nxip = 0;

    buf = makeStringInfo();
    /* the size_t size is converted to the int parameter */
    appendBinaryStringInfo(
        buf,
        snap.as_ptr() as *const c_void,
        PG_SNAPSHOT_SIZE(0) as c_int,
    );
    buf
}

unsafe fn buf_add_txid(buf: StringInfo, fxid: FullTransactionId) {
    let snap: *mut pg_snapshot = (*buf).data as *mut pg_snapshot;

    /* do this before possible realloc */
    (*snap).nxip = (*snap).nxip.wrapping_add(1);

    appendBinaryStringInfo(
        buf,
        (&raw const fxid).cast(),
        size_of::<FullTransactionId>() as c_int,
    );
}

unsafe fn buf_finalize(buf: StringInfo) -> *mut pg_snapshot {
    let snap: *mut pg_snapshot = (*buf).data as *mut pg_snapshot;

    /* the int length is converted to the Size parameter */
    SET_VARSIZE(snap, (*buf).len as Size);

    /* buf is not needed anymore */
    (*buf).data = null_mut();
    pfree(buf as *mut c_void);

    snap
}

/*
 * parse snapshot from cstring
 */
unsafe fn parse_snapshot(mut str: *const c_char, escontext: *mut Node) -> *mut pg_snapshot {
    pg_func!(parse_snapshot);
    let xmin: FullTransactionId;
    let xmax: FullTransactionId;
    let mut last_val: FullTransactionId = InvalidFullTransactionId;
    let mut val: FullTransactionId;
    let str_start: *const c_char = str;
    let mut endp: *mut c_char = null_mut();
    let buf: StringInfo;

    /* each "goto bad_format" is a break out of this block */
    'bad_format: {
        xmin = FullTransactionIdFromU64(strtou64(str, &raw mut endp, 10));
        if *endp != b':' as c_char {
            break 'bad_format;
        }
        str = endp.add(1);

        xmax = FullTransactionIdFromU64(strtou64(str, &raw mut endp, 10));
        if *endp != b':' as c_char {
            break 'bad_format;
        }
        str = endp.add(1);

        /* it should look sane */
        if !FullTransactionIdIsValid(xmin)
            || !FullTransactionIdIsValid(xmax)
            || FullTransactionIdPrecedes(xmax, xmin)
        {
            break 'bad_format;
        }

        /* allocate buffer */
        buf = buf_init(xmin, xmax);

        /* loop over values */
        while *str != b'\0' as c_char {
            /* read next value */
            val = FullTransactionIdFromU64(strtou64(str, &raw mut endp, 10));
            str = endp;

            /* require the input to be in order */
            if FullTransactionIdPrecedes(val, xmin)
                || FullTransactionIdFollowsOrEquals(val, xmax)
                || FullTransactionIdPrecedes(val, last_val)
            {
                break 'bad_format;
            }

            /* skip duplicates */
            if !FullTransactionIdEquals(val, last_val) {
                buf_add_txid(buf, val);
            }
            last_val = val;

            if *str == b',' as c_char {
                str = str.add(1);
            } else if *str != b'\0' as c_char {
                break 'bad_format;
            }
        }

        return buf_finalize(buf);
    }

    /* bad_format: */
    ereturn!(
        escontext,
        null_mut(),
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!(
            "invalid input syntax for type %s: \"%s\"",
            c"pg_snapshot",
            str_start
        )
    );
}

/*
 * pg_current_xact_id() returns xid8
 *
 *	Return the current toplevel full transaction ID.
 *	If the current transaction does not have one, one is assigned.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn pg_current_xact_id(fcinfo: FunctionCallInfo) -> Datum {
    /*
     * Must prevent during recovery because if an xid is not assigned we try
     * to assign one, which would fail. Programs already rely on this function
     * to always return a valid current xid, so we should not change this to
     * return NULL or similar invalid xid.
     */
    PreventCommandDuringRecovery(c"pg_current_xact_id()".as_ptr());

    FullTransactionIdGetDatum(GetTopFullTransactionId())
}

/*
 * Same as pg_current_xact_id() but doesn't assign a new xid if there
 * isn't one yet.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_current_xact_id_if_assigned(fcinfo: FunctionCallInfo) -> Datum {
    let topfxid: FullTransactionId = GetTopFullTransactionIdIfAny();

    if !FullTransactionIdIsValid(topfxid) {
        PG_RETURN_NULL!(fcinfo);
    }

    FullTransactionIdGetDatum(topfxid)
}

/*
 * pg_current_snapshot() returns pg_snapshot
 *
 *		Return current snapshot
 *
 * Note that only top-transaction XIDs are included in the snapshot.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn pg_current_snapshot(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_current_snapshot);
    let snap: *mut pg_snapshot;
    let nxip: uint32;
    let mut i: uint32;
    let cur: Snapshot;
    let next_fxid: FullTransactionId = ReadNextFullTransactionId();

    cur = GetActiveSnapshot();
    if cur.is_null() {
        elog!(ERROR, "no active snapshot set");
    }

    /* allocate */
    nxip = (*cur).xcnt;
    snap = palloc(PG_SNAPSHOT_SIZE(nxip as usize)) as *mut pg_snapshot;

    /*
     * Fill.  This is the current backend's active snapshot, so MyProc->xmin
     * is <= all these XIDs.  As long as that remains so, oldestXid can't
     * advance past any of these XIDs.  Hence, these XIDs remain allowable
     * relative to next_fxid.
     */
    (*snap).xmin = FullTransactionIdFromAllowableAt(next_fxid, (*cur).xmin);
    (*snap).xmax = FullTransactionIdFromAllowableAt(next_fxid, (*cur).xmax);
    (*snap).nxip = nxip;
    i = 0;
    while i < nxip {
        *xip_at(snap, i as usize) =
            FullTransactionIdFromAllowableAt(next_fxid, *(*cur).xip.add(i as usize));
        i += 1;
    }

    /*
     * We want them guaranteed to be in ascending order.  This also removes
     * any duplicate xids.  Normally, an XID can only be assigned to one
     * backend, but when preparing a transaction for two-phase commit, there
     * is a transient state when both the original backend and the dummy
     * PGPROC entry reserved for the prepared transaction hold the same XID.
     */
    sort_snapshot(snap);

    /* set size after sorting, because it may have removed duplicate xips */
    SET_VARSIZE(snap, PG_SNAPSHOT_SIZE((*snap).nxip as usize));

    PointerGetDatum(snap)
}

/*
 * pg_snapshot_in(cstring) returns pg_snapshot
 *
 *		input function for type pg_snapshot
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_snapshot_in(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let snap: *mut pg_snapshot;

    snap = parse_snapshot(str, (*fcinfo).context);

    PointerGetDatum(snap)
}

/*
 * pg_snapshot_out(pg_snapshot) returns cstring
 *
 *		output function for type pg_snapshot
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_snapshot_out(fcinfo: FunctionCallInfo) -> Datum {
    let snap: *mut pg_snapshot = PG_GETARG_VARLENA_P(fcinfo, 0) as *mut pg_snapshot;
    let mut str = MaybeUninit::<StringInfoData>::uninit();
    let mut i: uint32;

    initStringInfo(str.as_mut_ptr());

    /* UINT64_FORMAT ":" */
    appendStringInfo!(
        str.as_mut_ptr(),
        "%llu:",
        U64FromFullTransactionId((*snap).xmin)
    );
    appendStringInfo!(
        str.as_mut_ptr(),
        "%llu:",
        U64FromFullTransactionId((*snap).xmax)
    );

    i = 0;
    while i < (*snap).nxip {
        if i > 0 {
            appendStringInfoChar(str.as_mut_ptr(), b',' as c_char);
        }
        /* UINT64_FORMAT */
        appendStringInfo!(
            str.as_mut_ptr(),
            "%llu",
            U64FromFullTransactionId(*xip_at(snap, i as usize))
        );
        i += 1;
    }

    CStringGetDatum((*str.as_ptr()).data)
}

/*
 * pg_snapshot_recv(internal) returns pg_snapshot
 *
 *		binary input function for type pg_snapshot
 *
 *		format: int4 nxip, int8 xmin, int8 xmax, int8 xip
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_snapshot_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_snapshot_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let snap: *mut pg_snapshot;
    let mut last: FullTransactionId = InvalidFullTransactionId;
    let mut nxip: c_int;
    let mut i: c_int;
    let xmin: FullTransactionId;
    let xmax: FullTransactionId;

    /* each "goto bad_format" is a break out of this block */
    'bad_format: {
        /* load and validate nxip */
        /* the unsigned int result is converted to int by the assignment */
        nxip = pq_getmsgint(buf, 4) as c_int;
        /* nxip is not negative here; it is converted to size_t for the > */
        if nxip < 0 || nxip as usize > PG_SNAPSHOT_MAX_NXIP {
            break 'bad_format;
        }

        xmin = FullTransactionIdFromU64(pq_getmsgint64(buf) as uint64);
        xmax = FullTransactionIdFromU64(pq_getmsgint64(buf) as uint64);
        if !FullTransactionIdIsValid(xmin)
            || !FullTransactionIdIsValid(xmax)
            || FullTransactionIdPrecedes(xmax, xmin)
        {
            break 'bad_format;
        }

        snap = palloc(PG_SNAPSHOT_SIZE(nxip as usize)) as *mut pg_snapshot;
        (*snap).xmin = xmin;
        (*snap).xmax = xmax;

        i = 0;
        while i < nxip {
            let cur: FullTransactionId = FullTransactionIdFromU64(pq_getmsgint64(buf) as uint64);

            if FullTransactionIdPrecedes(cur, last)
                || FullTransactionIdPrecedes(cur, xmin)
                || FullTransactionIdPrecedes(xmax, cur)
            {
                break 'bad_format;
            }

            /* skip duplicate xips */
            if FullTransactionIdEquals(cur, last) {
                i -= 1;
                nxip -= 1;
                /* the for loop's i++ */
                i += 1;
                continue;
            }

            *xip_at(snap, i as usize) = cur;
            last = cur;
            i += 1;
        }
        /* nxip is not negative: the int is converted to uint32 */
        (*snap).nxip = nxip as uint32;
        SET_VARSIZE(snap, PG_SNAPSHOT_SIZE(nxip as usize));
        return PointerGetDatum(snap);
    }

    /* bad_format: */
    ereport!(
        ERROR,
        errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
        errmsg!("invalid external pg_snapshot data")
    );
    /* PG_RETURN_POINTER(NULL); keep compiler quiet: unreachable in Rust */
}

/*
 * pg_snapshot_send(pg_snapshot) returns bytea
 *
 *		binary output function for type pg_snapshot
 *
 *		format: int4 nxip, u64 xmin, u64 xmax, u64 xip...
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_snapshot_send(fcinfo: FunctionCallInfo) -> Datum {
    let snap: *mut pg_snapshot = PG_GETARG_VARLENA_P(fcinfo, 0) as *mut pg_snapshot;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut i: uint32;

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint32(buf.as_mut_ptr(), (*snap).nxip);
    /* each (int64) value is converted back to the uint64 parameter */
    pq_sendint64(
        buf.as_mut_ptr(),
        U64FromFullTransactionId((*snap).xmin) as int64 as uint64,
    );
    pq_sendint64(
        buf.as_mut_ptr(),
        U64FromFullTransactionId((*snap).xmax) as int64 as uint64,
    );
    i = 0;
    while i < (*snap).nxip {
        pq_sendint64(
            buf.as_mut_ptr(),
            U64FromFullTransactionId(*xip_at(snap, i as usize)) as int64 as uint64,
        );
        i += 1;
    }
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * pg_visible_in_snapshot(xid8, pg_snapshot) returns bool
 *
 *		is txid visible in snapshot ?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_visible_in_snapshot(fcinfo: FunctionCallInfo) -> Datum {
    let value: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 0);
    let snap: *mut pg_snapshot = PG_GETARG_VARLENA_P(fcinfo, 1) as *mut pg_snapshot;

    BoolGetDatum(is_visible_fxid(value, snap))
}

/*
 * pg_snapshot_xmin(pg_snapshot) returns xid8
 *
 *		return snapshot's xmin
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_snapshot_xmin(fcinfo: FunctionCallInfo) -> Datum {
    let snap: *mut pg_snapshot = PG_GETARG_VARLENA_P(fcinfo, 0) as *mut pg_snapshot;

    FullTransactionIdGetDatum((*snap).xmin)
}

/*
 * pg_snapshot_xmax(pg_snapshot) returns xid8
 *
 *		return snapshot's xmax
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_snapshot_xmax(fcinfo: FunctionCallInfo) -> Datum {
    let snap: *mut pg_snapshot = PG_GETARG_VARLENA_P(fcinfo, 0) as *mut pg_snapshot;

    FullTransactionIdGetDatum((*snap).xmax)
}

/*
 * pg_snapshot_xip(pg_snapshot) returns setof xid8
 *
 *		return in-progress xid8s in snapshot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_snapshot_xip(fcinfo: FunctionCallInfo) -> Datum {
    let mut fctx: *mut FuncCallContext;
    let mut snap: *mut pg_snapshot;
    let value: FullTransactionId;

    /* on first call initialize fctx and get copy of snapshot */
    if SRF_IS_FIRSTCALL(fcinfo) {
        let arg: *mut pg_snapshot = PG_GETARG_VARLENA_P(fcinfo, 0) as *mut pg_snapshot;

        fctx = SRF_FIRSTCALL_INIT(fcinfo);

        /* make a copy of user snapshot */
        snap = MemoryContextAlloc((*fctx).multi_call_memory_ctx, VARSIZE(arg)) as *mut pg_snapshot;
        memcpy(snap as *mut c_void, arg as *const c_void, VARSIZE(arg));

        (*fctx).user_fctx = snap as *mut c_void;
    }

    /* return values one-by-one */
    fctx = SRF_PERCALL_SETUP(fcinfo);
    snap = (*fctx).user_fctx as *mut pg_snapshot;
    /* nxip is converted to the uint64 of call_cntr for the comparison */
    if (*fctx).call_cntr < (*snap).nxip as uint64 {
        value = *xip_at(snap, (*fctx).call_cntr as usize);
        SRF_RETURN_NEXT!(fcinfo, fctx, FullTransactionIdGetDatum(value));
    } else {
        SRF_RETURN_DONE!(fcinfo, fctx);
    }
}

/*
 * Report the status of a recent transaction ID, or null for wrapped,
 * truncated away or otherwise too old XIDs.
 *
 * The passed epoch-qualified xid is treated as a normal xid, not a
 * multixact id.
 *
 * If it points to a committed subxact the result is the subxact status even
 * though the parent xact may still be in progress or may have aborted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_xact_status(fcinfo: FunctionCallInfo) -> Datum {
    let status: *const c_char;
    let fxid: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 0);
    let mut xid: TransactionId = 0;

    /*
     * We must protect against concurrent truncation of clog entries to avoid
     * an I/O error on SLRU lookup.
     */
    LWLockAcquire(XactTruncationLock(), LW_SHARED);
    if TransactionIdInRecentPast(fxid, &raw mut xid) {
        Assert!(TransactionIdIsValid(xid));

        /*
         * Like when doing visibility checks on a row, check whether the
         * transaction is still in progress before looking into the CLOG.
         * Otherwise we would incorrectly return "committed" for a transaction
         * that is committing and has already updated the CLOG, but hasn't
         * removed its XID from the proc array yet. (See comment on that race
         * condition at the top of heapam_visibility.c)
         */
        if TransactionIdIsInProgress(xid) {
            status = c"in progress".as_ptr();
        } else if TransactionIdDidCommit(xid) {
            status = c"committed".as_ptr();
        } else {
            /* it must have aborted or crashed */
            status = c"aborted".as_ptr();
        }
    } else {
        status = core::ptr::null();
    }
    LWLockRelease(XactTruncationLock());

    if status.is_null() {
        PG_RETURN_NULL!(fcinfo);
    } else {
        PointerGetDatum(cstring_to_text(status))
    }
}

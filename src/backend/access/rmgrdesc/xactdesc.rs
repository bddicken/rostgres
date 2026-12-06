/*-------------------------------------------------------------------------
 *
 * xactdesc.rs
 *	  rmgr descriptor routines for access/transam/xact.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/xactdesc.rs
 *
 * Ported from xactdesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null;

use pg_sys::libc::{memcpy, memset, strlen, strncpy};
use pg_sys::*;

pg_check_decl!(ParseCommitRecord(_, _, _));
pg_check_decl!(ParseAbortRecord(_, _, _));
pg_check_decl!(ParsePrepareRecord(_, _, _));
pg_check_decl!(xact_desc(_, _));
pg_check_decl!(xact_identify(_));

/*
 * Parse the WAL format of an xact commit and abort records into an easier to
 * understand format.
 *
 * These routines are in xactdesc.c because they're accessed in backend (when
 * replaying WAL) and frontend (pg_waldump) code. This file is the only xact
 * specific one shared between both. They're complicated enough that
 * duplication would be bothersome.
 */

/*
 * The data pointer moves with wrapping_add: the C's "data += n" is
 * defined only inside the record, and so is every read here; the
 * arithmetic of each step (an int count times a size_t size, in size_t)
 * is the C's.
 */
#[unsafe(no_mangle)]
#[allow(unused_assignments)] /* the C's last advance of data is never read */
pub unsafe extern "C" fn ParseCommitRecord(
    info: uint8,
    xlrec: *mut xl_xact_commit,
    parsed: *mut xl_xact_parsed_commit,
) {
    let mut data: *mut c_char = xlrec.cast::<c_char>().wrapping_add(MinSizeOfXactCommit);

    memset(parsed as *mut c_void, 0, size_of::<xl_xact_parsed_commit>());

    (*parsed).xinfo = 0; /* default, if no XLOG_XACT_HAS_INFO is
     * present */

    (*parsed).xact_time = (*xlrec).xact_time;

    if (info as c_int & XLOG_XACT_HAS_INFO) != 0 {
        let xl_xinfo: *mut xl_xact_xinfo = data as *mut xl_xact_xinfo;

        (*parsed).xinfo = (*xl_xinfo).xinfo;

        data = data.wrapping_add(size_of::<xl_xact_xinfo>());
    }

    if ((*parsed).xinfo & XACT_XINFO_HAS_DBINFO) != 0 {
        let xl_dbinfo: *mut xl_xact_dbinfo = data as *mut xl_xact_dbinfo;

        (*parsed).dbId = (*xl_dbinfo).dbId;
        (*parsed).tsId = (*xl_dbinfo).tsId;

        data = data.wrapping_add(size_of::<xl_xact_dbinfo>());
    }

    if ((*parsed).xinfo & XACT_XINFO_HAS_SUBXACTS) != 0 {
        let xl_subxacts: *mut xl_xact_subxacts = data as *mut xl_xact_subxacts;

        (*parsed).nsubxacts = (*xl_subxacts).nsubxacts;
        (*parsed).subxacts = (&raw mut (*xl_subxacts).subxacts).cast::<TransactionId>();

        data = data.wrapping_add(MinSizeOfXactSubxacts);
        data = data
            .wrapping_add(((*parsed).nsubxacts as usize).wrapping_mul(size_of::<TransactionId>()));
    }

    if ((*parsed).xinfo & XACT_XINFO_HAS_RELFILELOCATORS) != 0 {
        let xl_rellocators: *mut xl_xact_relfilelocators = data as *mut xl_xact_relfilelocators;

        (*parsed).nrels = (*xl_rellocators).nrels;
        (*parsed).xlocators = (&raw mut (*xl_rellocators).xlocators).cast::<RelFileLocator>();

        data = data.wrapping_add(MinSizeOfXactRelfileLocators);
        data = data.wrapping_add(
            ((*xl_rellocators).nrels as usize).wrapping_mul(size_of::<RelFileLocator>()),
        );
    }

    if ((*parsed).xinfo & XACT_XINFO_HAS_DROPPED_STATS) != 0 {
        let xl_drops: *mut xl_xact_stats_items = data as *mut xl_xact_stats_items;

        (*parsed).nstats = (*xl_drops).nitems;
        (*parsed).stats = (&raw mut (*xl_drops).items).cast::<xl_xact_stats_item>();

        data = data.wrapping_add(MinSizeOfXactStatsItems);
        data = data.wrapping_add(
            ((*xl_drops).nitems as usize).wrapping_mul(size_of::<xl_xact_stats_item>()),
        );
    }

    if ((*parsed).xinfo & XACT_XINFO_HAS_INVALS) != 0 {
        let xl_invals: *mut xl_xact_invals = data as *mut xl_xact_invals;

        (*parsed).nmsgs = (*xl_invals).nmsgs;
        (*parsed).msgs = (&raw mut (*xl_invals).msgs).cast::<SharedInvalidationMessage>();

        data = data.wrapping_add(MinSizeOfXactInvals);
        data = data.wrapping_add(
            ((*xl_invals).nmsgs as usize).wrapping_mul(size_of::<SharedInvalidationMessage>()),
        );
    }

    if ((*parsed).xinfo & XACT_XINFO_HAS_TWOPHASE) != 0 {
        let xl_twophase: *mut xl_xact_twophase = data as *mut xl_xact_twophase;

        (*parsed).twophase_xid = (*xl_twophase).xid;

        data = data.wrapping_add(size_of::<xl_xact_twophase>());

        if ((*parsed).xinfo & XACT_XINFO_HAS_GID) != 0 {
            strlcpy(
                (&raw mut (*parsed).twophase_gid).cast::<c_char>(),
                data,
                /* sizeof(parsed->twophase_gid) */
                size_of::<[c_char; GIDSIZE as usize]>() as _,
            );
            data = data.wrapping_add(strlen(data).wrapping_add(1));
        }
    }

    /* Note: no alignment is guaranteed after this point */

    if ((*parsed).xinfo & XACT_XINFO_HAS_ORIGIN) != 0 {
        let mut xl_origin: MaybeUninit<xl_xact_origin> = MaybeUninit::uninit();

        /* no alignment is guaranteed, so copy onto stack */
        memcpy(
            xl_origin.as_mut_ptr() as *mut c_void,
            data as *const c_void,
            size_of::<xl_xact_origin>(),
        );

        (*parsed).origin_lsn = (*xl_origin.as_ptr()).origin_lsn;
        (*parsed).origin_timestamp = (*xl_origin.as_ptr()).origin_timestamp;

        data = data.wrapping_add(size_of::<xl_xact_origin>());
    }
}

#[unsafe(no_mangle)]
#[allow(unused_assignments)] /* the C's last advance of data is never read */
pub unsafe extern "C" fn ParseAbortRecord(
    info: uint8,
    xlrec: *mut xl_xact_abort,
    parsed: *mut xl_xact_parsed_abort,
) {
    let mut data: *mut c_char = xlrec.cast::<c_char>().wrapping_add(MinSizeOfXactAbort);

    memset(parsed as *mut c_void, 0, size_of::<xl_xact_parsed_abort>());

    (*parsed).xinfo = 0; /* default, if no XLOG_XACT_HAS_INFO is
     * present */

    (*parsed).xact_time = (*xlrec).xact_time;

    if (info as c_int & XLOG_XACT_HAS_INFO) != 0 {
        let xl_xinfo: *mut xl_xact_xinfo = data as *mut xl_xact_xinfo;

        (*parsed).xinfo = (*xl_xinfo).xinfo;

        data = data.wrapping_add(size_of::<xl_xact_xinfo>());
    }

    if ((*parsed).xinfo & XACT_XINFO_HAS_DBINFO) != 0 {
        let xl_dbinfo: *mut xl_xact_dbinfo = data as *mut xl_xact_dbinfo;

        (*parsed).dbId = (*xl_dbinfo).dbId;
        (*parsed).tsId = (*xl_dbinfo).tsId;

        data = data.wrapping_add(size_of::<xl_xact_dbinfo>());
    }

    if ((*parsed).xinfo & XACT_XINFO_HAS_SUBXACTS) != 0 {
        let xl_subxacts: *mut xl_xact_subxacts = data as *mut xl_xact_subxacts;

        (*parsed).nsubxacts = (*xl_subxacts).nsubxacts;
        (*parsed).subxacts = (&raw mut (*xl_subxacts).subxacts).cast::<TransactionId>();

        data = data.wrapping_add(MinSizeOfXactSubxacts);
        data = data
            .wrapping_add(((*parsed).nsubxacts as usize).wrapping_mul(size_of::<TransactionId>()));
    }

    if ((*parsed).xinfo & XACT_XINFO_HAS_RELFILELOCATORS) != 0 {
        let xl_rellocator: *mut xl_xact_relfilelocators = data as *mut xl_xact_relfilelocators;

        (*parsed).nrels = (*xl_rellocator).nrels;
        (*parsed).xlocators = (&raw mut (*xl_rellocator).xlocators).cast::<RelFileLocator>();

        data = data.wrapping_add(MinSizeOfXactRelfileLocators);
        data = data.wrapping_add(
            ((*xl_rellocator).nrels as usize).wrapping_mul(size_of::<RelFileLocator>()),
        );
    }

    if ((*parsed).xinfo & XACT_XINFO_HAS_DROPPED_STATS) != 0 {
        let xl_drops: *mut xl_xact_stats_items = data as *mut xl_xact_stats_items;

        (*parsed).nstats = (*xl_drops).nitems;
        (*parsed).stats = (&raw mut (*xl_drops).items).cast::<xl_xact_stats_item>();

        data = data.wrapping_add(MinSizeOfXactStatsItems);
        data = data.wrapping_add(
            ((*xl_drops).nitems as usize).wrapping_mul(size_of::<xl_xact_stats_item>()),
        );
    }

    if ((*parsed).xinfo & XACT_XINFO_HAS_TWOPHASE) != 0 {
        let xl_twophase: *mut xl_xact_twophase = data as *mut xl_xact_twophase;

        (*parsed).twophase_xid = (*xl_twophase).xid;

        data = data.wrapping_add(size_of::<xl_xact_twophase>());

        if ((*parsed).xinfo & XACT_XINFO_HAS_GID) != 0 {
            strlcpy(
                (&raw mut (*parsed).twophase_gid).cast::<c_char>(),
                data,
                /* sizeof(parsed->twophase_gid) */
                size_of::<[c_char; GIDSIZE as usize]>() as _,
            );
            data = data.wrapping_add(strlen(data).wrapping_add(1));
        }
    }

    /* Note: no alignment is guaranteed after this point */

    if ((*parsed).xinfo & XACT_XINFO_HAS_ORIGIN) != 0 {
        let mut xl_origin: MaybeUninit<xl_xact_origin> = MaybeUninit::uninit();

        /* no alignment is guaranteed, so copy onto stack */
        memcpy(
            xl_origin.as_mut_ptr() as *mut c_void,
            data as *const c_void,
            size_of::<xl_xact_origin>(),
        );

        (*parsed).origin_lsn = (*xl_origin.as_ptr()).origin_lsn;
        (*parsed).origin_timestamp = (*xl_origin.as_ptr()).origin_timestamp;

        data = data.wrapping_add(size_of::<xl_xact_origin>());
    }
}

/*
 * ParsePrepareRecord
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
#[allow(unused_assignments)] /* the C's last advance of bufptr is never read */
pub unsafe extern "C" fn ParsePrepareRecord(
    info: uint8,
    xlrec: *mut xl_xact_prepare,
    parsed: *mut xl_xact_parsed_prepare,
) {
    let mut bufptr: *mut c_char;

    bufptr = xlrec
        .cast::<c_char>()
        .wrapping_add(MAXALIGN(size_of::<xl_xact_prepare>()));

    memset(
        parsed as *mut c_void,
        0,
        size_of::<xl_xact_parsed_prepare>(),
    );

    (*parsed).xact_time = (*xlrec).prepared_at;
    (*parsed).origin_lsn = (*xlrec).origin_lsn;
    (*parsed).origin_timestamp = (*xlrec).origin_timestamp;
    (*parsed).twophase_xid = (*xlrec).xid;
    (*parsed).dbId = (*xlrec).database;
    (*parsed).nsubxacts = (*xlrec).nsubxacts;
    (*parsed).nrels = (*xlrec).ncommitrels;
    (*parsed).nabortrels = (*xlrec).nabortrels;
    (*parsed).nstats = (*xlrec).ncommitstats;
    (*parsed).nabortstats = (*xlrec).nabortstats;
    (*parsed).nmsgs = (*xlrec).ninvalmsgs;

    strncpy(
        (&raw mut (*parsed).twophase_gid).cast::<c_char>(),
        bufptr,
        (*xlrec).gidlen as usize,
    );
    bufptr = bufptr.wrapping_add(MAXALIGN((*xlrec).gidlen as usize));

    (*parsed).subxacts = bufptr as *mut TransactionId;
    bufptr = bufptr.wrapping_add(MAXALIGN(
        ((*xlrec).nsubxacts as usize).wrapping_mul(size_of::<TransactionId>()),
    ));

    (*parsed).xlocators = bufptr as *mut RelFileLocator;
    bufptr = bufptr.wrapping_add(MAXALIGN(
        ((*xlrec).ncommitrels as usize).wrapping_mul(size_of::<RelFileLocator>()),
    ));

    (*parsed).abortlocators = bufptr as *mut RelFileLocator;
    bufptr = bufptr.wrapping_add(MAXALIGN(
        ((*xlrec).nabortrels as usize).wrapping_mul(size_of::<RelFileLocator>()),
    ));

    (*parsed).stats = bufptr as *mut xl_xact_stats_item;
    bufptr = bufptr.wrapping_add(MAXALIGN(
        ((*xlrec).ncommitstats as usize).wrapping_mul(size_of::<xl_xact_stats_item>()),
    ));

    (*parsed).abortstats = bufptr as *mut xl_xact_stats_item;
    bufptr = bufptr.wrapping_add(MAXALIGN(
        ((*xlrec).nabortstats as usize).wrapping_mul(size_of::<xl_xact_stats_item>()),
    ));

    (*parsed).msgs = bufptr as *mut SharedInvalidationMessage;
    bufptr = bufptr.wrapping_add(MAXALIGN(
        ((*xlrec).ninvalmsgs as usize).wrapping_mul(size_of::<SharedInvalidationMessage>()),
    ));
}

unsafe fn xact_desc_relations(
    buf: StringInfo,
    label: *mut c_char,
    nrels: c_int,
    xlocators: *mut RelFileLocator,
) {
    let mut i: c_int;

    if nrels > 0 {
        appendStringInfo!(buf, "; %s:", label);
        i = 0;
        while i < nrels {
            appendStringInfo!(
                buf,
                " %s",
                relpathperm(*xlocators.offset(i as isize), MAIN_FORKNUM)
                    .str_
                    .as_ptr()
            );
            i += 1;
        }
    }
}

unsafe fn xact_desc_subxacts(buf: StringInfo, nsubxacts: c_int, subxacts: *mut TransactionId) {
    let mut i: c_int;

    if nsubxacts > 0 {
        appendStringInfoString(buf, c"; subxacts:".as_ptr());
        i = 0;
        while i < nsubxacts {
            appendStringInfo!(buf, " %u", *subxacts.offset(i as isize));
            i += 1;
        }
    }
}

unsafe fn xact_desc_stats(
    buf: StringInfo,
    label: *const c_char,
    ndropped: c_int,
    dropped_stats: *mut xl_xact_stats_item,
) {
    let mut i: c_int;

    if ndropped > 0 {
        appendStringInfo!(buf, "; %sdropped stats:", label);
        i = 0;
        while i < ndropped {
            let item: *mut xl_xact_stats_item = dropped_stats.offset(i as isize);
            let objid: uint64 = (((*item).objid_hi as uint64) << 32) | (*item).objid_lo as uint64;

            appendStringInfo!(buf, " %d/%u/%llu", (*item).kind, (*item).dboid, objid);
            i += 1;
        }
    }
}

unsafe fn xact_desc_commit(
    buf: StringInfo,
    info: uint8,
    xlrec: *mut xl_xact_commit,
    origin_id: ReplOriginId,
) {
    let mut parsed: MaybeUninit<xl_xact_parsed_commit> = MaybeUninit::uninit();

    ParseCommitRecord(info, xlrec, parsed.as_mut_ptr());
    let parsed: *mut xl_xact_parsed_commit = parsed.as_mut_ptr();

    /* If this is a prepared xact, show the xid of the original xact */
    if TransactionIdIsValid((*parsed).twophase_xid) {
        appendStringInfo!(buf, "%u: ", (*parsed).twophase_xid);
    }

    appendStringInfoString(buf, timestamptz_to_str((*xlrec).xact_time));

    xact_desc_relations(
        buf,
        c"rels".as_ptr().cast_mut(),
        (*parsed).nrels,
        (*parsed).xlocators,
    );
    xact_desc_subxacts(buf, (*parsed).nsubxacts, (*parsed).subxacts);
    xact_desc_stats(buf, c"".as_ptr(), (*parsed).nstats, (*parsed).stats);

    standby_desc_invalidations(
        buf,
        (*parsed).nmsgs,
        (*parsed).msgs,
        (*parsed).dbId,
        (*parsed).tsId,
        XactCompletionRelcacheInitFileInval((*parsed).xinfo),
    );

    if XactCompletionApplyFeedback((*parsed).xinfo) {
        appendStringInfoString(buf, c"; apply_feedback".as_ptr());
    }

    if XactCompletionForceSyncCommit((*parsed).xinfo) {
        appendStringInfoString(buf, c"; sync".as_ptr());
    }

    if ((*parsed).xinfo & XACT_XINFO_HAS_ORIGIN) != 0 {
        appendStringInfo!(
            buf,
            "; origin: node %u, lsn %X/%08X, at %s",
            origin_id as c_uint,
            /* LSN_FORMAT_ARGS(parsed.origin_lsn) */
            ((*parsed).origin_lsn >> 32) as uint32,
            (*parsed).origin_lsn as uint32,
            timestamptz_to_str((*parsed).origin_timestamp)
        );
    }
}

unsafe fn xact_desc_abort(
    buf: StringInfo,
    info: uint8,
    xlrec: *mut xl_xact_abort,
    origin_id: ReplOriginId,
) {
    let mut parsed: MaybeUninit<xl_xact_parsed_abort> = MaybeUninit::uninit();

    ParseAbortRecord(info, xlrec, parsed.as_mut_ptr());
    let parsed: *mut xl_xact_parsed_abort = parsed.as_mut_ptr();

    /* If this is a prepared xact, show the xid of the original xact */
    if TransactionIdIsValid((*parsed).twophase_xid) {
        appendStringInfo!(buf, "%u: ", (*parsed).twophase_xid);
    }

    appendStringInfoString(buf, timestamptz_to_str((*xlrec).xact_time));

    xact_desc_relations(
        buf,
        c"rels".as_ptr().cast_mut(),
        (*parsed).nrels,
        (*parsed).xlocators,
    );
    xact_desc_subxacts(buf, (*parsed).nsubxacts, (*parsed).subxacts);

    if ((*parsed).xinfo & XACT_XINFO_HAS_ORIGIN) != 0 {
        appendStringInfo!(
            buf,
            "; origin: node %u, lsn %X/%08X, at %s",
            origin_id as c_uint,
            /* LSN_FORMAT_ARGS(parsed.origin_lsn) */
            ((*parsed).origin_lsn >> 32) as uint32,
            (*parsed).origin_lsn as uint32,
            timestamptz_to_str((*parsed).origin_timestamp)
        );
    }

    xact_desc_stats(buf, c"".as_ptr(), (*parsed).nstats, (*parsed).stats);
}

unsafe fn xact_desc_prepare(
    buf: StringInfo,
    info: uint8,
    xlrec: *mut xl_xact_prepare,
    origin_id: ReplOriginId,
) {
    let mut parsed: MaybeUninit<xl_xact_parsed_prepare> = MaybeUninit::uninit();

    ParsePrepareRecord(info, xlrec, parsed.as_mut_ptr());
    let parsed: *mut xl_xact_parsed_prepare = parsed.as_mut_ptr();

    appendStringInfo!(
        buf,
        "gid %s: ",
        (&raw mut (*parsed).twophase_gid).cast::<c_char>()
    );
    appendStringInfoString(buf, timestamptz_to_str((*parsed).xact_time));

    xact_desc_relations(
        buf,
        c"rels(commit)".as_ptr().cast_mut(),
        (*parsed).nrels,
        (*parsed).xlocators,
    );
    xact_desc_relations(
        buf,
        c"rels(abort)".as_ptr().cast_mut(),
        (*parsed).nabortrels,
        (*parsed).abortlocators,
    );
    xact_desc_stats(buf, c"commit ".as_ptr(), (*parsed).nstats, (*parsed).stats);
    xact_desc_stats(
        buf,
        c"abort ".as_ptr(),
        (*parsed).nabortstats,
        (*parsed).abortstats,
    );
    xact_desc_subxacts(buf, (*parsed).nsubxacts, (*parsed).subxacts);

    standby_desc_invalidations(
        buf,
        (*parsed).nmsgs,
        (*parsed).msgs,
        (*parsed).dbId,
        (*parsed).tsId,
        (*xlrec).initfileinval,
    );

    /*
     * Check if the replication origin has been set in this record in the same
     * way as PrepareRedoAdd().
     */
    if origin_id as c_int != InvalidReplOriginId {
        appendStringInfo!(
            buf,
            "; origin: node %u, lsn %X/%08X, at %s",
            origin_id as c_uint,
            /* LSN_FORMAT_ARGS(parsed.origin_lsn) */
            ((*parsed).origin_lsn >> 32) as uint32,
            (*parsed).origin_lsn as uint32,
            timestamptz_to_str((*parsed).origin_timestamp)
        );
    }
}

unsafe fn xact_desc_assignment(buf: StringInfo, xlrec: *mut xl_xact_assignment) {
    let mut i: c_int;

    appendStringInfoString(buf, c"subxacts:".as_ptr());

    i = 0;
    while i < (*xlrec).nsubxacts {
        appendStringInfo!(
            buf,
            " %u",
            *(&raw mut (*xlrec).xsub)
                .cast::<TransactionId>()
                .offset(i as isize)
        );
        i += 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xact_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & XLOG_XACT_OPMASK) as uint8;

    if info as c_int == XLOG_XACT_COMMIT || info as c_int == XLOG_XACT_COMMIT_PREPARED {
        let xlrec: *mut xl_xact_commit = rec as *mut xl_xact_commit;

        xact_desc_commit(buf, XLogRecGetInfo(record), xlrec, XLogRecGetOrigin(record));
    } else if info as c_int == XLOG_XACT_ABORT || info as c_int == XLOG_XACT_ABORT_PREPARED {
        let xlrec: *mut xl_xact_abort = rec as *mut xl_xact_abort;

        xact_desc_abort(buf, XLogRecGetInfo(record), xlrec, XLogRecGetOrigin(record));
    } else if info as c_int == XLOG_XACT_PREPARE {
        let xlrec: *mut xl_xact_prepare = rec as *mut xl_xact_prepare;

        xact_desc_prepare(buf, XLogRecGetInfo(record), xlrec, XLogRecGetOrigin(record));
    } else if info as c_int == XLOG_XACT_ASSIGNMENT {
        let xlrec: *mut xl_xact_assignment = rec as *mut xl_xact_assignment;

        /*
         * Note that we ignore the WAL record's xid, since we're more
         * interested in the top-level xid that issued the record and which
         * xids are being reported here.
         */
        appendStringInfo!(buf, "xtop %u: ", (*xlrec).xtop);
        xact_desc_assignment(buf, xlrec);
    } else if info as c_int == XLOG_XACT_INVALIDATIONS {
        let xlrec: *mut xl_xact_invals = rec as *mut xl_xact_invals;

        standby_desc_invalidations(
            buf,
            (*xlrec).nmsgs,
            (&raw mut (*xlrec).msgs).cast::<SharedInvalidationMessage>(),
            InvalidOid,
            InvalidOid,
            false,
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xact_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    match info as c_int & XLOG_XACT_OPMASK {
        XLOG_XACT_COMMIT => {
            id = c"COMMIT".as_ptr();
        }
        XLOG_XACT_PREPARE => {
            id = c"PREPARE".as_ptr();
        }
        XLOG_XACT_ABORT => {
            id = c"ABORT".as_ptr();
        }
        XLOG_XACT_COMMIT_PREPARED => {
            id = c"COMMIT_PREPARED".as_ptr();
        }
        XLOG_XACT_ABORT_PREPARED => {
            id = c"ABORT_PREPARED".as_ptr();
        }
        XLOG_XACT_ASSIGNMENT => {
            id = c"ASSIGNMENT".as_ptr();
        }
        XLOG_XACT_INVALIDATIONS => {
            id = c"INVALIDATION".as_ptr();
        }
        _ => {}
    }

    id
}

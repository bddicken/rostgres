/*-------------------------------------------------------------------------
 *
 * standbydesc.rs
 *	  rmgr descriptor routines for storage/ipc/standby.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/standbydesc.rs
 *
 * Ported from standbydesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(standby_desc(_, _));
pg_check_decl!(standby_identify(_));
pg_check_decl!(standby_desc_invalidations(_, _, _, _, _, _));

unsafe fn standby_desc_running_xacts(buf: StringInfo, xlrec: *mut xl_running_xacts) {
    let mut i: c_int;
    let xids: *mut TransactionId = (&raw mut (*xlrec).xids).cast::<TransactionId>();

    appendStringInfo!(
        buf,
        "nextXid %u latestCompletedXid %u oldestRunningXid %u",
        (*xlrec).nextXid,
        (*xlrec).latestCompletedXid,
        (*xlrec).oldestRunningXid
    );
    if (*xlrec).xcnt > 0 {
        appendStringInfo!(buf, "; %d xacts:", (*xlrec).xcnt);
        i = 0;
        while i < (*xlrec).xcnt {
            appendStringInfo!(buf, " %u", *xids.offset(i as isize));
            i += 1;
        }
    }

    if (*xlrec).subxid_overflow {
        appendStringInfoString(buf, c"; subxid overflowed".as_ptr());
    }

    if (*xlrec).subxcnt > 0 {
        appendStringInfo!(buf, "; %d subxacts:", (*xlrec).subxcnt);
        i = 0;
        while i < (*xlrec).subxcnt {
            /* xlrec->xcnt + i: an int sum, as in the C */
            appendStringInfo!(
                buf,
                " %u",
                *xids.offset((*xlrec).xcnt.wrapping_add(i) as isize)
            );
            i += 1;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn standby_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    if info as c_int == XLOG_STANDBY_LOCK {
        let xlrec: *mut xl_standby_locks = rec as *mut xl_standby_locks;
        let mut i: c_int;
        let locks: *mut xl_standby_lock = (&raw mut (*xlrec).locks).cast::<xl_standby_lock>();

        i = 0;
        while i < (*xlrec).nlocks {
            appendStringInfo!(
                buf,
                "xid %u db %u rel %u ",
                (*locks.offset(i as isize)).xid,
                (*locks.offset(i as isize)).dbOid,
                (*locks.offset(i as isize)).relOid
            );
            i += 1;
        }
    } else if info as c_int == XLOG_RUNNING_XACTS {
        let xlrec: *mut xl_running_xacts = rec as *mut xl_running_xacts;

        standby_desc_running_xacts(buf, xlrec);
    } else if info as c_int == XLOG_INVALIDATIONS {
        let xlrec: *mut xl_invalidations = rec as *mut xl_invalidations;

        standby_desc_invalidations(
            buf,
            (*xlrec).nmsgs,
            (&raw mut (*xlrec).msgs).cast::<SharedInvalidationMessage>(),
            (*xlrec).dbId,
            (*xlrec).tsId,
            (*xlrec).relcacheInitFileInval,
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn standby_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    match info as c_int & !XLR_INFO_MASK {
        XLOG_STANDBY_LOCK => {
            id = c"LOCK".as_ptr();
        }
        XLOG_RUNNING_XACTS => {
            id = c"RUNNING_XACTS".as_ptr();
        }
        XLOG_INVALIDATIONS => {
            id = c"INVALIDATIONS".as_ptr();
        }
        _ => {}
    }

    id
}

/* also used by non-standby records having analogous invalidation fields */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn standby_desc_invalidations(
    buf: StringInfo,
    nmsgs: c_int,
    msgs: *mut SharedInvalidationMessage,
    dbId: Oid,
    tsId: Oid,
    relcacheInitFileInval: bool,
) {
    let mut i: c_int;

    /* Do nothing if there are no invalidation messages */
    if nmsgs <= 0 {
        return;
    }

    if relcacheInitFileInval {
        appendStringInfo!(
            buf,
            "; relcache init file inval dbid %u tsid %u",
            dbId,
            tsId
        );
    }

    appendStringInfoString(buf, c"; inval msgs:".as_ptr());
    i = 0;
    while i < nmsgs {
        let msg: *mut SharedInvalidationMessage = msgs.offset(i as isize);

        /* msg->id is an int8, promoted to int */
        if (*msg).id >= 0 {
            appendStringInfo!(buf, " catcache %d", (*msg).id as c_int);
        } else if (*msg).id as c_int == SHAREDINVALCATALOG_ID {
            appendStringInfo!(buf, " catalog %u", (*msg).cat.catId);
        } else if (*msg).id as c_int == SHAREDINVALRELCACHE_ID {
            appendStringInfo!(buf, " relcache %u", (*msg).rc.relId);
        }
        /* not expected, but print something anyway */
        else if (*msg).id as c_int == SHAREDINVALSMGR_ID {
            appendStringInfoString(buf, c" smgr".as_ptr());
        }
        /* not expected, but print something anyway */
        else if (*msg).id as c_int == SHAREDINVALRELMAP_ID {
            appendStringInfo!(buf, " relmap db %u", (*msg).rm.dbId);
        } else if (*msg).id as c_int == SHAREDINVALSNAPSHOT_ID {
            appendStringInfo!(buf, " snapshot %u", (*msg).sn.relId);
        } else if (*msg).id as c_int == SHAREDINVALRELSYNC_ID {
            appendStringInfo!(buf, " relsync %u", (*msg).rs.relid);
        } else {
            appendStringInfo!(buf, " unrecognized id %d", (*msg).id as c_int);
        }
        i += 1;
    }
}

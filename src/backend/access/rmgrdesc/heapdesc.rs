/*-------------------------------------------------------------------------
 *
 * heapdesc.rs
 *	  rmgr descriptor routines for access/heap/heapam.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/heapdesc.rs
 *
 * Ported from heapdesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::{null, null_mut};

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(heap_xlog_deserialize_prune_and_freeze(
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _
));
pg_check_decl!(heap_desc(_, _));
pg_check_decl!(heap2_desc(_, _));
pg_check_decl!(heap_identify(_));
pg_check_decl!(heap2_identify(_));

/*
 * NOTE: "keyname" argument cannot have trailing spaces or punctuation
 * characters
 */
unsafe fn infobits_desc(buf: StringInfo, infobits: uint8, keyname: *const c_char) {
    appendStringInfo!(buf, "%s: [", keyname);

    Assert!(*(*buf).data.offset(((*buf).len - 1) as isize) != b' ' as c_char);

    if (infobits as c_int & XLHL_XMAX_IS_MULTI) != 0 {
        appendStringInfoString(buf, c"IS_MULTI, ".as_ptr());
    }
    if (infobits as c_int & XLHL_XMAX_LOCK_ONLY) != 0 {
        appendStringInfoString(buf, c"LOCK_ONLY, ".as_ptr());
    }
    if (infobits as c_int & XLHL_XMAX_EXCL_LOCK) != 0 {
        appendStringInfoString(buf, c"EXCL_LOCK, ".as_ptr());
    }
    if (infobits as c_int & XLHL_XMAX_KEYSHR_LOCK) != 0 {
        appendStringInfoString(buf, c"KEYSHR_LOCK, ".as_ptr());
    }
    if (infobits as c_int & XLHL_KEYS_UPDATED) != 0 {
        appendStringInfoString(buf, c"KEYS_UPDATED, ".as_ptr());
    }

    if *(*buf).data.offset(((*buf).len - 1) as isize) == b' ' as c_char {
        /* Truncate-away final unneeded ", "  */
        Assert!(*(*buf).data.offset(((*buf).len - 2) as isize) == b',' as c_char);
        (*buf).len -= 2;
        *(*buf).data.offset((*buf).len as isize) = b'\0' as c_char;
    }

    appendStringInfoChar(buf, b']' as c_char);
}

unsafe fn truncate_flags_desc(buf: StringInfo, flags: uint8) {
    appendStringInfoString(buf, c"flags: [".as_ptr());

    if (flags as c_int & XLH_TRUNCATE_CASCADE) != 0 {
        appendStringInfoString(buf, c"CASCADE, ".as_ptr());
    }
    if (flags as c_int & XLH_TRUNCATE_RESTART_SEQS) != 0 {
        appendStringInfoString(buf, c"RESTART_SEQS, ".as_ptr());
    }

    if *(*buf).data.offset(((*buf).len - 1) as isize) == b' ' as c_char {
        /* Truncate-away final unneeded ", "  */
        Assert!(*(*buf).data.offset(((*buf).len - 2) as isize) == b',' as c_char);
        (*buf).len -= 2;
        *(*buf).data.offset((*buf).len as isize) = b'\0' as c_char;
    }

    appendStringInfoChar(buf, b']' as c_char);
}

#[allow(unused_variables)]
unsafe extern "C" fn plan_elem_desc(buf: StringInfo, plan: *mut c_void, data: *mut c_void) {
    let new_plan: *mut xlhp_freeze_plan = plan as *mut xlhp_freeze_plan;
    let offsets: *mut *mut OffsetNumber = data as *mut *mut OffsetNumber;

    /* the uint16 fields are promoted to int */
    appendStringInfo!(
        buf,
        "{ xmax: %u, infomask: %u, infomask2: %u, ntuples: %u",
        (*new_plan).xmax,
        (*new_plan).t_infomask as c_uint,
        (*new_plan).t_infomask2 as c_uint,
        (*new_plan).ntuples as c_uint
    );

    appendStringInfoString(buf, c", offsets:".as_ptr());
    array_desc(
        buf,
        *offsets as *mut c_void,
        size_of::<OffsetNumber>(),
        (*new_plan).ntuples as c_int,
        Some(offset_elem_desc),
        null_mut(),
    );

    *offsets = (*offsets).wrapping_add((*new_plan).ntuples as usize);

    appendStringInfoString(buf, c" }".as_ptr());
}

/*
 * Given a MAXALIGNed buffer returned by XLogRecGetBlockData() and pointed to
 * by cursor and any xl_heap_prune flags, deserialize the arrays of
 * OffsetNumbers contained in an XLOG_HEAP2_PRUNE_* record.
 *
 * This is in heapdesc.c so it can be shared between heap2_redo and heap2_desc
 * code, the latter of which is used in frontend (pg_waldump) code.
 */
/*
 * The cursor moves with wrapping_add, as for the data pointers of
 * xactdesc.rs; each count is an int multiplied by a size_t, in size_t.
 */
#[unsafe(no_mangle)]
#[allow(unused_assignments)] /* the C's last advance of cursor is never read */
pub unsafe extern "C" fn heap_xlog_deserialize_prune_and_freeze(
    mut cursor: *mut c_char,
    flags: uint16,
    nplans: *mut c_int,
    plans: *mut *mut xlhp_freeze_plan,
    frz_offsets: *mut *mut OffsetNumber,
    nredirected: *mut c_int,
    redirected: *mut *mut OffsetNumber,
    ndead: *mut c_int,
    nowdead: *mut *mut OffsetNumber,
    nunused: *mut c_int,
    nowunused: *mut *mut OffsetNumber,
) {
    if (flags as c_int & XLHP_HAS_FREEZE_PLANS) != 0 {
        let freeze_plans: *mut xlhp_freeze_plans = cursor as *mut xlhp_freeze_plans;

        *nplans = (*freeze_plans).nplans as c_int;
        Assert!(*nplans > 0);
        *plans = (&raw mut (*freeze_plans).plans).cast::<xlhp_freeze_plan>();

        cursor = cursor.wrapping_add(offset_of!(xlhp_freeze_plans, plans));
        cursor = cursor.wrapping_add(size_of::<xlhp_freeze_plan>().wrapping_mul(*nplans as usize));
    } else {
        *nplans = 0;
        *plans = null_mut();
    }

    if (flags as c_int & XLHP_HAS_REDIRECTIONS) != 0 {
        let subrecord: *mut xlhp_prune_items = cursor as *mut xlhp_prune_items;

        *nredirected = (*subrecord).ntargets as c_int;
        Assert!(*nredirected > 0);
        *redirected = (&raw mut (*subrecord).data).cast::<OffsetNumber>();

        cursor = cursor.wrapping_add(offset_of!(xlhp_prune_items, data));
        cursor =
            cursor.wrapping_add(size_of::<[OffsetNumber; 2]>().wrapping_mul(*nredirected as usize));
    } else {
        *nredirected = 0;
        *redirected = null_mut();
    }

    if (flags as c_int & XLHP_HAS_DEAD_ITEMS) != 0 {
        let subrecord: *mut xlhp_prune_items = cursor as *mut xlhp_prune_items;

        *ndead = (*subrecord).ntargets as c_int;
        Assert!(*ndead > 0);
        *nowdead = (&raw mut (*subrecord).data).cast::<OffsetNumber>();

        cursor = cursor.wrapping_add(offset_of!(xlhp_prune_items, data));
        cursor = cursor.wrapping_add(size_of::<OffsetNumber>().wrapping_mul(*ndead as usize));
    } else {
        *ndead = 0;
        *nowdead = null_mut();
    }

    if (flags as c_int & XLHP_HAS_NOW_UNUSED_ITEMS) != 0 {
        let subrecord: *mut xlhp_prune_items = cursor as *mut xlhp_prune_items;

        *nunused = (*subrecord).ntargets as c_int;
        Assert!(*nunused > 0);
        *nowunused = (&raw mut (*subrecord).data).cast::<OffsetNumber>();

        cursor = cursor.wrapping_add(offset_of!(xlhp_prune_items, data));
        cursor = cursor.wrapping_add(size_of::<OffsetNumber>().wrapping_mul(*nunused as usize));
    } else {
        *nunused = 0;
        *nowunused = null_mut();
    }

    *frz_offsets = cursor as *mut OffsetNumber;
}

#[unsafe(no_mangle)]
#[allow(clippy::if_same_then_else)] /* the C's UPDATE and HOT_UPDATE branches are the same code */
pub unsafe extern "C" fn heap_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let mut info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    info = (info as c_int & XLOG_HEAP_OPMASK) as uint8;
    if info as c_int == XLOG_HEAP_INSERT {
        let xlrec: *mut xl_heap_insert = rec as *mut xl_heap_insert;

        appendStringInfo!(
            buf,
            "off: %u, flags: 0x%02X",
            (*xlrec).offnum as c_uint,
            (*xlrec).flags as c_uint
        );
    } else if info as c_int == XLOG_HEAP_DELETE {
        let xlrec: *mut xl_heap_delete = rec as *mut xl_heap_delete;

        appendStringInfo!(
            buf,
            "xmax: %u, off: %u, ",
            (*xlrec).xmax,
            (*xlrec).offnum as c_uint
        );
        infobits_desc(buf, (*xlrec).infobits_set, c"infobits".as_ptr());
        appendStringInfo!(buf, ", flags: 0x%02X", (*xlrec).flags as c_uint);
    } else if info as c_int == XLOG_HEAP_UPDATE {
        let xlrec: *mut xl_heap_update = rec as *mut xl_heap_update;

        appendStringInfo!(
            buf,
            "old_xmax: %u, old_off: %u, ",
            (*xlrec).old_xmax,
            (*xlrec).old_offnum as c_uint
        );
        infobits_desc(buf, (*xlrec).old_infobits_set, c"old_infobits".as_ptr());
        appendStringInfo!(
            buf,
            ", flags: 0x%02X, new_xmax: %u, new_off: %u",
            (*xlrec).flags as c_uint,
            (*xlrec).new_xmax,
            (*xlrec).new_offnum as c_uint
        );
    } else if info as c_int == XLOG_HEAP_HOT_UPDATE {
        let xlrec: *mut xl_heap_update = rec as *mut xl_heap_update;

        appendStringInfo!(
            buf,
            "old_xmax: %u, old_off: %u, ",
            (*xlrec).old_xmax,
            (*xlrec).old_offnum as c_uint
        );
        infobits_desc(buf, (*xlrec).old_infobits_set, c"old_infobits".as_ptr());
        appendStringInfo!(
            buf,
            ", flags: 0x%02X, new_xmax: %u, new_off: %u",
            (*xlrec).flags as c_uint,
            (*xlrec).new_xmax,
            (*xlrec).new_offnum as c_uint
        );
    } else if info as c_int == XLOG_HEAP_TRUNCATE {
        let xlrec: *mut xl_heap_truncate = rec as *mut xl_heap_truncate;

        truncate_flags_desc(buf, (*xlrec).flags);
        appendStringInfo!(buf, ", nrelids: %u", (*xlrec).nrelids);
        appendStringInfoString(buf, c", relids:".as_ptr());
        /* (the uint32 nrelids is converted to the int parameter) */
        array_desc(
            buf,
            (&raw mut (*xlrec).relids).cast::<c_void>(),
            size_of::<Oid>(),
            (*xlrec).nrelids as c_int,
            Some(oid_elem_desc),
            null_mut(),
        );
    } else if info as c_int == XLOG_HEAP_CONFIRM {
        let xlrec: *mut xl_heap_confirm = rec as *mut xl_heap_confirm;

        appendStringInfo!(buf, "off: %u", (*xlrec).offnum as c_uint);
    } else if info as c_int == XLOG_HEAP_LOCK {
        let xlrec: *mut xl_heap_lock = rec as *mut xl_heap_lock;

        appendStringInfo!(
            buf,
            "xmax: %u, off: %u, ",
            (*xlrec).xmax,
            (*xlrec).offnum as c_uint
        );
        infobits_desc(buf, (*xlrec).infobits_set, c"infobits".as_ptr());
        appendStringInfo!(buf, ", flags: 0x%02X", (*xlrec).flags as c_uint);
    } else if info as c_int == XLOG_HEAP_INPLACE {
        let xlrec: *mut xl_heap_inplace = rec as *mut xl_heap_inplace;

        appendStringInfo!(buf, "off: %u", (*xlrec).offnum as c_uint);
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
pub unsafe extern "C" fn heap2_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let mut info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    info = (info as c_int & XLOG_HEAP_OPMASK) as uint8;
    if info as c_int == XLOG_HEAP2_PRUNE_ON_ACCESS
        || info as c_int == XLOG_HEAP2_PRUNE_VACUUM_SCAN
        || info as c_int == XLOG_HEAP2_PRUNE_VACUUM_CLEANUP
    {
        let xlrec: *mut xl_heap_prune = rec as *mut xl_heap_prune;

        if ((*xlrec).flags as c_int & XLHP_HAS_CONFLICT_HORIZON) != 0 {
            let mut conflict_xid: TransactionId = 0; /* uninitialized in the C; filled by the memcpy */

            memcpy(
                &raw mut conflict_xid as *mut c_void,
                rec.wrapping_add(SizeOfHeapPrune) as *const c_void,
                size_of::<TransactionId>(),
            );

            appendStringInfo!(buf, "snapshotConflictHorizon: %u", conflict_xid);
        }

        appendStringInfo!(
            buf,
            ", isCatalogRel: %c",
            if ((*xlrec).flags as c_int & XLHP_IS_CATALOG_REL) != 0 {
                b'T'
            } else {
                b'F'
            } as c_int
        );

        if ((*xlrec).flags as c_int & XLHP_VM_ALL_VISIBLE) != 0 {
            let mut vmflags: uint8 = VISIBILITYMAP_ALL_VISIBLE as uint8;

            if ((*xlrec).flags as c_int & XLHP_VM_ALL_FROZEN) != 0 {
                vmflags = (vmflags as c_int | VISIBILITYMAP_ALL_FROZEN) as uint8;
            }
            appendStringInfo!(buf, ", vm_flags: 0x%02X", vmflags as c_uint);
        }

        if XLogRecHasBlockData(record, 0) {
            let mut datalen: Size = 0; /* uninitialized in the C; set by XLogRecGetBlockData */
            /* uninitialized in the C; set by heap_xlog_deserialize_prune_and_freeze */
            let mut redirected: *mut OffsetNumber = null_mut();
            let mut nowdead: *mut OffsetNumber = null_mut();
            let mut nowunused: *mut OffsetNumber = null_mut();
            let mut nredirected: c_int = 0;
            let mut nunused: c_int = 0;
            let mut ndead: c_int = 0;
            let mut nplans: c_int = 0;
            let mut plans: *mut xlhp_freeze_plan = null_mut();
            let mut frz_offsets: *mut OffsetNumber = null_mut();

            let cursor: *mut c_char = XLogRecGetBlockData(record, 0, &raw mut datalen);

            heap_xlog_deserialize_prune_and_freeze(
                cursor,
                (*xlrec).flags,
                &raw mut nplans,
                &raw mut plans,
                &raw mut frz_offsets,
                &raw mut nredirected,
                &raw mut redirected,
                &raw mut ndead,
                &raw mut nowdead,
                &raw mut nunused,
                &raw mut nowunused,
            );

            /* the ints are printed with %u */
            appendStringInfo!(
                buf,
                ", nplans: %u, nredirected: %u, ndead: %u, nunused: %u",
                nplans as c_uint,
                nredirected as c_uint,
                ndead as c_uint,
                nunused as c_uint
            );

            if nplans > 0 {
                appendStringInfoString(buf, c", plans:".as_ptr());
                array_desc(
                    buf,
                    plans as *mut c_void,
                    size_of::<xlhp_freeze_plan>(),
                    nplans,
                    Some(plan_elem_desc),
                    &raw mut frz_offsets as *mut c_void,
                );
            }

            if nredirected > 0 {
                appendStringInfoString(buf, c", redirected:".as_ptr());
                array_desc(
                    buf,
                    redirected as *mut c_void,
                    size_of::<OffsetNumber>() * 2,
                    nredirected,
                    Some(redirect_elem_desc),
                    null_mut(),
                );
            }

            if ndead > 0 {
                appendStringInfoString(buf, c", dead:".as_ptr());
                array_desc(
                    buf,
                    nowdead as *mut c_void,
                    size_of::<OffsetNumber>(),
                    ndead,
                    Some(offset_elem_desc),
                    null_mut(),
                );
            }

            if nunused > 0 {
                appendStringInfoString(buf, c", unused:".as_ptr());
                array_desc(
                    buf,
                    nowunused as *mut c_void,
                    size_of::<OffsetNumber>(),
                    nunused,
                    Some(offset_elem_desc),
                    null_mut(),
                );
            }
        }
    } else if info as c_int == XLOG_HEAP2_MULTI_INSERT {
        let xlrec: *mut xl_heap_multi_insert = rec as *mut xl_heap_multi_insert;
        let isinit: bool = (XLogRecGetInfo(record) as c_int & XLOG_HEAP_INIT_PAGE) != 0;

        appendStringInfo!(
            buf,
            "ntuples: %d, flags: 0x%02X",
            (*xlrec).ntuples as c_int,
            (*xlrec).flags as c_uint
        );

        if ((*xlrec).flags as c_int & XLH_INSERT_ALL_FROZEN_SET) != 0 {
            appendStringInfo!(
                buf,
                ", vm_flags: 0x%02X",
                (VISIBILITYMAP_ALL_VISIBLE | VISIBILITYMAP_ALL_FROZEN) as c_uint
            );
        }

        if XLogRecHasBlockData(record, 0) && !isinit {
            appendStringInfoString(buf, c", offsets:".as_ptr());
            array_desc(
                buf,
                (&raw mut (*xlrec).offsets).cast::<c_void>(),
                size_of::<OffsetNumber>(),
                (*xlrec).ntuples as c_int,
                Some(offset_elem_desc),
                null_mut(),
            );
        }
    } else if info as c_int == XLOG_HEAP2_LOCK_UPDATED {
        let xlrec: *mut xl_heap_lock_updated = rec as *mut xl_heap_lock_updated;

        appendStringInfo!(
            buf,
            "xmax: %u, off: %u, ",
            (*xlrec).xmax,
            (*xlrec).offnum as c_uint
        );
        infobits_desc(buf, (*xlrec).infobits_set, c"infobits".as_ptr());
        appendStringInfo!(buf, ", flags: 0x%02X", (*xlrec).flags as c_uint);
    } else if info as c_int == XLOG_HEAP2_NEW_CID {
        let xlrec: *mut xl_heap_new_cid = rec as *mut xl_heap_new_cid;

        appendStringInfo!(
            buf,
            "rel: %u/%u/%u, tid: %u/%u",
            (*xlrec).target_locator.spcOid,
            (*xlrec).target_locator.dbOid,
            (*xlrec).target_locator.relNumber,
            ItemPointerGetBlockNumber(&raw const (*xlrec).target_tid),
            ItemPointerGetOffsetNumber(&raw const (*xlrec).target_tid) as c_uint
        );
        appendStringInfo!(
            buf,
            ", cmin: %u, cmax: %u, combo: %u",
            (*xlrec).cmin,
            (*xlrec).cmax,
            (*xlrec).combocid
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    const XLOG_HEAP_INSERT_INIT: c_int = XLOG_HEAP_INSERT | XLOG_HEAP_INIT_PAGE;
    const XLOG_HEAP_UPDATE_INIT: c_int = XLOG_HEAP_UPDATE | XLOG_HEAP_INIT_PAGE;
    const XLOG_HEAP_HOT_UPDATE_INIT: c_int = XLOG_HEAP_HOT_UPDATE | XLOG_HEAP_INIT_PAGE;
    match info as c_int & !XLR_INFO_MASK {
        XLOG_HEAP_INSERT => {
            id = c"INSERT".as_ptr();
        }
        /* XLOG_HEAP_INSERT | XLOG_HEAP_INIT_PAGE */
        XLOG_HEAP_INSERT_INIT => {
            id = c"INSERT+INIT".as_ptr();
        }
        XLOG_HEAP_DELETE => {
            id = c"DELETE".as_ptr();
        }
        XLOG_HEAP_UPDATE => {
            id = c"UPDATE".as_ptr();
        }
        /* XLOG_HEAP_UPDATE | XLOG_HEAP_INIT_PAGE */
        XLOG_HEAP_UPDATE_INIT => {
            id = c"UPDATE+INIT".as_ptr();
        }
        XLOG_HEAP_HOT_UPDATE => {
            id = c"HOT_UPDATE".as_ptr();
        }
        /* XLOG_HEAP_HOT_UPDATE | XLOG_HEAP_INIT_PAGE */
        XLOG_HEAP_HOT_UPDATE_INIT => {
            id = c"HOT_UPDATE+INIT".as_ptr();
        }
        XLOG_HEAP_TRUNCATE => {
            id = c"TRUNCATE".as_ptr();
        }
        XLOG_HEAP_CONFIRM => {
            id = c"HEAP_CONFIRM".as_ptr();
        }
        XLOG_HEAP_LOCK => {
            id = c"LOCK".as_ptr();
        }
        XLOG_HEAP_INPLACE => {
            id = c"INPLACE".as_ptr();
        }
        _ => {}
    }

    id
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap2_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    const XLOG_HEAP2_MULTI_INSERT_INIT: c_int = XLOG_HEAP2_MULTI_INSERT | XLOG_HEAP_INIT_PAGE;
    match info as c_int & !XLR_INFO_MASK {
        XLOG_HEAP2_PRUNE_ON_ACCESS => {
            id = c"PRUNE_ON_ACCESS".as_ptr();
        }
        XLOG_HEAP2_PRUNE_VACUUM_SCAN => {
            id = c"PRUNE_VACUUM_SCAN".as_ptr();
        }
        XLOG_HEAP2_PRUNE_VACUUM_CLEANUP => {
            id = c"PRUNE_VACUUM_CLEANUP".as_ptr();
        }
        XLOG_HEAP2_MULTI_INSERT => {
            id = c"MULTI_INSERT".as_ptr();
        }
        /* XLOG_HEAP2_MULTI_INSERT | XLOG_HEAP_INIT_PAGE */
        XLOG_HEAP2_MULTI_INSERT_INIT => {
            id = c"MULTI_INSERT+INIT".as_ptr();
        }
        XLOG_HEAP2_LOCK_UPDATED => {
            id = c"LOCK_UPDATED".as_ptr();
        }
        XLOG_HEAP2_NEW_CID => {
            id = c"NEW_CID".as_ptr();
        }
        XLOG_HEAP2_REWRITE => {
            id = c"REWRITE".as_ptr();
        }
        _ => {}
    }

    id
}

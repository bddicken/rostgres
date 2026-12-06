/*-------------------------------------------------------------------------
 *
 * hashdesc.rs
 *	  rmgr descriptor routines for access/hash/hash.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/hashdesc.rs
 *
 * Ported from hashdesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint};
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(hash_desc(_, _));
pg_check_decl!(hash_identify(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    match info as c_int {
        XLOG_HASH_INIT_META_PAGE => {
            let xlrec: *mut xl_hash_init_meta_page = rec as *mut xl_hash_init_meta_page;

            appendStringInfo!(
                buf,
                "num_tuples %g, procid %u, fillfactor %d",
                (*xlrec).num_tuples,
                (*xlrec).procid,
                (*xlrec).ffactor as c_int
            );
        }
        XLOG_HASH_INIT_BITMAP_PAGE => {
            let xlrec: *mut xl_hash_init_bitmap_page = rec as *mut xl_hash_init_bitmap_page;

            appendStringInfo!(buf, "bmsize %d", (*xlrec).bmsize as c_int);
        }
        XLOG_HASH_INSERT => {
            let xlrec: *mut xl_hash_insert = rec as *mut xl_hash_insert;

            appendStringInfo!(buf, "off %u", (*xlrec).offnum as c_uint);
        }
        XLOG_HASH_ADD_OVFL_PAGE => {
            let xlrec: *mut xl_hash_add_ovfl_page = rec as *mut xl_hash_add_ovfl_page;

            appendStringInfo!(
                buf,
                "bmsize %d, bmpage_found %c",
                (*xlrec).bmsize as c_int,
                if (*xlrec).bmpage_found { b'T' } else { b'F' } as c_int
            );
        }
        XLOG_HASH_SPLIT_ALLOCATE_PAGE => {
            let xlrec: *mut xl_hash_split_allocate_page = rec as *mut xl_hash_split_allocate_page;

            appendStringInfo!(
                buf,
                "new_bucket %u, old_bucket_flag %u, new_bucket_flag %u, meta_page_masks_updated %c, issplitpoint_changed %c",
                (*xlrec).new_bucket,
                (*xlrec).old_bucket_flag as c_uint,
                (*xlrec).new_bucket_flag as c_uint,
                if ((*xlrec).flags as c_int & XLH_SPLIT_META_UPDATE_MASKS) != 0 {
                    b'T'
                } else {
                    b'F'
                } as c_int,
                if ((*xlrec).flags as c_int & XLH_SPLIT_META_UPDATE_SPLITPOINT) != 0 {
                    b'T'
                } else {
                    b'F'
                } as c_int
            );
        }
        XLOG_HASH_SPLIT_COMPLETE => {
            let xlrec: *mut xl_hash_split_complete = rec as *mut xl_hash_split_complete;

            appendStringInfo!(
                buf,
                "old_bucket_flag %u, new_bucket_flag %u",
                (*xlrec).old_bucket_flag as c_uint,
                (*xlrec).new_bucket_flag as c_uint
            );
        }
        XLOG_HASH_MOVE_PAGE_CONTENTS => {
            let xlrec: *mut xl_hash_move_page_contents = rec as *mut xl_hash_move_page_contents;

            appendStringInfo!(
                buf,
                "ntups %d, is_primary %c",
                (*xlrec).ntups as c_int,
                if (*xlrec).is_prim_bucket_same_wrt {
                    b'T'
                } else {
                    b'F'
                } as c_int
            );
        }
        XLOG_HASH_SQUEEZE_PAGE => {
            let xlrec: *mut xl_hash_squeeze_page = rec as *mut xl_hash_squeeze_page;

            appendStringInfo!(
                buf,
                "prevblkno %u, nextblkno %u, ntups %d, is_primary %c, is_previous %c",
                (*xlrec).prevblkno,
                (*xlrec).nextblkno,
                (*xlrec).ntups as c_int,
                if (*xlrec).is_prim_bucket_same_wrt {
                    b'T'
                } else {
                    b'F'
                } as c_int,
                if (*xlrec).is_prev_bucket_same_wrt {
                    b'T'
                } else {
                    b'F'
                } as c_int
            );
        }
        XLOG_HASH_DELETE => {
            let xlrec: *mut xl_hash_delete = rec as *mut xl_hash_delete;

            appendStringInfo!(
                buf,
                "clear_dead_marking %c, is_primary %c",
                if (*xlrec).clear_dead_marking {
                    b'T'
                } else {
                    b'F'
                } as c_int,
                if (*xlrec).is_primary_bucket_page {
                    b'T'
                } else {
                    b'F'
                } as c_int
            );
        }
        XLOG_HASH_UPDATE_META_PAGE => {
            let xlrec: *mut xl_hash_update_meta_page = rec as *mut xl_hash_update_meta_page;

            appendStringInfo!(buf, "ntuples %g", (*xlrec).ntuples);
        }
        XLOG_HASH_VACUUM_ONE_PAGE => {
            let xlrec: *mut xl_hash_vacuum_one_page = rec as *mut xl_hash_vacuum_one_page;

            appendStringInfo!(
                buf,
                "ntuples %d, snapshotConflictHorizon %u, isCatalogRel %c",
                (*xlrec).ntuples as c_int,
                (*xlrec).snapshotConflictHorizon,
                if (*xlrec).isCatalogRel { b'T' } else { b'F' } as c_int
            );
        }
        _ => {}
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    match info as c_int & !XLR_INFO_MASK {
        XLOG_HASH_INIT_META_PAGE => {
            id = c"INIT_META_PAGE".as_ptr();
        }
        XLOG_HASH_INIT_BITMAP_PAGE => {
            id = c"INIT_BITMAP_PAGE".as_ptr();
        }
        XLOG_HASH_INSERT => {
            id = c"INSERT".as_ptr();
        }
        XLOG_HASH_ADD_OVFL_PAGE => {
            id = c"ADD_OVFL_PAGE".as_ptr();
        }
        XLOG_HASH_SPLIT_ALLOCATE_PAGE => {
            id = c"SPLIT_ALLOCATE_PAGE".as_ptr();
        }
        XLOG_HASH_SPLIT_PAGE => {
            id = c"SPLIT_PAGE".as_ptr();
        }
        XLOG_HASH_SPLIT_COMPLETE => {
            id = c"SPLIT_COMPLETE".as_ptr();
        }
        XLOG_HASH_MOVE_PAGE_CONTENTS => {
            id = c"MOVE_PAGE_CONTENTS".as_ptr();
        }
        XLOG_HASH_SQUEEZE_PAGE => {
            id = c"SQUEEZE_PAGE".as_ptr();
        }
        XLOG_HASH_DELETE => {
            id = c"DELETE".as_ptr();
        }
        XLOG_HASH_SPLIT_CLEANUP => {
            id = c"SPLIT_CLEANUP".as_ptr();
        }
        XLOG_HASH_UPDATE_META_PAGE => {
            id = c"UPDATE_META_PAGE".as_ptr();
        }
        XLOG_HASH_VACUUM_ONE_PAGE => {
            id = c"VACUUM_ONE_PAGE".as_ptr();
        }
        _ => {}
    }

    id
}

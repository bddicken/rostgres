/*-------------------------------------------------------------------------
 *
 * nbtdesc.rs
 *	  rmgr descriptor routines for access/nbtree/nbtxlog.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/nbtdesc.rs
 *
 * Ported from nbtdesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::size_of;
use core::ptr::{null, null_mut};

use pg_sys::*;

pg_check_decl!(btree_desc(_, _));
pg_check_decl!(btree_identify(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btree_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    match info as c_int {
        XLOG_BTREE_INSERT_LEAF
        | XLOG_BTREE_INSERT_UPPER
        | XLOG_BTREE_INSERT_META
        | XLOG_BTREE_INSERT_POST => {
            let xlrec: *mut xl_btree_insert = rec as *mut xl_btree_insert;

            appendStringInfo!(buf, "off: %u", (*xlrec).offnum as c_uint);
        }
        XLOG_BTREE_SPLIT_L | XLOG_BTREE_SPLIT_R => {
            let xlrec: *mut xl_btree_split = rec as *mut xl_btree_split;

            appendStringInfo!(
                buf,
                "level: %u, firstrightoff: %d, newitemoff: %d, postingoff: %d",
                (*xlrec).level,
                (*xlrec).firstrightoff as c_int,
                (*xlrec).newitemoff as c_int,
                (*xlrec).postingoff as c_int
            );
        }
        XLOG_BTREE_DEDUP => {
            let xlrec: *mut xl_btree_dedup = rec as *mut xl_btree_dedup;

            appendStringInfo!(buf, "nintervals: %u", (*xlrec).nintervals as c_uint);
        }
        XLOG_BTREE_VACUUM => {
            let xlrec: *mut xl_btree_vacuum = rec as *mut xl_btree_vacuum;

            appendStringInfo!(
                buf,
                "ndeleted: %u, nupdated: %u",
                (*xlrec).ndeleted as c_uint,
                (*xlrec).nupdated as c_uint
            );

            if XLogRecHasBlockData(record, 0) {
                delvacuum_desc(
                    buf,
                    XLogRecGetBlockData(record, 0, null_mut()),
                    (*xlrec).ndeleted,
                    (*xlrec).nupdated,
                );
            }
        }
        XLOG_BTREE_DELETE => {
            let xlrec: *mut xl_btree_delete = rec as *mut xl_btree_delete;

            appendStringInfo!(
                buf,
                "snapshotConflictHorizon: %u, ndeleted: %u, nupdated: %u, isCatalogRel: %c",
                (*xlrec).snapshotConflictHorizon,
                (*xlrec).ndeleted as c_uint,
                (*xlrec).nupdated as c_uint,
                if (*xlrec).isCatalogRel { b'T' } else { b'F' } as c_int
            );

            if XLogRecHasBlockData(record, 0) {
                delvacuum_desc(
                    buf,
                    XLogRecGetBlockData(record, 0, null_mut()),
                    (*xlrec).ndeleted,
                    (*xlrec).nupdated,
                );
            }
        }
        XLOG_BTREE_MARK_PAGE_HALFDEAD => {
            let xlrec: *mut xl_btree_mark_page_halfdead = rec as *mut xl_btree_mark_page_halfdead;

            appendStringInfo!(
                buf,
                "topparent: %u, leaf: %u, left: %u, right: %u",
                (*xlrec).topparent,
                (*xlrec).leafblk,
                (*xlrec).leftblk,
                (*xlrec).rightblk
            );
        }
        XLOG_BTREE_UNLINK_PAGE_META | XLOG_BTREE_UNLINK_PAGE => {
            let xlrec: *mut xl_btree_unlink_page = rec as *mut xl_btree_unlink_page;

            appendStringInfo!(
                buf,
                "left: %u, right: %u, level: %u, safexid: %u:%u, ",
                (*xlrec).leftsib,
                (*xlrec).rightsib,
                (*xlrec).level,
                EpochFromFullTransactionId((*xlrec).safexid),
                XidFromFullTransactionId((*xlrec).safexid)
            );
            appendStringInfo!(
                buf,
                "leafleft: %u, leafright: %u, leaftopparent: %u",
                (*xlrec).leafleftsib,
                (*xlrec).leafrightsib,
                (*xlrec).leaftopparent
            );
        }
        XLOG_BTREE_NEWROOT => {
            let xlrec: *mut xl_btree_newroot = rec as *mut xl_btree_newroot;

            appendStringInfo!(buf, "level: %u", (*xlrec).level);
        }
        XLOG_BTREE_REUSE_PAGE => {
            let xlrec: *mut xl_btree_reuse_page = rec as *mut xl_btree_reuse_page;

            appendStringInfo!(
                buf,
                "rel: %u/%u/%u, snapshotConflictHorizon: %u:%u, isCatalogRel: %c",
                (*xlrec).locator.spcOid,
                (*xlrec).locator.dbOid,
                (*xlrec).locator.relNumber,
                EpochFromFullTransactionId((*xlrec).snapshotConflictHorizon),
                XidFromFullTransactionId((*xlrec).snapshotConflictHorizon),
                if (*xlrec).isCatalogRel { b'T' } else { b'F' } as c_int
            );
        }
        XLOG_BTREE_META_CLEANUP => {
            let xlrec: *mut xl_btree_metadata;

            xlrec = XLogRecGetBlockData(record, 0, null_mut()) as *mut xl_btree_metadata;
            appendStringInfo!(
                buf,
                "last_cleanup_num_delpages: %u",
                (*xlrec).last_cleanup_num_delpages
            );
        }
        _ => {}
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btree_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    match info as c_int & !XLR_INFO_MASK {
        XLOG_BTREE_INSERT_LEAF => {
            id = c"INSERT_LEAF".as_ptr();
        }
        XLOG_BTREE_INSERT_UPPER => {
            id = c"INSERT_UPPER".as_ptr();
        }
        XLOG_BTREE_INSERT_META => {
            id = c"INSERT_META".as_ptr();
        }
        XLOG_BTREE_SPLIT_L => {
            id = c"SPLIT_L".as_ptr();
        }
        XLOG_BTREE_SPLIT_R => {
            id = c"SPLIT_R".as_ptr();
        }
        XLOG_BTREE_INSERT_POST => {
            id = c"INSERT_POST".as_ptr();
        }
        XLOG_BTREE_DEDUP => {
            id = c"DEDUP".as_ptr();
        }
        XLOG_BTREE_VACUUM => {
            id = c"VACUUM".as_ptr();
        }
        XLOG_BTREE_DELETE => {
            id = c"DELETE".as_ptr();
        }
        XLOG_BTREE_MARK_PAGE_HALFDEAD => {
            id = c"MARK_PAGE_HALFDEAD".as_ptr();
        }
        XLOG_BTREE_UNLINK_PAGE => {
            id = c"UNLINK_PAGE".as_ptr();
        }
        XLOG_BTREE_UNLINK_PAGE_META => {
            id = c"UNLINK_PAGE_META".as_ptr();
        }
        XLOG_BTREE_NEWROOT => {
            id = c"NEWROOT".as_ptr();
        }
        XLOG_BTREE_REUSE_PAGE => {
            id = c"REUSE_PAGE".as_ptr();
        }
        XLOG_BTREE_META_CLEANUP => {
            id = c"META_CLEANUP".as_ptr();
        }
        _ => {}
    }

    id
}

/*
 * The uint16 counts are promoted to int, and each product with a size_t is
 * computed in size_t, as in the C.
 */
unsafe fn delvacuum_desc(
    buf: StringInfo,
    block_data: *mut c_char,
    ndeleted: uint16,
    nupdated: uint16,
) {
    let deletedoffsets: *mut OffsetNumber;
    let updatedoffsets: *mut OffsetNumber;
    let mut updates: *mut xl_btree_update;

    /* Output deleted page offset number array */
    appendStringInfoString(buf, c", deleted:".as_ptr());
    deletedoffsets = block_data as *mut OffsetNumber;
    array_desc(
        buf,
        deletedoffsets as *mut c_void,
        size_of::<OffsetNumber>(),
        ndeleted as c_int,
        Some(offset_elem_desc),
        null_mut(),
    );

    /*
     * Output updates as an array of "update objects", where each element
     * contains a page offset number from updated array.  (This is not the
     * most literal representation of the underlying physical data structure
     * that we could use.  Readability seems more important here.)
     */
    appendStringInfoString(buf, c", updated: [".as_ptr());
    updatedoffsets = block_data
        .wrapping_add((ndeleted as c_int as usize).wrapping_mul(size_of::<OffsetNumber>()))
        as *mut OffsetNumber;
    updates = (updatedoffsets as *mut c_char)
        .wrapping_add((nupdated as c_int as usize).wrapping_mul(size_of::<OffsetNumber>()))
        as *mut xl_btree_update;
    let mut i: c_int = 0;
    while i < nupdated as c_int {
        let off: OffsetNumber = *updatedoffsets.offset(i as isize);

        Assert!(OffsetNumberIsValid(off));
        Assert!((*updates).ndeletedtids > 0);

        /*
         * "ptid" is the symbol name used when building each xl_btree_update's
         * array of offsets into a posting list tuple's ItemPointerData array.
         * xl_btree_update describes a subset of the existing TIDs to delete.
         */
        appendStringInfo!(
            buf,
            "{ off: %u, nptids: %u, ptids: [",
            off as c_uint,
            (*updates).ndeletedtids as c_uint
        );
        let mut p: c_int = 0;
        while p < (*updates).ndeletedtids as c_int {
            let ptid: *mut uint16;

            ptid = ((updates as *mut c_char).wrapping_add(SizeOfBtreeUpdate) as *mut uint16)
                .wrapping_offset(p as isize);
            appendStringInfo!(buf, "%u", *ptid as c_uint);

            if p < (*updates).ndeletedtids as c_int - 1 {
                appendStringInfoString(buf, c", ".as_ptr());
            }
            p += 1;
        }
        appendStringInfoString(buf, c"] }".as_ptr());
        if i < nupdated as c_int - 1 {
            appendStringInfoString(buf, c", ".as_ptr());
        }

        updates = (updates as *mut c_char).wrapping_add(SizeOfBtreeUpdate.wrapping_add(
            ((*updates).ndeletedtids as c_int as usize).wrapping_mul(size_of::<uint16>()),
        )) as *mut xl_btree_update;
        i += 1;
    }
    appendStringInfoChar(buf, b']' as c_char);
}

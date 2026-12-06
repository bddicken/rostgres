/*-------------------------------------------------------------------------
 *
 * gindesc.rs
 *	  rmgr descriptor routines for access/transam/gin/ginxlog.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/gindesc.rs
 *
 * Ported from gindesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::size_of;
use core::ptr::{null, null_mut};

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(gin_desc(_, _));
pg_check_decl!(gin_identify(_));

/*
 * walbuf moves with wrapping_add, as the data pointers of xactdesc.rs do;
 * the sizes are computed in the C's types (newsegsize is an int; nitems a
 * uint16 promoted to int, multiplied by a size_t in size_t).
 */
#[allow(unused_assignments)] /* the C initializes newsegsize where it declares it */
unsafe fn desc_recompress_leaf(buf: StringInfo, insertData: *mut ginxlogRecompressDataLeaf) {
    let mut i: c_int;
    let mut walbuf: *mut c_char =
        (insertData as *mut c_char).wrapping_add(size_of::<ginxlogRecompressDataLeaf>());

    appendStringInfo!(buf, " %d segments:", (*insertData).nactions as c_int);

    i = 0;
    while i < (*insertData).nactions as c_int {
        let a_segno: uint8 = *(walbuf as *mut uint8);
        walbuf = walbuf.wrapping_add(1);
        let a_action: uint8 = *(walbuf as *mut uint8);
        walbuf = walbuf.wrapping_add(1);
        let mut nitems: uint16 = 0;
        let mut newsegsize: c_int = 0;

        if a_action as c_int == GIN_SEGMENT_INSERT || a_action as c_int == GIN_SEGMENT_REPLACE {
            newsegsize = SizeOfGinPostingList(walbuf as *mut GinPostingList) as c_int;
            walbuf = walbuf.wrapping_add(SHORTALIGN(newsegsize as usize));
        }

        if a_action as c_int == GIN_SEGMENT_ADDITEMS {
            memcpy(
                &raw mut nitems as *mut c_void,
                walbuf as *const c_void,
                size_of::<uint16>(),
            );
            walbuf = walbuf.wrapping_add(size_of::<uint16>());
            walbuf = walbuf.wrapping_add(
                (nitems as c_int as usize).wrapping_mul(size_of::<ItemPointerData>()),
            );
        }

        match a_action as c_int {
            GIN_SEGMENT_ADDITEMS => {
                appendStringInfo!(buf, " %d (add %d items)", a_segno as c_int, nitems as c_int);
            }
            GIN_SEGMENT_DELETE => {
                appendStringInfo!(buf, " %d (delete)", a_segno as c_int);
            }
            GIN_SEGMENT_INSERT => {
                appendStringInfo!(buf, " %d (insert)", a_segno as c_int);
            }
            GIN_SEGMENT_REPLACE => {
                appendStringInfo!(buf, " %d (replace)", a_segno as c_int);
            }
            _ => {
                appendStringInfo!(
                    buf,
                    " %d unknown action %d ???",
                    a_segno as c_int,
                    a_action as c_int
                );
                /* cannot decode unrecognized actions further */
                return;
            }
        }
        i += 1;
    }
}

#[unsafe(no_mangle)]
#[allow(unused_assignments)] /* the C's last advance of payload is never read */
pub unsafe extern "C" fn gin_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    match info as c_int {
        XLOG_GIN_CREATE_PTREE => { /* no further information */ }
        XLOG_GIN_INSERT => {
            let xlrec: *mut ginxlogInsert = rec as *mut ginxlogInsert;

            appendStringInfo!(
                buf,
                "isdata: %c isleaf: %c",
                if ((*xlrec).flags as c_int & GIN_INSERT_ISDATA) != 0 {
                    b'T'
                } else {
                    b'F'
                } as c_int,
                if ((*xlrec).flags as c_int & GIN_INSERT_ISLEAF) != 0 {
                    b'T'
                } else {
                    b'F'
                } as c_int
            );
            if ((*xlrec).flags as c_int & GIN_INSERT_ISLEAF) == 0 {
                let mut payload: *mut c_char = rec.wrapping_add(size_of::<ginxlogInsert>());
                let leftChildBlkno: BlockNumber;
                let rightChildBlkno: BlockNumber;

                leftChildBlkno = BlockIdGetBlockNumber(payload as BlockId);
                payload = payload.wrapping_add(size_of::<BlockIdData>());
                rightChildBlkno = BlockIdGetBlockNumber(payload as BlockId);
                payload = payload.wrapping_add(size_of::<BlockNumber>());
                appendStringInfo!(buf, " children: %u/%u", leftChildBlkno, rightChildBlkno);
            }
            if !XLogRecHasBlockImage(record, 0) {
                let payload: *mut c_char = XLogRecGetBlockData(record, 0, null_mut());

                if ((*xlrec).flags as c_int & GIN_INSERT_ISDATA) == 0 {
                    appendStringInfo!(
                        buf,
                        " isdelete: %c",
                        if (*(payload as *mut ginxlogInsertEntry)).isDelete {
                            b'T'
                        } else {
                            b'F'
                        } as c_int
                    );
                } else if ((*xlrec).flags as c_int & GIN_INSERT_ISLEAF) != 0 {
                    desc_recompress_leaf(buf, payload as *mut ginxlogRecompressDataLeaf);
                } else {
                    let insertData: *mut ginxlogInsertDataInternal =
                        payload as *mut ginxlogInsertDataInternal;

                    appendStringInfo!(
                        buf,
                        " pitem: %u-%u/%u",
                        PostingItemGetBlockNumber(&raw const (*insertData).newitem),
                        ItemPointerGetBlockNumber(&raw const (*insertData).newitem.key),
                        ItemPointerGetOffsetNumber(&raw const (*insertData).newitem.key) as c_uint
                    );
                }
            }
        }
        XLOG_GIN_SPLIT => {
            let xlrec: *mut ginxlogSplit = rec as *mut ginxlogSplit;

            appendStringInfo!(
                buf,
                "isrootsplit: %c",
                if ((*xlrec).flags as c_int & GIN_SPLIT_ROOT) != 0 {
                    b'T'
                } else {
                    b'F'
                } as c_int
            );
            appendStringInfo!(
                buf,
                " isdata: %c isleaf: %c",
                if ((*xlrec).flags as c_int & GIN_INSERT_ISDATA) != 0 {
                    b'T'
                } else {
                    b'F'
                } as c_int,
                if ((*xlrec).flags as c_int & GIN_INSERT_ISLEAF) != 0 {
                    b'T'
                } else {
                    b'F'
                } as c_int
            );
            if (*xlrec).leftChildBlkno != InvalidBlockNumber {
                appendStringInfo!(
                    buf,
                    " children: %u/%u",
                    (*xlrec).leftChildBlkno,
                    (*xlrec).rightChildBlkno
                );
            }
        }
        XLOG_GIN_VACUUM_PAGE => { /* no further information */ }
        XLOG_GIN_VACUUM_DATA_LEAF_PAGE => {
            if !XLogRecHasBlockImage(record, 0) {
                let xlrec: *mut ginxlogVacuumDataLeafPage =
                    XLogRecGetBlockData(record, 0, null_mut()) as *mut ginxlogVacuumDataLeafPage;

                desc_recompress_leaf(buf, &raw mut (*xlrec).data);
            }
        }
        XLOG_GIN_DELETE_PAGE => { /* no further information */ }
        XLOG_GIN_UPDATE_META_PAGE => {
            let xlrec: *mut ginxlogUpdateMeta = rec as *mut ginxlogUpdateMeta;

            appendStringInfo!(buf, "ntuples: %d", (*xlrec).ntuples);
            if (*xlrec).prevTail != InvalidBlockNumber {
                appendStringInfo!(buf, " prevTail: %u", (*xlrec).prevTail);
            }
            if (*xlrec).newRightlink != InvalidBlockNumber {
                appendStringInfo!(buf, " newRightlink: %u", (*xlrec).newRightlink);
            }
        }
        XLOG_GIN_INSERT_LISTPAGE => {
            let xlrec: *mut ginxlogInsertListPage = rec as *mut ginxlogInsertListPage;

            appendStringInfo!(buf, "ntuples: %d", (*xlrec).ntuples);
            if (*xlrec).rightlink != InvalidBlockNumber {
                appendStringInfo!(buf, " rightlink: %u", (*xlrec).rightlink);
            }
        }
        XLOG_GIN_DELETE_LISTPAGE => {
            appendStringInfo!(
                buf,
                "ndeleted: %d",
                (*(rec as *mut ginxlogDeleteListPages)).ndeleted
            );
        }
        _ => {}
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    match info as c_int & !XLR_INFO_MASK {
        XLOG_GIN_CREATE_PTREE => {
            id = c"CREATE_PTREE".as_ptr();
        }
        XLOG_GIN_INSERT => {
            id = c"INSERT".as_ptr();
        }
        XLOG_GIN_SPLIT => {
            id = c"SPLIT".as_ptr();
        }
        XLOG_GIN_VACUUM_PAGE => {
            id = c"VACUUM_PAGE".as_ptr();
        }
        XLOG_GIN_VACUUM_DATA_LEAF_PAGE => {
            id = c"VACUUM_DATA_LEAF_PAGE".as_ptr();
        }
        XLOG_GIN_DELETE_PAGE => {
            id = c"DELETE_PAGE".as_ptr();
        }
        XLOG_GIN_UPDATE_META_PAGE => {
            id = c"UPDATE_META_PAGE".as_ptr();
        }
        XLOG_GIN_INSERT_LISTPAGE => {
            id = c"INSERT_LISTPAGE".as_ptr();
        }
        XLOG_GIN_DELETE_LISTPAGE => {
            id = c"DELETE_LISTPAGE".as_ptr();
        }
        _ => {}
    }

    id
}

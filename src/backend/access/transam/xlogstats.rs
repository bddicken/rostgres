/*-------------------------------------------------------------------------
 *
 * xlogstats.rs
 *		Functions for WAL Statistics
 *
 * Copyright (c) 2022-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *		src/backend/access/transam/xlogstats.rs
 *
 * Ported from xlogstats.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_int;

use pg_sys::*;

pg_check_decl!(XLogRecGetLen(_, _, _));
pg_check_decl!(XLogRecStoreStats(_, _));

/*
 * Calculate the size of a record, split into !FPI and FPI parts.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogRecGetLen(
    record: *mut XLogReaderState,
    rec_len: *mut uint32,
    fpi_len: *mut uint32,
) {
    let mut block_id: c_int;

    /*
     * Calculate the amount of FPI data in the record.
     *
     * XXX: We peek into xlogreader's private decoded backup blocks for the
     * bimg_len indicating the length of FPI data.
     */
    *fpi_len = 0;
    block_id = 0;
    while block_id <= XLogRecMaxBlockId(record) {
        if !XLogRecHasBlockRef(record, block_id) {
            block_id += 1;
            continue;
        }

        if XLogRecHasBlockImage(record, block_id) {
            *fpi_len =
                (*fpi_len).wrapping_add((*XLogRecGetBlock(record, block_id)).bimg_len as uint32);
        }
        block_id += 1;
    }

    /*
     * Calculate the length of the record as the total length - the length of
     * all the block images.
     */
    *rec_len = XLogRecGetTotalLen(record).wrapping_sub(*fpi_len);
}

/*
 * Store per-rmgr and per-record statistics for a given record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogRecStoreStats(stats: *mut XLogStats, record: *mut XLogReaderState) {
    let rmid: RmgrId;
    let mut recid: uint8;
    let mut rec_len: uint32 = 0; /* uninitialized in the C; set by XLogRecGetLen */
    let mut fpi_len: uint32 = 0; /* uninitialized in the C; set by XLogRecGetLen */

    Assert!(!stats.is_null() && !record.is_null());

    (*stats).count = (*stats).count.wrapping_add(1);

    rmid = XLogRecGetRmid(record);

    XLogRecGetLen(record, &raw mut rec_len, &raw mut fpi_len);

    /* Update per-rmgr statistics */

    let rs: *mut XLogRecStats = (&raw mut (*stats).rmgr_stats)
        .cast::<XLogRecStats>()
        .offset(rmid as isize);
    (*rs).count = (*rs).count.wrapping_add(1);
    (*rs).rec_len = (*rs).rec_len.wrapping_add(rec_len as uint64);
    (*rs).fpi_len = (*rs).fpi_len.wrapping_add(fpi_len as uint64);

    /*
     * Update per-record statistics, where the record is identified by a
     * combination of the RmgrId and the four bits of the xl_info field that
     * are the rmgr's domain (resulting in sixteen possible entries per
     * RmgrId).
     */

    recid = (XLogRecGetInfo(record) as c_int >> 4) as uint8;

    /*
     * XACT records need to be handled differently. Those records use the
     * first bit of those four bits for an optional flag variable and the
     * following three bits for the opcode. We filter opcode out of xl_info
     * and use it as the identifier of the record.
     */
    if rmid as RmgrIds == RM_XACT_ID {
        recid = (recid as c_int & 0x07) as uint8;
    }

    let ts: *mut XLogRecStats = (&raw mut (*stats).record_stats)
        .cast::<[XLogRecStats; MAX_XLINFO_TYPES as usize]>()
        .offset(rmid as isize)
        .cast::<XLogRecStats>()
        .offset(recid as isize);
    (*ts).count = (*ts).count.wrapping_add(1);
    (*ts).rec_len = (*ts).rec_len.wrapping_add(rec_len as uint64);
    (*ts).fpi_len = (*ts).fpi_len.wrapping_add(fpi_len as uint64);
}

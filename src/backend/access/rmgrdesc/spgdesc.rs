/*-------------------------------------------------------------------------
 *
 * spgdesc.rs
 *	  rmgr descriptor routines for access/spgist/spgxlog.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/spgdesc.rs
 *
 * Ported from spgdesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint};
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(spg_desc(_, _));
pg_check_decl!(spg_identify(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    match info as c_int {
        XLOG_SPGIST_ADD_LEAF => {
            let xlrec: *mut spgxlogAddLeaf = rec as *mut spgxlogAddLeaf;

            appendStringInfo!(
                buf,
                "off: %u, headoff: %u, parentoff: %u, nodeI: %u",
                (*xlrec).offnumLeaf as c_uint,
                (*xlrec).offnumHeadLeaf as c_uint,
                (*xlrec).offnumParent as c_uint,
                (*xlrec).nodeI as c_uint
            );
            if (*xlrec).newPage {
                appendStringInfoString(buf, c" (newpage)".as_ptr());
            }
            if (*xlrec).storesNulls {
                appendStringInfoString(buf, c" (nulls)".as_ptr());
            }
        }
        XLOG_SPGIST_MOVE_LEAFS => {
            let xlrec: *mut spgxlogMoveLeafs = rec as *mut spgxlogMoveLeafs;

            appendStringInfo!(
                buf,
                "nmoves: %u, parentoff: %u, nodeI: %u",
                (*xlrec).nMoves as c_uint,
                (*xlrec).offnumParent as c_uint,
                (*xlrec).nodeI as c_uint
            );
            if (*xlrec).newPage {
                appendStringInfoString(buf, c" (newpage)".as_ptr());
            }
            if (*xlrec).replaceDead {
                appendStringInfoString(buf, c" (replacedead)".as_ptr());
            }
            if (*xlrec).storesNulls {
                appendStringInfoString(buf, c" (nulls)".as_ptr());
            }
        }
        XLOG_SPGIST_ADD_NODE => {
            let xlrec: *mut spgxlogAddNode = rec as *mut spgxlogAddNode;

            appendStringInfo!(
                buf,
                "off: %u, newoff: %u, parentBlk: %d, parentoff: %u, nodeI: %u",
                (*xlrec).offnum as c_uint,
                (*xlrec).offnumNew as c_uint,
                (*xlrec).parentBlk as c_int,
                (*xlrec).offnumParent as c_uint,
                (*xlrec).nodeI as c_uint
            );
            if (*xlrec).newPage {
                appendStringInfoString(buf, c" (newpage)".as_ptr());
            }
        }
        XLOG_SPGIST_SPLIT_TUPLE => {
            let xlrec: *mut spgxlogSplitTuple = rec as *mut spgxlogSplitTuple;

            appendStringInfo!(
                buf,
                "prefixoff: %u, postfixoff: %u",
                (*xlrec).offnumPrefix as c_uint,
                (*xlrec).offnumPostfix as c_uint
            );
            if (*xlrec).newPage {
                appendStringInfoString(buf, c" (newpage)".as_ptr());
            }
            if (*xlrec).postfixBlkSame {
                appendStringInfoString(buf, c" (same)".as_ptr());
            }
        }
        XLOG_SPGIST_PICKSPLIT => {
            let xlrec: *mut spgxlogPickSplit = rec as *mut spgxlogPickSplit;

            appendStringInfo!(
                buf,
                "ndelete: %u, ninsert: %u, inneroff: %u, parentoff: %u, nodeI: %u",
                (*xlrec).nDelete as c_uint,
                (*xlrec).nInsert as c_uint,
                (*xlrec).offnumInner as c_uint,
                (*xlrec).offnumParent as c_uint,
                (*xlrec).nodeI as c_uint
            );
            if (*xlrec).innerIsParent {
                appendStringInfoString(buf, c" (innerIsParent)".as_ptr());
            }
            if (*xlrec).storesNulls {
                appendStringInfoString(buf, c" (nulls)".as_ptr());
            }
            if (*xlrec).isRootSplit {
                appendStringInfoString(buf, c" (isRootSplit)".as_ptr());
            }
        }
        XLOG_SPGIST_VACUUM_LEAF => {
            let xlrec: *mut spgxlogVacuumLeaf = rec as *mut spgxlogVacuumLeaf;

            appendStringInfo!(
                buf,
                "ndead: %u, nplaceholder: %u, nmove: %u, nchain: %u",
                (*xlrec).nDead as c_uint,
                (*xlrec).nPlaceholder as c_uint,
                (*xlrec).nMove as c_uint,
                (*xlrec).nChain as c_uint
            );
        }
        XLOG_SPGIST_VACUUM_ROOT => {
            let xlrec: *mut spgxlogVacuumRoot = rec as *mut spgxlogVacuumRoot;

            appendStringInfo!(buf, "ndelete: %u", (*xlrec).nDelete as c_uint);
        }
        XLOG_SPGIST_VACUUM_REDIRECT => {
            let xlrec: *mut spgxlogVacuumRedirect = rec as *mut spgxlogVacuumRedirect;

            appendStringInfo!(
                buf,
                "ntoplaceholder: %u, firstplaceholder: %u, snapshotConflictHorizon: %u, isCatalogRel: %c",
                (*xlrec).nToPlaceholder as c_uint,
                (*xlrec).firstPlaceholder as c_uint,
                (*xlrec).snapshotConflictHorizon,
                if (*xlrec).isCatalogRel { b'T' } else { b'F' } as c_int
            );
        }
        _ => {}
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    match info as c_int & !XLR_INFO_MASK {
        XLOG_SPGIST_ADD_LEAF => {
            id = c"ADD_LEAF".as_ptr();
        }
        XLOG_SPGIST_MOVE_LEAFS => {
            id = c"MOVE_LEAFS".as_ptr();
        }
        XLOG_SPGIST_ADD_NODE => {
            id = c"ADD_NODE".as_ptr();
        }
        XLOG_SPGIST_SPLIT_TUPLE => {
            id = c"SPLIT_TUPLE".as_ptr();
        }
        XLOG_SPGIST_PICKSPLIT => {
            id = c"PICKSPLIT".as_ptr();
        }
        XLOG_SPGIST_VACUUM_LEAF => {
            id = c"VACUUM_LEAF".as_ptr();
        }
        XLOG_SPGIST_VACUUM_ROOT => {
            id = c"VACUUM_ROOT".as_ptr();
        }
        XLOG_SPGIST_VACUUM_REDIRECT => {
            id = c"VACUUM_REDIRECT".as_ptr();
        }
        _ => {}
    }

    id
}

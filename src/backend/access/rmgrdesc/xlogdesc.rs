/*-------------------------------------------------------------------------
 *
 * xlogdesc.rs
 *	  rmgr descriptor routines for access/transam/xlog.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/xlogdesc.rs
 *
 * Ported from xlogdesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::{null, null_mut};

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(xlog_desc(_, _));
pg_check_decl!(xlog_identify(_));
pg_check_decl!(XLogRecGetBlockRefInfo(_, _, _, _, _));

/*
 * GUC support
 */
/*
 * The option table is a const array in the C.  A Rust static must be Sync,
 * which config_enum_entry (it holds a raw pointer) is not; every name points
 * to a string literal and nothing writes through it.  The wrapper is
 * transparent, so the exported table has the layout of the C array, whose
 * element type is the one utils/guc_tables.h's users declare
 * (guc_tables.c: "extern const struct config_enum_entry
 * wal_level_options[];").
 */
#[repr(transparent)]
pub struct ConfigEnumEntries<const N: usize>([config_enum_entry; N]);

unsafe impl<const N: usize> Sync for ConfigEnumEntries<N> {}

/* (the WalLevel enumerators are converted to the int field) */
#[unsafe(no_mangle)]
pub static wal_level_options: ConfigEnumEntries<6> = ConfigEnumEntries([
    config_enum_entry {
        name: c"minimal".as_ptr(),
        val: WAL_LEVEL_MINIMAL as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: c"replica".as_ptr(),
        val: WAL_LEVEL_REPLICA as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: c"archive".as_ptr(),
        val: WAL_LEVEL_REPLICA as c_int,
        hidden: true,
    }, /* deprecated */
    config_enum_entry {
        name: c"hot_standby".as_ptr(),
        val: WAL_LEVEL_REPLICA as c_int,
        hidden: true,
    }, /* deprecated */
    config_enum_entry {
        name: c"logical".as_ptr(),
        val: WAL_LEVEL_LOGICAL as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: null(),
        val: 0,
        hidden: false,
    },
]);

/* wal_level_options has the element type the bindings declare */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: *const [config_enum_entry; 0] = &raw const pg_sys::wal_level_options;
        let _: *const config_enum_entry = &raw const wal_level_options.0[0];
    }
};

/*
 * Find a string representation for wal_level
 */
unsafe fn get_wal_level_string(
    wal_level_: c_int, /* "wal_level" in the C: a parameter cannot shadow the static */
) -> *const c_char {
    let mut entry: *const config_enum_entry;
    let mut wal_level_str: *const c_char = c"?".as_ptr();

    entry = (&raw const wal_level_options.0).cast::<config_enum_entry>();
    while !(*entry).name.is_null() {
        if (*entry).val == wal_level_ {
            wal_level_str = (*entry).name;
            break;
        }
        entry = entry.offset(1);
    }

    wal_level_str
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xlog_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    if info as c_int == XLOG_CHECKPOINT_SHUTDOWN || info as c_int == XLOG_CHECKPOINT_ONLINE {
        let checkpoint: *mut CheckPoint = rec as *mut CheckPoint;

        appendStringInfo!(
            buf,
            "redo %X/%08X; tli %u; prev tli %u; fpw %s; wal_level %s; logical decoding %s; xid %u:%u; oid %u; multi %u; offset %llu; oldest xid %u in DB %u; oldest multi %u in DB %u; oldest/newest commit timestamp xid: %u/%u; oldest running xid %u; %s",
            /* LSN_FORMAT_ARGS(checkpoint->redo) */
            ((*checkpoint).redo >> 32) as uint32,
            (*checkpoint).redo as uint32,
            (*checkpoint).ThisTimeLineID,
            (*checkpoint).PrevTimeLineID,
            if (*checkpoint).fullPageWrites {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            },
            get_wal_level_string((*checkpoint).wal_level),
            if (*checkpoint).logicalDecodingEnabled {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            },
            EpochFromFullTransactionId((*checkpoint).nextXid),
            XidFromFullTransactionId((*checkpoint).nextXid),
            (*checkpoint).nextOid,
            (*checkpoint).nextMulti,
            (*checkpoint).nextMultiOffset,
            (*checkpoint).oldestXid,
            (*checkpoint).oldestXidDB,
            (*checkpoint).oldestMulti,
            (*checkpoint).oldestMultiDB,
            (*checkpoint).oldestCommitTsXid,
            (*checkpoint).newestCommitTsXid,
            (*checkpoint).oldestActiveXid,
            if info as c_int == XLOG_CHECKPOINT_SHUTDOWN {
                c"shutdown".as_ptr()
            } else {
                c"online".as_ptr()
            }
        );
    } else if info as c_int == XLOG_NEXTOID {
        let mut nextOid: Oid = 0; /* uninitialized in the C; filled by the memcpy */

        memcpy(
            &raw mut nextOid as *mut c_void,
            rec as *const c_void,
            size_of::<Oid>(),
        );
        appendStringInfo!(buf, "%u", nextOid);
    } else if info as c_int == XLOG_RESTORE_POINT {
        let xlrec: *mut xl_restore_point = rec as *mut xl_restore_point;

        appendStringInfoString(buf, (&raw mut (*xlrec).rp_name).cast::<c_char>());
    } else if info as c_int == XLOG_FPI || info as c_int == XLOG_FPI_FOR_HINT {
        /* no further information to print */
    } else if info as c_int == XLOG_BACKUP_END {
        let mut startpoint: XLogRecPtr = 0; /* uninitialized in the C; filled by the memcpy */

        memcpy(
            &raw mut startpoint as *mut c_void,
            rec as *const c_void,
            size_of::<XLogRecPtr>(),
        );
        appendStringInfo!(
            buf,
            "%X/%08X",
            /* LSN_FORMAT_ARGS(startpoint) */
            (startpoint >> 32) as uint32,
            startpoint as uint32
        );
    } else if info as c_int == XLOG_PARAMETER_CHANGE {
        let mut xlrec: MaybeUninit<xl_parameter_change> = MaybeUninit::uninit();
        let wal_level_str: *const c_char;

        memcpy(
            xlrec.as_mut_ptr() as *mut c_void,
            rec as *const c_void,
            size_of::<xl_parameter_change>(),
        );
        let xlrec: *mut xl_parameter_change = xlrec.as_mut_ptr();
        wal_level_str = get_wal_level_string((*xlrec).wal_level);

        appendStringInfo!(
            buf,
            "max_connections=%d max_worker_processes=%d max_wal_senders=%d max_prepared_xacts=%d max_locks_per_xact=%d wal_level=%s wal_log_hints=%s track_commit_timestamp=%s",
            (*xlrec).MaxConnections,
            (*xlrec).max_worker_processes,
            (*xlrec).max_wal_senders,
            (*xlrec).max_prepared_xacts,
            (*xlrec).max_locks_per_xact,
            wal_level_str,
            if (*xlrec).wal_log_hints {
                c"on".as_ptr()
            } else {
                c"off".as_ptr()
            },
            if (*xlrec).track_commit_timestamp {
                c"on".as_ptr()
            } else {
                c"off".as_ptr()
            }
        );
    } else if info as c_int == XLOG_FPW_CHANGE {
        let mut fpw: bool = false; /* uninitialized in the C; filled by the memcpy */

        memcpy(
            &raw mut fpw as *mut c_void,
            rec as *const c_void,
            size_of::<bool>(),
        );
        appendStringInfoString(
            buf,
            if fpw {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            },
        );
    } else if info as c_int == XLOG_END_OF_RECOVERY {
        let mut xlrec: MaybeUninit<xl_end_of_recovery> = MaybeUninit::uninit();

        memcpy(
            xlrec.as_mut_ptr() as *mut c_void,
            rec as *const c_void,
            size_of::<xl_end_of_recovery>(),
        );
        let xlrec: *mut xl_end_of_recovery = xlrec.as_mut_ptr();
        appendStringInfo!(
            buf,
            "tli %u; prev tli %u; time %s; wal_level %s",
            (*xlrec).ThisTimeLineID,
            (*xlrec).PrevTimeLineID,
            timestamptz_to_str((*xlrec).end_time),
            get_wal_level_string((*xlrec).wal_level)
        );
    } else if info as c_int == XLOG_OVERWRITE_CONTRECORD {
        let mut xlrec: MaybeUninit<xl_overwrite_contrecord> = MaybeUninit::uninit();

        memcpy(
            xlrec.as_mut_ptr() as *mut c_void,
            rec as *const c_void,
            size_of::<xl_overwrite_contrecord>(),
        );
        let xlrec: *mut xl_overwrite_contrecord = xlrec.as_mut_ptr();
        appendStringInfo!(
            buf,
            "lsn %X/%08X; time %s",
            /* LSN_FORMAT_ARGS(xlrec.overwritten_lsn) */
            ((*xlrec).overwritten_lsn >> 32) as uint32,
            (*xlrec).overwritten_lsn as uint32,
            timestamptz_to_str((*xlrec).overwrite_time)
        );
    } else if info as c_int == XLOG_CHECKPOINT_REDO {
        let mut xlrec: MaybeUninit<xl_checkpoint_redo> = MaybeUninit::uninit();

        memcpy(
            xlrec.as_mut_ptr() as *mut c_void,
            rec as *const c_void,
            size_of::<xl_checkpoint_redo>(),
        );
        let xlrec: *mut xl_checkpoint_redo = xlrec.as_mut_ptr();
        appendStringInfo!(
            buf,
            "wal_level %s",
            get_wal_level_string((*xlrec).wal_level)
        );
    } else if info as c_int == XLOG_LOGICAL_DECODING_STATUS_CHANGE {
        let mut enabled: bool = false; /* uninitialized in the C; filled by the memcpy */

        memcpy(
            &raw mut enabled as *mut c_void,
            rec as *const c_void,
            size_of::<bool>(),
        );
        appendStringInfoString(
            buf,
            if enabled {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            },
        );
    } else if info as c_int == XLOG_ASSIGN_LSN {
        /* no further information to print */
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xlog_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    match info as c_int & !XLR_INFO_MASK {
        XLOG_CHECKPOINT_SHUTDOWN => {
            id = c"CHECKPOINT_SHUTDOWN".as_ptr();
        }
        XLOG_CHECKPOINT_ONLINE => {
            id = c"CHECKPOINT_ONLINE".as_ptr();
        }
        XLOG_NOOP => {
            id = c"NOOP".as_ptr();
        }
        XLOG_NEXTOID => {
            id = c"NEXTOID".as_ptr();
        }
        XLOG_SWITCH => {
            id = c"SWITCH".as_ptr();
        }
        XLOG_BACKUP_END => {
            id = c"BACKUP_END".as_ptr();
        }
        XLOG_PARAMETER_CHANGE => {
            id = c"PARAMETER_CHANGE".as_ptr();
        }
        XLOG_RESTORE_POINT => {
            id = c"RESTORE_POINT".as_ptr();
        }
        XLOG_FPW_CHANGE => {
            id = c"FPW_CHANGE".as_ptr();
        }
        XLOG_END_OF_RECOVERY => {
            id = c"END_OF_RECOVERY".as_ptr();
        }
        XLOG_OVERWRITE_CONTRECORD => {
            id = c"OVERWRITE_CONTRECORD".as_ptr();
        }
        XLOG_FPI => {
            id = c"FPI".as_ptr();
        }
        XLOG_FPI_FOR_HINT => {
            id = c"FPI_FOR_HINT".as_ptr();
        }
        XLOG_CHECKPOINT_REDO => {
            id = c"CHECKPOINT_REDO".as_ptr();
        }
        XLOG_LOGICAL_DECODING_STATUS_CHANGE => {
            id = c"LOGICAL_DECODING_STATUS_CHANGE".as_ptr();
        }
        XLOG_ASSIGN_LSN => {
            id = c"ASSIGN_LSN".as_ptr();
        }
        _ => {}
    }

    id
}

/*
 * Returns a string giving information about all the blocks in an
 * XLogRecord.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogRecGetBlockRefInfo(
    record: *mut XLogReaderState,
    pretty: bool,
    detailed_format: bool,
    buf: StringInfo,
    fpi_len: *mut uint32,
) {
    let mut block_id: c_int;

    Assert!(!record.is_null());

    if detailed_format && pretty {
        appendStringInfoChar(buf, b'\n' as c_char);
    }

    block_id = 0;
    while block_id <= XLogRecMaxBlockId(record) {
        /* uninitialized in the C; set by XLogRecGetBlockTagExtended */
        let mut rlocator: RelFileLocator = RelFileLocator {
            spcOid: 0,
            dbOid: 0,
            relNumber: 0,
        };
        let mut forknum: ForkNumber = 0; /* uninitialized in the C; set by the same */
        let mut blk: BlockNumber = 0; /* uninitialized in the C; set by the same */

        /* (block_id is an int, converted to the uint8 parameter) */
        if !XLogRecGetBlockTagExtended(
            record,
            block_id as uint8,
            &raw mut rlocator,
            &raw mut forknum,
            &raw mut blk,
            null_mut(),
        ) {
            block_id += 1;
            continue;
        }

        if detailed_format {
            /* Get block references in detailed format. */

            if pretty {
                appendStringInfoChar(buf, b'\t' as c_char);
            } else if block_id > 0 {
                appendStringInfoChar(buf, b' ' as c_char);
            }

            appendStringInfo!(
                buf,
                "blkref #%d: rel %u/%u/%u fork %s blk %u",
                block_id,
                rlocator.spcOid,
                rlocator.dbOid,
                rlocator.relNumber,
                *(&raw const forkNames)
                    .cast::<*const c_char>()
                    .offset(forknum as isize),
                blk
            );

            if XLogRecHasBlockImage(record, block_id) {
                let bimg_info: uint8 = (*XLogRecGetBlock(record, block_id)).bimg_info;

                /* Calculate the amount of FPI data in the record. */
                if !fpi_len.is_null() {
                    *fpi_len = (*fpi_len)
                        .wrapping_add((*XLogRecGetBlock(record, block_id)).bimg_len as uint32);
                }

                if BKPIMAGE_COMPRESSED(bimg_info) {
                    let method: *const c_char;

                    if (bimg_info as c_int & BKPIMAGE_COMPRESS_PGLZ) != 0 {
                        method = c"pglz".as_ptr();
                    } else if (bimg_info as c_int & BKPIMAGE_COMPRESS_LZ4) != 0 {
                        method = c"lz4".as_ptr();
                    } else if (bimg_info as c_int & BKPIMAGE_COMPRESS_ZSTD) != 0 {
                        method = c"zstd".as_ptr();
                    } else {
                        method = c"unknown".as_ptr();
                    }

                    /* the uint16 fields are promoted to int, as is the sum */
                    appendStringInfo!(
                        buf,
                        " (FPW%s); hole: offset: %u, length: %u, compression saved: %u, method: %s",
                        if XLogRecBlockImageApply(record, block_id) {
                            c"".as_ptr()
                        } else {
                            c" for WAL verification".as_ptr()
                        },
                        (*XLogRecGetBlock(record, block_id)).hole_offset as c_uint,
                        (*XLogRecGetBlock(record, block_id)).hole_length as c_uint,
                        (BLCKSZ
                            - (*XLogRecGetBlock(record, block_id)).hole_length as c_int
                            - (*XLogRecGetBlock(record, block_id)).bimg_len as c_int)
                            as c_uint,
                        method
                    );
                } else {
                    appendStringInfo!(
                        buf,
                        " (FPW%s); hole: offset: %u, length: %u",
                        if XLogRecBlockImageApply(record, block_id) {
                            c"".as_ptr()
                        } else {
                            c" for WAL verification".as_ptr()
                        },
                        (*XLogRecGetBlock(record, block_id)).hole_offset as c_uint,
                        (*XLogRecGetBlock(record, block_id)).hole_length as c_uint
                    );
                }
            }

            if pretty {
                appendStringInfoChar(buf, b'\n' as c_char);
            }
        } else {
            /* Get block references in short format. */

            if forknum != MAIN_FORKNUM {
                appendStringInfo!(
                    buf,
                    ", blkref #%d: rel %u/%u/%u fork %s blk %u",
                    block_id,
                    rlocator.spcOid,
                    rlocator.dbOid,
                    rlocator.relNumber,
                    *(&raw const forkNames)
                        .cast::<*const c_char>()
                        .offset(forknum as isize),
                    blk
                );
            } else {
                appendStringInfo!(
                    buf,
                    ", blkref #%d: rel %u/%u/%u blk %u",
                    block_id,
                    rlocator.spcOid,
                    rlocator.dbOid,
                    rlocator.relNumber,
                    blk
                );
            }

            if XLogRecHasBlockImage(record, block_id) {
                /* Calculate the amount of FPI data in the record. */
                if !fpi_len.is_null() {
                    *fpi_len = (*fpi_len)
                        .wrapping_add((*XLogRecGetBlock(record, block_id)).bimg_len as uint32);
                }

                if XLogRecBlockImageApply(record, block_id) {
                    appendStringInfoString(buf, c" FPW".as_ptr());
                } else {
                    appendStringInfoString(buf, c" FPW for WAL verification".as_ptr());
                }
            }
        }
        block_id += 1;
    }

    if !detailed_format && pretty {
        appendStringInfoChar(buf, b'\n' as c_char);
    }
}

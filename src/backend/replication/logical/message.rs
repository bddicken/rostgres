/*-------------------------------------------------------------------------
 *
 * message.rs
 *	  Generic logical messages.
 *
 * Copyright (c) 2013-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/replication/logical/message.rs
 *
 * Ported from message.c.
 *
 * NOTES
 *
 * Generic logical messages allow XLOG logging of arbitrary binary blobs that
 * get passed to the logical decoding plugin. In normal XLOG processing they
 * are same as NOOP.
 *
 * These messages can be either transactional or non-transactional.
 * Transactional messages are part of current transaction and will be sent to
 * decoding plugin using in a same way as DML operations.
 * Non-transactional messages are sent to the plugin at the time when the
 * logical decoding reads them from XLOG. This also means that transactional
 * messages won't be delivered if the transaction was rolled back but the
 * non-transactional one will always be delivered.
 *
 * Every message carries prefix to avoid conflicts between different decoding
 * plugins. The plugin authors must take extra care to use unique prefix,
 * good options seems to be for example to use the name of the extension.
 *
 * ---------------------------------------------------------------------------
 */

use core::ffi::*;

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(LogLogicalMessage(_, _, _, _, _));
pg_check_decl!(logicalmsg_redo(_));

/*
 * Write logical decoding message into XLog.
 */
/*
 * The record header is registered whole (SizeOfLogicalMessage bytes),
 * padding included: bytes 5 to 7, between `transactional` and
 * `prefix_size`, are padding.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LogLogicalMessage(
    prefix: *const c_char,
    message: *const c_char,
    size: usize,
    transactional: bool,
    flush: bool,
) -> XLogRecPtr {
    /* uninitialized in the C; zeroed so its padding is deterministic */
    let mut xlrec: xl_logical_message = core::mem::zeroed();
    let lsn: XLogRecPtr;

    /*
     * Force xid to be allocated if we're emitting a transactional message.
     */
    if transactional {
        Assert!(IsTransactionState());
        GetCurrentTransactionId();
    }

    xlrec.dbId = MyDatabaseId;
    xlrec.transactional = transactional;
    /* trailing zero is critical; see logicalmsg_desc */
    xlrec.prefix_size = strlen(prefix).wrapping_add(1);
    xlrec.message_size = size;

    XLogBeginInsert();
    /* (each Size is converted to the uint32 parameter) */
    XLogRegisterData(
        (&raw const xlrec).cast::<c_void>(),
        SizeOfLogicalMessage as uint32,
    );
    XLogRegisterData(prefix.cast::<c_void>(), xlrec.prefix_size as uint32);
    XLogRegisterData(message.cast::<c_void>(), size as uint32);

    /* allow origin filtering */
    XLogSetRecordFlags(XLOG_INCLUDE_ORIGIN as uint8);

    lsn = XLogInsert(RM_LOGICALMSG_ID as RmgrId, XLOG_LOGICAL_MESSAGE as uint8);

    /*
     * Make sure that the message hits disk before leaving if emitting a
     * non-transactional message when flush is requested.
     */
    if !transactional && flush {
        XLogFlush(lsn);
    }
    lsn
}

/*
 * Redo is basically just noop for logical decoding messages.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalmsg_redo(record: *mut XLogReaderState) {
    pg_func!(logicalmsg_redo);

    /* (the uint8 is promoted to int for the &; the result is stored back) */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    if info as c_int != XLOG_LOGICAL_MESSAGE {
        /* (the uint8 is promoted to int for the %u) */
        elog!(
            PANIC,
            "logicalmsg_redo: unknown op code %u",
            info as c_int as c_uint
        );
    }

    /* This is only interesting for logical decoding, see decode.c. */
}

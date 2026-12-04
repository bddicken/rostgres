/*-------------------------------------------------------------------------
 *
 * proto.rs
 *		logical replication protocol functions
 *
 * Copyright (c) 2015-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *		src/backend/replication/logical/proto.rs
 *
 * Ported from proto.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::size_of_val;
use core::ptr::null_mut;

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(logicalrep_write_begin(_, _));
pg_check_decl!(logicalrep_read_begin(_, _));
pg_check_decl!(logicalrep_write_commit(_, _, _));
pg_check_decl!(logicalrep_read_commit(_, _));
pg_check_decl!(logicalrep_write_begin_prepare(_, _));
pg_check_decl!(logicalrep_read_begin_prepare(_, _));
pg_check_decl!(logicalrep_write_prepare(_, _, _));
pg_check_decl!(logicalrep_read_prepare(_, _));
pg_check_decl!(logicalrep_write_commit_prepared(_, _, _));
pg_check_decl!(logicalrep_read_commit_prepared(_, _));
pg_check_decl!(logicalrep_write_rollback_prepared(_, _, _, _));
pg_check_decl!(logicalrep_read_rollback_prepared(_, _));
pg_check_decl!(logicalrep_write_stream_prepare(_, _, _));
pg_check_decl!(logicalrep_read_stream_prepare(_, _));
pg_check_decl!(logicalrep_write_origin(_, _, _));
pg_check_decl!(logicalrep_read_origin(_, _));
pg_check_decl!(logicalrep_write_insert(_, _, _, _, _, _, _));
pg_check_decl!(logicalrep_read_insert(_, _));
pg_check_decl!(logicalrep_write_update(_, _, _, _, _, _, _, _));
pg_check_decl!(logicalrep_read_update(_, _, _, _));
pg_check_decl!(logicalrep_write_delete(_, _, _, _, _, _, _));
pg_check_decl!(logicalrep_read_delete(_, _));
pg_check_decl!(logicalrep_write_truncate(_, _, _, _, _, _));
pg_check_decl!(logicalrep_read_truncate(_, _, _));
pg_check_decl!(logicalrep_write_message(_, _, _, _, _, _, _));
pg_check_decl!(logicalrep_write_rel(_, _, _, _, _));
pg_check_decl!(logicalrep_read_rel(_));
pg_check_decl!(logicalrep_write_typ(_, _, _));
pg_check_decl!(logicalrep_read_typ(_, _));
pg_check_decl!(logicalrep_write_stream_start(_, _, _));
pg_check_decl!(logicalrep_read_stream_start(_, _));
pg_check_decl!(logicalrep_write_stream_stop(_));
pg_check_decl!(logicalrep_write_stream_commit(_, _, _));
pg_check_decl!(logicalrep_read_stream_commit(_, _));
pg_check_decl!(logicalrep_write_stream_abort(_, _, _, _, _, _));
pg_check_decl!(logicalrep_read_stream_abort(_, _, _));
pg_check_decl!(logicalrep_message_type(_));
pg_check_decl!(logicalrep_should_publish_column(_, _, _));

/*
 * Protocol message flags.
 */
const LOGICALREP_IS_REPLICA_IDENTITY: c_int = 1;

const MESSAGE_TRANSACTIONAL: c_int = 1 << 0;
const TRUNCATE_CASCADE: c_int = 1 << 0;
const TRUNCATE_RESTART_SEQS: c_int = 1 << 1;

/*
 * static void logicalrep_write_attrs(StringInfo out, Relation rel,
 *								   Bitmapset *columns,
 *								   PublishGencolsType include_gencols_type);
 * static void logicalrep_write_tuple(StringInfo out, Relation rel,
 *								   TupleTableSlot *slot,
 *								   bool binary, Bitmapset *columns,
 *								   PublishGencolsType include_gencols_type);
 * static void logicalrep_read_attrs(StringInfo in, LogicalRepRelation *rel);
 * static void logicalrep_read_tuple(StringInfo in, LogicalRepTupleData *tuple);
 *
 * static void logicalrep_write_namespace(StringInfo out, Oid nspid);
 * static const char *logicalrep_read_namespace(StringInfo in);
 */

/*
 * Write BEGIN to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_begin(out: StringInfo, txn: *mut ReorderBufferTXN) {
    pq_sendbyte(out, LOGICAL_REP_MSG_BEGIN as uint8);

    /* fixed fields */
    pq_sendint64(out, (*txn).final_lsn);
    pq_sendint64(out, (*txn).__bindgen_anon_1.commit_time as uint64);
    pq_sendint32(out, (*txn).xid);
}

/*
 * Read transaction BEGIN from the stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_begin(
    in_: StringInfo,
    begin_data: *mut LogicalRepBeginData,
) {
    pg_func!(logicalrep_read_begin);

    /* read fields */
    (*begin_data).final_lsn = pq_getmsgint64(in_) as XLogRecPtr;
    if !XLogRecPtrIsValid((*begin_data).final_lsn) {
        elog!(ERROR, "final_lsn not set in begin message");
    }
    (*begin_data).committime = pq_getmsgint64(in_);
    (*begin_data).xid = pq_getmsgint(in_, 4);
}

/*
 * Write COMMIT to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_commit(
    out: StringInfo,
    txn: *mut ReorderBufferTXN,
    commit_lsn: XLogRecPtr,
) {
    let flags: uint8 = 0;

    pq_sendbyte(out, LOGICAL_REP_MSG_COMMIT as uint8);

    /* send the flags field (unused for now) */
    pq_sendbyte(out, flags);

    /* send fields */
    pq_sendint64(out, commit_lsn);
    pq_sendint64(out, (*txn).end_lsn);
    pq_sendint64(out, (*txn).__bindgen_anon_1.commit_time as uint64);
}

/*
 * Read transaction COMMIT from the stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_commit(
    in_: StringInfo,
    commit_data: *mut LogicalRepCommitData,
) {
    pg_func!(logicalrep_read_commit);

    /* read flags (unused for now) */
    let flags: uint8 = pq_getmsgbyte(in_) as uint8;

    if flags != 0 {
        /* (the uint8 is promoted to int for the %u) */
        elog!(
            ERROR,
            "unrecognized flags %u in commit message",
            flags as c_int as c_uint
        );
    }

    /* read fields */
    (*commit_data).commit_lsn = pq_getmsgint64(in_) as XLogRecPtr;
    (*commit_data).end_lsn = pq_getmsgint64(in_) as XLogRecPtr;
    (*commit_data).committime = pq_getmsgint64(in_);
}

/*
 * Write BEGIN PREPARE to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_begin_prepare(
    out: StringInfo,
    txn: *mut ReorderBufferTXN,
) {
    pq_sendbyte(out, LOGICAL_REP_MSG_BEGIN_PREPARE as uint8);

    /* fixed fields */
    pq_sendint64(out, (*txn).final_lsn);
    pq_sendint64(out, (*txn).end_lsn);
    pq_sendint64(out, (*txn).__bindgen_anon_1.prepare_time as uint64);
    pq_sendint32(out, (*txn).xid);

    /* send gid */
    pq_sendstring(out, (*txn).gid);
}

/*
 * Read transaction BEGIN PREPARE from the stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_begin_prepare(
    in_: StringInfo,
    begin_data: *mut LogicalRepPreparedTxnData,
) {
    pg_func!(logicalrep_read_begin_prepare);

    /* read fields */
    (*begin_data).prepare_lsn = pq_getmsgint64(in_) as XLogRecPtr;
    if !XLogRecPtrIsValid((*begin_data).prepare_lsn) {
        elog!(ERROR, "prepare_lsn not set in begin prepare message");
    }
    (*begin_data).end_lsn = pq_getmsgint64(in_) as XLogRecPtr;
    if !XLogRecPtrIsValid((*begin_data).end_lsn) {
        elog!(ERROR, "end_lsn not set in begin prepare message");
    }
    (*begin_data).prepare_time = pq_getmsgint64(in_);
    (*begin_data).xid = pq_getmsgint(in_, 4);

    /* read gid (copy it into a pre-allocated buffer) */
    strlcpy(
        (&raw mut (*begin_data).gid).cast::<c_char>(),
        pq_getmsgstring(in_),
        size_of_val(&(*begin_data).gid) as _,
    );
}

/*
 * The core functionality for logicalrep_write_prepare and
 * logicalrep_write_stream_prepare.
 */
unsafe fn logicalrep_write_prepare_common(
    out: StringInfo,
    type_: LogicalRepMsgType,
    txn: *mut ReorderBufferTXN,
    prepare_lsn: XLogRecPtr,
) {
    let flags: uint8 = 0;

    pq_sendbyte(out, type_ as uint8);

    /*
     * This should only ever happen for two-phase commit transactions, in
     * which case we expect to have a valid GID.
     */
    Assert!(!(*txn).gid.is_null());
    Assert!(rbtxn_is_prepared(txn));
    Assert!(TransactionIdIsValid((*txn).xid));

    /* send the flags field */
    pq_sendbyte(out, flags);

    /* send fields */
    pq_sendint64(out, prepare_lsn);
    pq_sendint64(out, (*txn).end_lsn);
    pq_sendint64(out, (*txn).__bindgen_anon_1.prepare_time as uint64);
    pq_sendint32(out, (*txn).xid);

    /* send gid */
    pq_sendstring(out, (*txn).gid);
}

/*
 * Write PREPARE to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_prepare(
    out: StringInfo,
    txn: *mut ReorderBufferTXN,
    prepare_lsn: XLogRecPtr,
) {
    logicalrep_write_prepare_common(out, LOGICAL_REP_MSG_PREPARE, txn, prepare_lsn);
}

/*
 * The core functionality for logicalrep_read_prepare and
 * logicalrep_read_stream_prepare.
 */
unsafe fn logicalrep_read_prepare_common(
    in_: StringInfo,
    msgtype: *mut c_char,
    prepare_data: *mut LogicalRepPreparedTxnData,
) {
    pg_func!(logicalrep_read_prepare_common);

    /* read flags */
    let flags: uint8 = pq_getmsgbyte(in_) as uint8;

    if flags != 0 {
        /* (the uint8 is promoted to int for the %u) */
        elog!(
            ERROR,
            "unrecognized flags %u in %s message",
            flags as c_int as c_uint,
            msgtype
        );
    }

    /* read fields */
    (*prepare_data).prepare_lsn = pq_getmsgint64(in_) as XLogRecPtr;
    if !XLogRecPtrIsValid((*prepare_data).prepare_lsn) {
        elog!(ERROR, "prepare_lsn is not set in %s message", msgtype);
    }
    (*prepare_data).end_lsn = pq_getmsgint64(in_) as XLogRecPtr;
    if !XLogRecPtrIsValid((*prepare_data).end_lsn) {
        elog!(ERROR, "end_lsn is not set in %s message", msgtype);
    }
    (*prepare_data).prepare_time = pq_getmsgint64(in_);
    (*prepare_data).xid = pq_getmsgint(in_, 4);
    if (*prepare_data).xid == InvalidTransactionId {
        elog!(
            ERROR,
            "invalid two-phase transaction ID in %s message",
            msgtype
        );
    }

    /* read gid (copy it into a pre-allocated buffer) */
    strlcpy(
        (&raw mut (*prepare_data).gid).cast::<c_char>(),
        pq_getmsgstring(in_),
        size_of_val(&(*prepare_data).gid) as _,
    );
}

/*
 * Read transaction PREPARE from the stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_prepare(
    in_: StringInfo,
    prepare_data: *mut LogicalRepPreparedTxnData,
) {
    /* (the C passes a string literal as its char *) */
    logicalrep_read_prepare_common(in_, c"prepare".as_ptr().cast_mut(), prepare_data);
}

/*
 * Write COMMIT PREPARED to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_commit_prepared(
    out: StringInfo,
    txn: *mut ReorderBufferTXN,
    commit_lsn: XLogRecPtr,
) {
    let flags: uint8 = 0;

    pq_sendbyte(out, LOGICAL_REP_MSG_COMMIT_PREPARED as uint8);

    /*
     * This should only ever happen for two-phase commit transactions, in
     * which case we expect to have a valid GID.
     */
    Assert!(!(*txn).gid.is_null());

    /* send the flags field */
    pq_sendbyte(out, flags);

    /* send fields */
    pq_sendint64(out, commit_lsn);
    pq_sendint64(out, (*txn).end_lsn);
    pq_sendint64(out, (*txn).__bindgen_anon_1.commit_time as uint64);
    pq_sendint32(out, (*txn).xid);

    /* send gid */
    pq_sendstring(out, (*txn).gid);
}

/*
 * Read transaction COMMIT PREPARED from the stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_commit_prepared(
    in_: StringInfo,
    prepare_data: *mut LogicalRepCommitPreparedTxnData,
) {
    pg_func!(logicalrep_read_commit_prepared);

    /* read flags */
    let flags: uint8 = pq_getmsgbyte(in_) as uint8;

    if flags != 0 {
        /* (the uint8 is promoted to int for the %u) */
        elog!(
            ERROR,
            "unrecognized flags %u in commit prepared message",
            flags as c_int as c_uint
        );
    }

    /* read fields */
    (*prepare_data).commit_lsn = pq_getmsgint64(in_) as XLogRecPtr;
    if !XLogRecPtrIsValid((*prepare_data).commit_lsn) {
        elog!(ERROR, "commit_lsn is not set in commit prepared message");
    }
    (*prepare_data).end_lsn = pq_getmsgint64(in_) as XLogRecPtr;
    if !XLogRecPtrIsValid((*prepare_data).end_lsn) {
        elog!(ERROR, "end_lsn is not set in commit prepared message");
    }
    (*prepare_data).commit_time = pq_getmsgint64(in_);
    (*prepare_data).xid = pq_getmsgint(in_, 4);

    /* read gid (copy it into a pre-allocated buffer) */
    strlcpy(
        (&raw mut (*prepare_data).gid).cast::<c_char>(),
        pq_getmsgstring(in_),
        size_of_val(&(*prepare_data).gid) as _,
    );
}

/*
 * Write ROLLBACK PREPARED to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_rollback_prepared(
    out: StringInfo,
    txn: *mut ReorderBufferTXN,
    prepare_end_lsn: XLogRecPtr,
    prepare_time: TimestampTz,
) {
    let flags: uint8 = 0;

    pq_sendbyte(out, LOGICAL_REP_MSG_ROLLBACK_PREPARED as uint8);

    /*
     * This should only ever happen for two-phase commit transactions, in
     * which case we expect to have a valid GID.
     */
    Assert!(!(*txn).gid.is_null());

    /* send the flags field */
    pq_sendbyte(out, flags);

    /* send fields */
    pq_sendint64(out, prepare_end_lsn);
    pq_sendint64(out, (*txn).end_lsn);
    pq_sendint64(out, prepare_time as uint64);
    pq_sendint64(out, (*txn).__bindgen_anon_1.commit_time as uint64);
    pq_sendint32(out, (*txn).xid);

    /* send gid */
    pq_sendstring(out, (*txn).gid);
}

/*
 * Read transaction ROLLBACK PREPARED from the stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_rollback_prepared(
    in_: StringInfo,
    rollback_data: *mut LogicalRepRollbackPreparedTxnData,
) {
    pg_func!(logicalrep_read_rollback_prepared);

    /* read flags */
    let flags: uint8 = pq_getmsgbyte(in_) as uint8;

    if flags != 0 {
        /* (the uint8 is promoted to int for the %u) */
        elog!(
            ERROR,
            "unrecognized flags %u in rollback prepared message",
            flags as c_int as c_uint
        );
    }

    /* read fields */
    (*rollback_data).prepare_end_lsn = pq_getmsgint64(in_) as XLogRecPtr;
    if !XLogRecPtrIsValid((*rollback_data).prepare_end_lsn) {
        elog!(
            ERROR,
            "prepare_end_lsn is not set in rollback prepared message"
        );
    }
    (*rollback_data).rollback_end_lsn = pq_getmsgint64(in_) as XLogRecPtr;
    if !XLogRecPtrIsValid((*rollback_data).rollback_end_lsn) {
        elog!(
            ERROR,
            "rollback_end_lsn is not set in rollback prepared message"
        );
    }
    (*rollback_data).prepare_time = pq_getmsgint64(in_);
    (*rollback_data).rollback_time = pq_getmsgint64(in_);
    (*rollback_data).xid = pq_getmsgint(in_, 4);

    /* read gid (copy it into a pre-allocated buffer) */
    strlcpy(
        (&raw mut (*rollback_data).gid).cast::<c_char>(),
        pq_getmsgstring(in_),
        size_of_val(&(*rollback_data).gid) as _,
    );
}

/*
 * Write STREAM PREPARE to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_stream_prepare(
    out: StringInfo,
    txn: *mut ReorderBufferTXN,
    prepare_lsn: XLogRecPtr,
) {
    logicalrep_write_prepare_common(out, LOGICAL_REP_MSG_STREAM_PREPARE, txn, prepare_lsn);
}

/*
 * Read STREAM PREPARE from the stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_stream_prepare(
    in_: StringInfo,
    prepare_data: *mut LogicalRepPreparedTxnData,
) {
    /* (the C passes a string literal as its char *) */
    logicalrep_read_prepare_common(in_, c"stream prepare".as_ptr().cast_mut(), prepare_data);
}

/*
 * Write ORIGIN to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_origin(
    out: StringInfo,
    origin: *const c_char,
    origin_lsn: XLogRecPtr,
) {
    pq_sendbyte(out, LOGICAL_REP_MSG_ORIGIN as uint8);

    /* fixed fields */
    pq_sendint64(out, origin_lsn);

    /* origin string */
    pq_sendstring(out, origin);
}

/*
 * Read ORIGIN from the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_origin(
    in_: StringInfo,
    origin_lsn: *mut XLogRecPtr,
) -> *mut c_char {
    /* fixed fields */
    *origin_lsn = pq_getmsgint64(in_) as XLogRecPtr;

    /* return origin */
    pstrdup(pq_getmsgstring(in_))
}

/*
 * Write INSERT to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_insert(
    out: StringInfo,
    xid: TransactionId,
    rel: Relation,
    newslot: *mut TupleTableSlot,
    binary: bool,
    columns: *mut Bitmapset,
    include_gencols_type: PublishGencolsType,
) {
    pq_sendbyte(out, LOGICAL_REP_MSG_INSERT as uint8);

    /* transaction ID (if not valid, we're not streaming) */
    if TransactionIdIsValid(xid) {
        pq_sendint32(out, xid);
    }

    /* use Oid as relation identifier */
    pq_sendint32(out, RelationGetRelid(rel));

    pq_sendbyte(out, b'N'); /* new tuple follows */
    logicalrep_write_tuple(out, rel, newslot, binary, columns, include_gencols_type);
}

/*
 * Read INSERT from stream.
 *
 * Fills the new tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_insert(
    in_: StringInfo,
    newtup: *mut LogicalRepTupleData,
) -> LogicalRepRelId {
    pg_func!(logicalrep_read_insert);

    let action: c_char;
    let relid: LogicalRepRelId;

    /* read the relation id */
    relid = pq_getmsgint(in_, 4);

    action = pq_getmsgbyte(in_) as c_char;
    if action != b'N' as c_char {
        elog!(ERROR, "expected new tuple but got %d", action as c_int);
    }

    logicalrep_read_tuple(in_, newtup);

    relid
}

/*
 * Write UPDATE to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_update(
    out: StringInfo,
    xid: TransactionId,
    rel: Relation,
    oldslot: *mut TupleTableSlot,
    newslot: *mut TupleTableSlot,
    binary: bool,
    columns: *mut Bitmapset,
    include_gencols_type: PublishGencolsType,
) {
    pq_sendbyte(out, LOGICAL_REP_MSG_UPDATE as uint8);

    Assert!(
        (*(*rel).rd_rel).relreplident == REPLICA_IDENTITY_DEFAULT as c_char
            || (*(*rel).rd_rel).relreplident == REPLICA_IDENTITY_FULL as c_char
            || (*(*rel).rd_rel).relreplident == REPLICA_IDENTITY_INDEX as c_char
    );

    /* transaction ID (if not valid, we're not streaming) */
    if TransactionIdIsValid(xid) {
        pq_sendint32(out, xid);
    }

    /* use Oid as relation identifier */
    pq_sendint32(out, RelationGetRelid(rel));

    if !oldslot.is_null() {
        if (*(*rel).rd_rel).relreplident == REPLICA_IDENTITY_FULL as c_char {
            pq_sendbyte(out, b'O'); /* old tuple follows */
        } else {
            pq_sendbyte(out, b'K'); /* old key follows */
        }
        logicalrep_write_tuple(out, rel, oldslot, binary, columns, include_gencols_type);
    }

    pq_sendbyte(out, b'N'); /* new tuple follows */
    logicalrep_write_tuple(out, rel, newslot, binary, columns, include_gencols_type);
}

/*
 * Read UPDATE from stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_update(
    in_: StringInfo,
    has_oldtuple: *mut bool,
    oldtup: *mut LogicalRepTupleData,
    newtup: *mut LogicalRepTupleData,
) -> LogicalRepRelId {
    pg_func!(logicalrep_read_update);

    let mut action: c_char;
    let relid: LogicalRepRelId;

    /* read the relation id */
    relid = pq_getmsgint(in_, 4);

    /* read and verify action */
    action = pq_getmsgbyte(in_) as c_char;
    if action != b'K' as c_char && action != b'O' as c_char && action != b'N' as c_char {
        elog!(
            ERROR,
            "expected action 'N', 'O' or 'K', got %c",
            action as c_int
        );
    }

    /* check for old tuple */
    if action == b'K' as c_char || action == b'O' as c_char {
        logicalrep_read_tuple(in_, oldtup);
        *has_oldtuple = true;

        action = pq_getmsgbyte(in_) as c_char;
    } else {
        *has_oldtuple = false;
    }

    /* check for new  tuple */
    if action != b'N' as c_char {
        elog!(ERROR, "expected action 'N', got %c", action as c_int);
    }

    logicalrep_read_tuple(in_, newtup);

    relid
}

/*
 * Write DELETE to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_delete(
    out: StringInfo,
    xid: TransactionId,
    rel: Relation,
    oldslot: *mut TupleTableSlot,
    binary: bool,
    columns: *mut Bitmapset,
    include_gencols_type: PublishGencolsType,
) {
    Assert!(
        (*(*rel).rd_rel).relreplident == REPLICA_IDENTITY_DEFAULT as c_char
            || (*(*rel).rd_rel).relreplident == REPLICA_IDENTITY_FULL as c_char
            || (*(*rel).rd_rel).relreplident == REPLICA_IDENTITY_INDEX as c_char
    );

    pq_sendbyte(out, LOGICAL_REP_MSG_DELETE as uint8);

    /* transaction ID (if not valid, we're not streaming) */
    if TransactionIdIsValid(xid) {
        pq_sendint32(out, xid);
    }

    /* use Oid as relation identifier */
    pq_sendint32(out, RelationGetRelid(rel));

    if (*(*rel).rd_rel).relreplident == REPLICA_IDENTITY_FULL as c_char {
        pq_sendbyte(out, b'O'); /* old tuple follows */
    } else {
        pq_sendbyte(out, b'K'); /* old key follows */
    }

    logicalrep_write_tuple(out, rel, oldslot, binary, columns, include_gencols_type);
}

/*
 * Read DELETE from stream.
 *
 * Fills the old tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_delete(
    in_: StringInfo,
    oldtup: *mut LogicalRepTupleData,
) -> LogicalRepRelId {
    pg_func!(logicalrep_read_delete);

    let action: c_char;
    let relid: LogicalRepRelId;

    /* read the relation id */
    relid = pq_getmsgint(in_, 4);

    /* read and verify action */
    action = pq_getmsgbyte(in_) as c_char;
    if action != b'K' as c_char && action != b'O' as c_char {
        elog!(ERROR, "expected action 'O' or 'K', got %c", action as c_int);
    }

    logicalrep_read_tuple(in_, oldtup);

    relid
}

/*
 * Write TRUNCATE to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_truncate(
    out: StringInfo,
    xid: TransactionId,
    nrelids: c_int,
    relids: *mut Oid,
    cascade: bool,
    restart_seqs: bool,
) {
    let mut i: c_int;
    let mut flags: uint8 = 0;

    pq_sendbyte(out, LOGICAL_REP_MSG_TRUNCATE as uint8);

    /* transaction ID (if not valid, we're not streaming) */
    if TransactionIdIsValid(xid) {
        pq_sendint32(out, xid);
    }

    pq_sendint32(out, nrelids as uint32);

    /* encode and send truncate flags */
    if cascade {
        flags |= TRUNCATE_CASCADE as uint8;
    }
    if restart_seqs {
        flags |= TRUNCATE_RESTART_SEQS as uint8;
    }
    pq_sendint8(out, flags);

    i = 0;
    while i < nrelids {
        pq_sendint32(out, *relids.offset(i as isize));
        i += 1;
    }
}

/*
 * Read TRUNCATE from stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_truncate(
    in_: StringInfo,
    cascade: *mut bool,
    restart_seqs: *mut bool,
) -> *mut List {
    let mut i: c_int;
    let nrelids: c_int;
    let mut relids: *mut List = NIL;
    let flags: uint8;

    nrelids = pq_getmsgint(in_, 4) as c_int;

    /* read and decode truncate flags */
    flags = pq_getmsgint(in_, 1) as uint8;
    *cascade = (flags as c_int & TRUNCATE_CASCADE) > 0;
    *restart_seqs = (flags as c_int & TRUNCATE_RESTART_SEQS) > 0;

    i = 0;
    while i < nrelids {
        relids = lappend_oid(relids, pq_getmsgint(in_, 4));
        i += 1;
    }

    relids
}

/*
 * Write MESSAGE to stream
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_message(
    out: StringInfo,
    xid: TransactionId,
    lsn: XLogRecPtr,
    transactional: bool,
    prefix: *const c_char,
    sz: Size,
    message: *const c_char,
) {
    let mut flags: uint8 = 0;

    pq_sendbyte(out, LOGICAL_REP_MSG_MESSAGE as uint8);

    /* encode and send message flags */
    if transactional {
        flags |= MESSAGE_TRANSACTIONAL as uint8;
    }

    /* transaction ID (if not valid, we're not streaming) */
    if TransactionIdIsValid(xid) {
        pq_sendint32(out, xid);
    }

    pq_sendint8(out, flags);
    pq_sendint64(out, lsn);
    pq_sendstring(out, prefix);
    /* (the Size is converted to the uint32 and int parameters) */
    pq_sendint32(out, sz as uint32);
    pq_sendbytes(out, message.cast::<c_void>(), sz as c_int);
}

/*
 * Write relation description to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_rel(
    out: StringInfo,
    xid: TransactionId,
    rel: Relation,
    columns: *mut Bitmapset,
    include_gencols_type: PublishGencolsType,
) {
    let relname: *mut c_char;

    pq_sendbyte(out, LOGICAL_REP_MSG_RELATION as uint8);

    /* transaction ID (if not valid, we're not streaming) */
    if TransactionIdIsValid(xid) {
        pq_sendint32(out, xid);
    }

    /* use Oid as relation identifier */
    pq_sendint32(out, RelationGetRelid(rel));

    /* send qualified relation name */
    logicalrep_write_namespace(out, RelationGetNamespace(rel));
    relname = RelationGetRelationName(rel);
    pq_sendstring(out, relname);

    /* send replica identity */
    pq_sendbyte(out, (*(*rel).rd_rel).relreplident as uint8);

    /* send the attribute info */
    logicalrep_write_attrs(out, rel, columns, include_gencols_type);
}

/*
 * Read the relation info from stream and return as LogicalRepRelation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_rel(in_: StringInfo) -> *mut LogicalRepRelation {
    let rel: *mut LogicalRepRelation = palloc_object::<LogicalRepRelation>();

    (*rel).remoteid = pq_getmsgint(in_, 4);

    /* Read relation name from stream */
    (*rel).nspname = pstrdup(logicalrep_read_namespace(in_));
    (*rel).relname = pstrdup(pq_getmsgstring(in_));

    /* Read the replica identity. */
    (*rel).replident = pq_getmsgbyte(in_) as c_char;

    /* relkind is not sent */
    (*rel).relkind = 0;

    /* Get attribute description */
    logicalrep_read_attrs(in_, rel);

    rel
}

/*
 * Write type info to the output stream.
 *
 * This function will always write base type info.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_typ(out: StringInfo, xid: TransactionId, typoid: Oid) {
    pg_func!(logicalrep_write_typ);

    let basetypoid: Oid = getBaseType(typoid);
    let tup: HeapTuple;
    let typtup: Form_pg_type;

    pq_sendbyte(out, LOGICAL_REP_MSG_TYPE as uint8);

    /* transaction ID (if not valid, we're not streaming) */
    if TransactionIdIsValid(xid) {
        pq_sendint32(out, xid);
    }

    tup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(basetypoid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for type %u", basetypoid);
    }
    typtup = GETSTRUCT(tup) as Form_pg_type;

    /* use Oid as type identifier */
    pq_sendint32(out, typoid);

    /* send qualified type name */
    logicalrep_write_namespace(out, (*typtup).typnamespace);
    pq_sendstring(out, NameStr(&raw const (*typtup).typname));

    ReleaseSysCache(tup);
}

/*
 * Read type info from the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_typ(in_: StringInfo, ltyp: *mut LogicalRepTyp) {
    (*ltyp).remoteid = pq_getmsgint(in_, 4);

    /* Read type name from stream */
    (*ltyp).nspname = pstrdup(logicalrep_read_namespace(in_));
    (*ltyp).typname = pstrdup(pq_getmsgstring(in_));
}

/*
 * Write a tuple to the outputstream, in the most efficient format possible.
 */
/*
 * nliveatts counts the attributes of one tuple descriptor, at most
 * MaxTupleAttributeNumber, so its plain `+= 1` cannot pass 65535.
 */
unsafe fn logicalrep_write_tuple(
    out: StringInfo,
    rel: Relation,
    slot: *mut TupleTableSlot,
    binary: bool,
    columns: *mut Bitmapset,
    include_gencols_type: PublishGencolsType,
) {
    pg_func!(logicalrep_write_tuple);

    let desc: TupleDesc;
    let values: *mut Datum;
    let isnull: *mut bool;
    let mut i: c_int;
    let mut nliveatts: uint16 = 0;

    desc = RelationGetDescr(rel);

    i = 0;
    while i < (*desc).natts {
        let att: Form_pg_attribute = TupleDescAttr(desc, i);

        if !logicalrep_should_publish_column(att, columns, include_gencols_type) {
            i += 1;
            continue;
        }

        nliveatts += 1;
        i += 1;
    }
    pq_sendint16(out, nliveatts);

    slot_getallattrs(slot);
    values = (*slot).tts_values;
    isnull = (*slot).tts_isnull;

    /* Write the values */
    i = 0;
    while i < (*desc).natts {
        let typtup: HeapTuple;
        let typclass: Form_pg_type;
        let att: Form_pg_attribute = TupleDescAttr(desc, i);

        if !logicalrep_should_publish_column(att, columns, include_gencols_type) {
            i += 1;
            continue;
        }

        if *isnull.offset(i as isize) {
            pq_sendbyte(out, LOGICALREP_COLUMN_NULL);
            i += 1;
            continue;
        }

        if (*att).attlen as c_int == -1
            && VARATT_IS_EXTERNAL_ONDISK(DatumGetPointer(*values.offset(i as isize)))
        {
            /*
             * Unchanged toasted datum.  (Note that we don't promise to detect
             * unchanged data in general; this is just a cheap check to avoid
             * sending large values unnecessarily.)
             */
            pq_sendbyte(out, LOGICALREP_COLUMN_UNCHANGED);
            i += 1;
            continue;
        }

        typtup = SearchSysCache1(TYPEOID, ObjectIdGetDatum((*att).atttypid));
        if !HeapTupleIsValid(typtup) {
            elog!(ERROR, "cache lookup failed for type %u", (*att).atttypid);
        }
        typclass = GETSTRUCT(typtup) as Form_pg_type;

        /*
         * Send in binary if requested and type has suitable send function.
         */
        if binary && OidIsValid((*typclass).typsend) {
            let outputbytes: *mut bytea;
            let len: c_int;

            pq_sendbyte(out, LOGICALREP_COLUMN_BINARY);
            outputbytes = OidSendFunctionCall((*typclass).typsend, *values.offset(i as isize));
            /* (Size - int32 is computed in Size, then converted to int) */
            len = VARSIZE(outputbytes).wrapping_sub(VARHDRSZ as Size) as c_int;
            pq_sendint(out, len as uint32, 4); /* length */
            pq_sendbytes(out, VARDATA(outputbytes).cast::<c_void>(), len); /* data */
            pfree(outputbytes.cast::<c_void>());
        } else {
            let outputstr: *mut c_char;

            pq_sendbyte(out, LOGICALREP_COLUMN_TEXT);
            outputstr = OidOutputFunctionCall((*typclass).typoutput, *values.offset(i as isize));
            pq_sendcountedtext(out, outputstr, strlen(outputstr) as c_int);
            pfree(outputstr.cast::<c_void>());
        }

        ReleaseSysCache(typtup);
        i += 1;
    }
}

/*
 * Read tuple in logical replication format from stream.
 */
unsafe fn logicalrep_read_tuple(in_: StringInfo, tuple: *mut LogicalRepTupleData) {
    pg_func!(logicalrep_read_tuple);

    let mut i: c_int;
    let natts: c_int;

    /* Get number of attributes */
    natts = pq_getmsgint(in_, 2) as c_int;

    /* Allocate space for per-column values; zero out unused StringInfoDatas */
    /* (natts, read from two bytes, is at most 65535) */
    (*tuple).colvalues = palloc0_array::<StringInfoData>(natts as Size);
    (*tuple).colstatus = palloc_array::<c_char>(natts as Size);
    (*tuple).ncols = natts;

    /* Read the data */
    i = 0;
    while i < natts {
        let buff: *mut c_char;
        let kind: c_char;
        let len: c_int;
        let value: StringInfo = (*tuple).colvalues.offset(i as isize);

        kind = pq_getmsgbyte(in_) as c_char;
        *(*tuple).colstatus.offset(i as isize) = kind;

        /*
         * (the case labels are character constants below 128, so comparing
         * the byte is comparing the C's promoted char)
         */
        match kind as u8 {
            LOGICALREP_COLUMN_NULL => { /* nothing more to do */ }
            LOGICALREP_COLUMN_UNCHANGED => {
                /* we don't receive the value of an unchanged column */
            }
            LOGICALREP_COLUMN_TEXT | LOGICALREP_COLUMN_BINARY => {
                len = pq_getmsgint(in_, 4) as c_int; /* read length */

                /* and data */
                /* (len + 1 is computed in int, wrapping, then converted to Size) */
                buff = palloc(len.wrapping_add(1) as Size).cast::<c_char>();
                pq_copymsgbytes(in_, buff.cast::<c_void>(), len);

                /*
                 * NUL termination is required for LOGICALREP_COLUMN_TEXT mode
                 * as input functions require that.  For
                 * LOGICALREP_COLUMN_BINARY it's not technically required, but
                 * it's harmless.
                 */
                *buff.offset(len as isize) = 0;

                initStringInfoFromString(value, buff, len);
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized data representation type '%c'",
                    kind as c_int
                );
            }
        }
        i += 1;
    }
}

/*
 * Write relation attribute metadata to the stream.
 */
/*
 * nliveatts is bounded as in logicalrep_write_tuple.  `attnum -
 * FirstLowInvalidHeapAttributeNumber` is a user attribute number (1 to
 * MaxTupleAttributeNumber) plus 7, computed in int.
 */
unsafe fn logicalrep_write_attrs(
    out: StringInfo,
    rel: Relation,
    columns: *mut Bitmapset,
    include_gencols_type: PublishGencolsType,
) {
    let desc: TupleDesc;
    let mut i: c_int;
    let mut nliveatts: uint16 = 0;
    let mut idattrs: *mut Bitmapset = null_mut();
    let replidentfull: bool;

    desc = RelationGetDescr(rel);

    /* send number of live attributes */
    i = 0;
    while i < (*desc).natts {
        let att: Form_pg_attribute = TupleDescAttr(desc, i);

        if !logicalrep_should_publish_column(att, columns, include_gencols_type) {
            i += 1;
            continue;
        }

        nliveatts += 1;
        i += 1;
    }
    pq_sendint16(out, nliveatts);

    /* fetch bitmap of REPLICATION IDENTITY attributes */
    replidentfull = (*(*rel).rd_rel).relreplident == REPLICA_IDENTITY_FULL as c_char;
    if !replidentfull {
        idattrs = RelationGetIdentityKeyBitmap(rel);
    }

    /* send the attributes */
    i = 0;
    while i < (*desc).natts {
        let att: Form_pg_attribute = TupleDescAttr(desc, i);
        let mut flags: uint8 = 0;

        if !logicalrep_should_publish_column(att, columns, include_gencols_type) {
            i += 1;
            continue;
        }

        /* REPLICA IDENTITY FULL means all columns are sent as part of key. */
        if replidentfull
            || bms_is_member(
                (*att).attnum as c_int - FirstLowInvalidHeapAttributeNumber,
                idattrs,
            )
        {
            flags |= LOGICALREP_IS_REPLICA_IDENTITY as uint8;
        }

        pq_sendbyte(out, flags);

        /* attribute name */
        pq_sendstring(out, NameStr(&raw const (*att).attname));

        /* attribute type id */
        pq_sendint32(out, (*att).atttypid as c_int as uint32);

        /* attribute mode */
        pq_sendint32(out, (*att).atttypmod as uint32);
        i += 1;
    }

    bms_free(idattrs);
}

/*
 * Read relation attribute metadata from the stream.
 */
unsafe fn logicalrep_read_attrs(in_: StringInfo, rel: *mut LogicalRepRelation) {
    let mut i: c_int;
    let natts: c_int;
    let attnames: *mut *mut c_char;
    let atttyps: *mut Oid;
    let mut attkeys: *mut Bitmapset = null_mut();

    natts = pq_getmsgint(in_, 2) as c_int;
    /* (natts, read from two bytes, is at most 65535) */
    attnames = palloc_array::<*mut c_char>(natts as Size);
    atttyps = palloc_array::<Oid>(natts as Size);

    /* read the attributes */
    i = 0;
    while i < natts {
        let flags: uint8;

        /* Check for replica identity column */
        flags = pq_getmsgbyte(in_) as uint8;
        if flags as c_int & LOGICALREP_IS_REPLICA_IDENTITY != 0 {
            attkeys = bms_add_member(attkeys, i);
        }

        /* attribute name */
        *attnames.offset(i as isize) = pstrdup(pq_getmsgstring(in_));

        /* attribute type id */
        *atttyps.offset(i as isize) = pq_getmsgint(in_, 4) as Oid;

        /* we ignore attribute mode for now */
        let _ = pq_getmsgint(in_, 4);
        i += 1;
    }

    (*rel).attnames = attnames;
    (*rel).atttyps = atttyps;
    (*rel).attkeys = attkeys;
    (*rel).natts = natts;
}

/*
 * Write the namespace name or empty string for pg_catalog (to save space).
 */
unsafe fn logicalrep_write_namespace(out: StringInfo, nspid: Oid) {
    pg_func!(logicalrep_write_namespace);

    if nspid == PG_CATALOG_NAMESPACE as Oid {
        pq_sendbyte(out, b'\0');
    } else {
        let nspname: *mut c_char = get_namespace_name(nspid);

        if nspname.is_null() {
            elog!(ERROR, "cache lookup failed for namespace %u", nspid);
        }

        pq_sendstring(out, nspname);
    }
}

/*
 * Read the namespace name while treating empty string as pg_catalog.
 */
unsafe fn logicalrep_read_namespace(in_: StringInfo) -> *const c_char {
    let mut nspname: *const c_char = pq_getmsgstring(in_);

    if *nspname == 0 {
        nspname = c"pg_catalog".as_ptr();
    }

    nspname
}

/*
 * Write the information for the start stream message to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_stream_start(
    out: StringInfo,
    xid: TransactionId,
    first_segment: bool,
) {
    pq_sendbyte(out, LOGICAL_REP_MSG_STREAM_START as uint8);

    Assert!(TransactionIdIsValid(xid));

    /* transaction ID (we're starting to stream, so must be valid) */
    pq_sendint32(out, xid);

    /* 1 if this is the first streaming segment for this xid */
    pq_sendbyte(out, if first_segment { 1 } else { 0 });
}

/*
 * Read the information about the start stream message from output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_stream_start(
    in_: StringInfo,
    first_segment: *mut bool,
) -> TransactionId {
    let xid: TransactionId;

    Assert!(!first_segment.is_null());

    xid = pq_getmsgint(in_, 4);
    *first_segment = pq_getmsgbyte(in_) == 1;

    xid
}

/*
 * Write the stop stream message to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_stream_stop(out: StringInfo) {
    pq_sendbyte(out, LOGICAL_REP_MSG_STREAM_STOP as uint8);
}

/*
 * Write STREAM COMMIT to the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_stream_commit(
    out: StringInfo,
    txn: *mut ReorderBufferTXN,
    commit_lsn: XLogRecPtr,
) {
    let flags: uint8 = 0;

    pq_sendbyte(out, LOGICAL_REP_MSG_STREAM_COMMIT as uint8);

    Assert!(TransactionIdIsValid((*txn).xid));

    /* transaction ID */
    pq_sendint32(out, (*txn).xid);

    /* send the flags field (unused for now) */
    pq_sendbyte(out, flags);

    /* send fields */
    pq_sendint64(out, commit_lsn);
    pq_sendint64(out, (*txn).end_lsn);
    pq_sendint64(out, (*txn).__bindgen_anon_1.commit_time as uint64);
}

/*
 * Read STREAM COMMIT from the output stream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_stream_commit(
    in_: StringInfo,
    commit_data: *mut LogicalRepCommitData,
) -> TransactionId {
    pg_func!(logicalrep_read_stream_commit);

    let xid: TransactionId;
    let flags: uint8;

    xid = pq_getmsgint(in_, 4);

    /* read flags (unused for now) */
    flags = pq_getmsgbyte(in_) as uint8;

    if flags != 0 {
        /* (the uint8 is promoted to int for the %u) */
        elog!(
            ERROR,
            "unrecognized flags %u in commit message",
            flags as c_int as c_uint
        );
    }

    /* read fields */
    (*commit_data).commit_lsn = pq_getmsgint64(in_) as XLogRecPtr;
    (*commit_data).end_lsn = pq_getmsgint64(in_) as XLogRecPtr;
    (*commit_data).committime = pq_getmsgint64(in_);

    xid
}

/*
 * Write STREAM ABORT to the output stream. Note that xid and subxid will be
 * same for the top-level transaction abort.
 *
 * If write_abort_info is true, send the abort_lsn and abort_time fields,
 * otherwise don't.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_write_stream_abort(
    out: StringInfo,
    xid: TransactionId,
    subxid: TransactionId,
    abort_lsn: XLogRecPtr,
    abort_time: TimestampTz,
    write_abort_info: bool,
) {
    pq_sendbyte(out, LOGICAL_REP_MSG_STREAM_ABORT as uint8);

    Assert!(TransactionIdIsValid(xid) && TransactionIdIsValid(subxid));

    /* transaction ID */
    pq_sendint32(out, xid);
    pq_sendint32(out, subxid);

    if write_abort_info {
        pq_sendint64(out, abort_lsn);
        pq_sendint64(out, abort_time as uint64);
    }
}

/*
 * Read STREAM ABORT from the output stream.
 *
 * If read_abort_info is true, read the abort_lsn and abort_time fields,
 * otherwise don't.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_read_stream_abort(
    in_: StringInfo,
    abort_data: *mut LogicalRepStreamAbortData,
    read_abort_info: bool,
) {
    Assert!(!abort_data.is_null());

    (*abort_data).xid = pq_getmsgint(in_, 4);
    (*abort_data).subxid = pq_getmsgint(in_, 4);

    if read_abort_info {
        (*abort_data).abort_lsn = pq_getmsgint64(in_) as XLogRecPtr;
        (*abort_data).abort_time = pq_getmsgint64(in_);
    } else {
        (*abort_data).abort_lsn = InvalidXLogRecPtr as XLogRecPtr;
        (*abort_data).abort_time = 0;
    }
}

/*
 * Get string representing LogicalRepMsgType.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_message_type(action: LogicalRepMsgType) -> *const c_char {
    static mut err_unknown: [c_char; 20] = [0; 20];

    match action {
        LOGICAL_REP_MSG_BEGIN => return c"BEGIN".as_ptr(),
        LOGICAL_REP_MSG_COMMIT => return c"COMMIT".as_ptr(),
        LOGICAL_REP_MSG_ORIGIN => return c"ORIGIN".as_ptr(),
        LOGICAL_REP_MSG_INSERT => return c"INSERT".as_ptr(),
        LOGICAL_REP_MSG_UPDATE => return c"UPDATE".as_ptr(),
        LOGICAL_REP_MSG_DELETE => return c"DELETE".as_ptr(),
        LOGICAL_REP_MSG_TRUNCATE => return c"TRUNCATE".as_ptr(),
        LOGICAL_REP_MSG_RELATION => return c"RELATION".as_ptr(),
        LOGICAL_REP_MSG_TYPE => return c"TYPE".as_ptr(),
        LOGICAL_REP_MSG_MESSAGE => return c"MESSAGE".as_ptr(),
        LOGICAL_REP_MSG_BEGIN_PREPARE => return c"BEGIN PREPARE".as_ptr(),
        LOGICAL_REP_MSG_PREPARE => return c"PREPARE".as_ptr(),
        LOGICAL_REP_MSG_COMMIT_PREPARED => return c"COMMIT PREPARED".as_ptr(),
        LOGICAL_REP_MSG_ROLLBACK_PREPARED => return c"ROLLBACK PREPARED".as_ptr(),
        LOGICAL_REP_MSG_STREAM_START => return c"STREAM START".as_ptr(),
        LOGICAL_REP_MSG_STREAM_STOP => return c"STREAM STOP".as_ptr(),
        LOGICAL_REP_MSG_STREAM_COMMIT => return c"STREAM COMMIT".as_ptr(),
        LOGICAL_REP_MSG_STREAM_ABORT => return c"STREAM ABORT".as_ptr(),
        LOGICAL_REP_MSG_STREAM_PREPARE => return c"STREAM PREPARE".as_ptr(),
        _ => {}
    }

    /*
     * This message provides context in the error raised when applying a
     * logical message. So we can't throw an error here. Return an unknown
     * indicator value so that the original error is still reported.
     */
    /* (the enum, whose values are all non-negative, is passed as an int) */
    snprintf!(
        (&raw mut err_unknown).cast::<c_char>(),
        size_of::<[c_char; 20]>(),
        "??? (%d)",
        action as c_int
    );

    (&raw const err_unknown).cast::<c_char>()
}

/*
 * Check if the column 'att' of a table should be published.
 *
 * 'columns' represents the publication column list (if any) for that table.
 *
 * 'include_gencols_type' value indicates whether generated columns should be
 * published when there is no column list. Typically, this will have the same
 * value as the 'publish_generated_columns' publication parameter.
 *
 * Note that generated columns can be published only when present in a
 * publication column list, or when include_gencols_type is
 * PUBLISH_GENCOLS_STORED.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_should_publish_column(
    att: Form_pg_attribute,
    columns: *mut Bitmapset,
    include_gencols_type: PublishGencolsType,
) -> bool {
    if (*att).attisdropped {
        return false;
    }

    /* If a column list is provided, publish only the cols in that list. */
    if !columns.is_null() {
        return bms_is_member((*att).attnum as c_int, columns);
    }

    /* All non-generated columns are always published. */
    if (*att).attgenerated == 0 {
        return true;
    }

    /*
     * Stored generated columns are only published when the user sets
     * publish_generated_columns as stored.
     */
    if (*att).attgenerated == ATTRIBUTE_GENERATED_STORED as c_char {
        return include_gencols_type == PUBLISH_GENCOLS_STORED;
    }

    false
}

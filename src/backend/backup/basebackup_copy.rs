/*-------------------------------------------------------------------------
 *
 * basebackup_copy.rs
 *	  send basebackup archives using COPY OUT
 *
 * We send a result set with information about the tablespaces to be included
 * in the backup before starting COPY OUT. Then, we start a single COPY OUT
 * operation and transmits all the archives and the manifest if present during
 * the course of that single COPY OUT. Each CopyData message begins with a
 * type byte, allowing us to signal the start of a new archive, or the
 * manifest, by some means other than ending the COPY stream. This also allows
 * for future protocol extensions, since we can include arbitrary information
 * in the message stream as long as we're certain that the client will know
 * what to do with it.
 *
 * An older method that sent each archive using a separate COPY OUT
 * operation is no longer supported.
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/backup/basebackup_copy.rs
 *
 * Ported from basebackup_copy.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};

use pg_sys::*;

pg_check_decl!(bbsink_copystream_new(_));

#[repr(C)]
struct bbsink_copystream {
    /* Common information for all types of sink. */
    base: bbsink,

    /* Are we sending the archives to the client, or somewhere else? */
    send_to_client: bool,

    /*
     * Protocol message buffer. We assemble CopyData protocol messages by
     * setting the first character of this buffer to 'd' (archive or manifest
     * data) and then making base.bbs_buffer point to the second character so
     * that the rest of the data gets copied into the message just where we
     * want it.
     */
    msgbuffer: *mut c_char,

    /*
     * When did we last report progress to the client, and how much progress
     * did we report?
     */
    last_progress_report_time: TimestampTz,
    bytes_done_at_last_time_check: uint64,
}

/* Layout of the C's struct (sizeof/offsetof, compiled on arm64 macOS) */
const _: () = {
    assert!(size_of::<bbsink_copystream>() == 72);
    assert!(offset_of!(bbsink_copystream, base) == 0);
    assert!(offset_of!(bbsink_copystream, send_to_client) == 40);
    assert!(offset_of!(bbsink_copystream, msgbuffer) == 48);
    assert!(offset_of!(bbsink_copystream, last_progress_report_time) == 56);
    assert!(offset_of!(bbsink_copystream, bytes_done_at_last_time_check) == 64);
};

/*
 * We don't want to send progress messages to the client excessively
 * frequently. Ideally, we'd like to send a message when the time since the
 * last message reaches PROGRESS_REPORT_MILLISECOND_THRESHOLD, but checking
 * the system time every time we send a tiny bit of data seems too expensive.
 * So we only check it after the number of bytes since the last check reaches
 * PROGRESS_REPORT_BYTE_INTERVAL.
 */
/* #define	PROGRESS_REPORT_BYTE_INTERVAL				65536 */
const PROGRESS_REPORT_BYTE_INTERVAL: c_int = 65536;
/* #define PROGRESS_REPORT_MILLISECOND_THRESHOLD		1000 */
const PROGRESS_REPORT_MILLISECOND_THRESHOLD: c_int = 1000;

static bbsink_copystream_ops: bbsink_ops = bbsink_ops {
    begin_backup: Some(bbsink_copystream_begin_backup),
    begin_archive: Some(bbsink_copystream_begin_archive),
    archive_contents: Some(bbsink_copystream_archive_contents),
    end_archive: Some(bbsink_copystream_end_archive),
    begin_manifest: Some(bbsink_copystream_begin_manifest),
    manifest_contents: Some(bbsink_copystream_manifest_contents),
    end_manifest: Some(bbsink_copystream_end_manifest),
    end_backup: Some(bbsink_copystream_end_backup),
    cleanup: Some(bbsink_copystream_cleanup),
};

/*
 * Create a new 'copystream' bbsink.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bbsink_copystream_new(send_to_client: bool) -> *mut bbsink {
    let sink: *mut bbsink_copystream = palloc0_object::<bbsink_copystream>();

    /* *((const bbsink_ops **) &sink->base.bbs_ops) = &bbsink_copystream_ops; */
    (*sink).base.bbs_ops = &raw const bbsink_copystream_ops;
    (*sink).send_to_client = send_to_client;

    /* Set up for periodic progress reporting. */
    (*sink).last_progress_report_time = GetCurrentTimestamp();
    (*sink).bytes_done_at_last_time_check = UINT64CONST(0);

    &raw mut (*sink).base
}

/*
 * Send start-of-backup wire protocol messages.
 */
unsafe extern "C" fn bbsink_copystream_begin_backup(sink: *mut bbsink) {
    let mysink: *mut bbsink_copystream = sink.cast::<bbsink_copystream>();
    let state: *mut bbsink_state = (*sink).bbs_state;
    let buf: *mut c_char;

    /*
     * Initialize buffer. We ultimately want to send the archive and manifest
     * data by means of CopyData messages where the payload portion of each
     * message begins with a type byte. However, basebackup.c expects the
     * buffer to be aligned, so we can't just allocate one extra byte for the
     * type byte. Instead, allocate enough extra bytes that the portion of the
     * buffer we reveal to our callers can be aligned, while leaving room to
     * slip the type byte in just beforehand.  That will allow us to ship the
     * data with a single call to pq_putmessage and without needing any extra
     * copying.
     */
    buf = palloc(
        (*mysink)
            .base
            .bbs_buffer_length
            .wrapping_add(MAXIMUM_ALIGNOF as usize),
    )
    .cast::<c_char>();
    (*mysink).msgbuffer = buf.offset((MAXIMUM_ALIGNOF - 1) as isize);
    (*mysink).base.bbs_buffer = buf.offset(MAXIMUM_ALIGNOF as isize);
    *(*mysink).msgbuffer = PqMsg_CopyData as c_char; /* archive or manifest data */

    /* Tell client the backup start location. */
    SendXlogRecPtrResult((*state).startptr, (*state).starttli);

    /* Send client a list of tablespaces. */
    SendTablespaceList((*state).tablespaces);

    /* Send a CommandComplete message */
    pq_puttextmessage(PqMsg_CommandComplete as c_char, c"SELECT".as_ptr());

    /* Begin COPY stream. This will be used for all archives + manifest. */
    SendCopyOutResponse();
}

/*
 * Send a CopyData message announcing the beginning of a new archive.
 */
unsafe extern "C" fn bbsink_copystream_begin_archive(
    sink: *mut bbsink,
    archive_name: *const c_char,
) {
    let state: *mut bbsink_state = (*sink).bbs_state;
    let ti: *mut tablespaceinfo;
    /* uninitialized in the C */
    let mut buf: StringInfoData = core::mem::zeroed();

    ti = list_nth((*state).tablespaces, (*state).tablespace_num).cast::<tablespaceinfo>();
    pq_beginmessage(&raw mut buf, PqMsg_CopyData as c_char);
    pq_sendbyte(&raw mut buf, PqBackupMsg_NewArchive);
    pq_sendstring(&raw mut buf, archive_name);
    pq_sendstring(
        &raw mut buf,
        if (*ti).path.is_null() {
            c"".as_ptr()
        } else {
            (*ti).path
        },
    );
    pq_endmessage(&raw mut buf);
}

/*
 * Send a CopyData message containing a chunk of archive content.
 */
unsafe extern "C" fn bbsink_copystream_archive_contents(sink: *mut bbsink, len: usize) {
    let mysink: *mut bbsink_copystream = sink.cast::<bbsink_copystream>();
    let state: *mut bbsink_state = (*mysink).base.bbs_state;
    /* uninitialized in the C */
    let mut buf: StringInfoData = core::mem::zeroed();
    let targetbytes: uint64;

    /* Send the archive content to the client, if appropriate. */
    if (*mysink).send_to_client {
        /* Add one because we're also sending a leading type byte. */
        pq_putmessage(
            PqMsg_CopyData as c_char,
            (*mysink).msgbuffer,
            len.wrapping_add(1),
        );
    }

    /* Consider whether to send a progress report to the client. */
    targetbytes = (*mysink)
        .bytes_done_at_last_time_check
        .wrapping_add(PROGRESS_REPORT_BYTE_INTERVAL as uint64);
    if targetbytes <= (*state).bytes_done {
        let now: TimestampTz = GetCurrentTimestamp();
        let ms: c_long;

        /*
         * OK, we've sent a decent number of bytes, so check the system time
         * to see whether we're due to send a progress report.
         */
        (*mysink).bytes_done_at_last_time_check = (*state).bytes_done;
        ms = TimestampDifferenceMilliseconds((*mysink).last_progress_report_time, now);

        /*
         * Send a progress report if enough time has passed. Also send one if
         * the system clock was set backward, so that such occurrences don't
         * have the effect of suppressing further progress messages.
         */
        if ms >= PROGRESS_REPORT_MILLISECOND_THRESHOLD as c_long
            || now < (*mysink).last_progress_report_time
        {
            (*mysink).last_progress_report_time = now;

            pq_beginmessage(&raw mut buf, PqMsg_CopyData as c_char);
            pq_sendbyte(&raw mut buf, PqBackupMsg_ProgressReport);
            pq_sendint64(&raw mut buf, (*state).bytes_done);
            pq_endmessage(&raw mut buf);
            pq_flush_if_writable();
        }
    }
}

/*
 * We don't need to explicitly signal the end of the archive; the client
 * will figure out that we've reached the end when we begin the next one,
 * or begin the manifest, or end the COPY stream. However, this seems like
 * a good time to force out a progress report. One reason for that is that
 * if this is the last archive, and we don't force a progress report now,
 * the client will never be told that we sent all the bytes.
 */
unsafe extern "C" fn bbsink_copystream_end_archive(sink: *mut bbsink) {
    let mysink: *mut bbsink_copystream = sink.cast::<bbsink_copystream>();
    let state: *mut bbsink_state = (*mysink).base.bbs_state;
    /* uninitialized in the C */
    let mut buf: StringInfoData = core::mem::zeroed();

    (*mysink).bytes_done_at_last_time_check = (*state).bytes_done;
    (*mysink).last_progress_report_time = GetCurrentTimestamp();
    pq_beginmessage(&raw mut buf, PqMsg_CopyData as c_char);
    pq_sendbyte(&raw mut buf, PqBackupMsg_ProgressReport);
    pq_sendint64(&raw mut buf, (*state).bytes_done);
    pq_endmessage(&raw mut buf);
    pq_flush_if_writable();
}

/*
 * Send a CopyData message announcing the beginning of the backup manifest.
 */
unsafe extern "C" fn bbsink_copystream_begin_manifest(_sink: *mut bbsink) {
    /* uninitialized in the C */
    let mut buf: StringInfoData = core::mem::zeroed();

    pq_beginmessage(&raw mut buf, PqMsg_CopyData as c_char);
    pq_sendbyte(&raw mut buf, PqBackupMsg_Manifest);
    pq_endmessage(&raw mut buf);
}

/*
 * Each chunk of manifest data is sent using a CopyData message.
 */
unsafe extern "C" fn bbsink_copystream_manifest_contents(sink: *mut bbsink, len: usize) {
    let mysink: *mut bbsink_copystream = sink.cast::<bbsink_copystream>();

    if (*mysink).send_to_client {
        /* Add one because we're also sending a leading type byte. */
        pq_putmessage(
            PqMsg_CopyData as c_char,
            (*mysink).msgbuffer,
            len.wrapping_add(1),
        );
    }
}

/*
 * We don't need an explicit terminator for the backup manifest.
 */
unsafe extern "C" fn bbsink_copystream_end_manifest(_sink: *mut bbsink) {
    /* Do nothing. */
}

/*
 * Send end-of-backup wire protocol messages.
 */
unsafe extern "C" fn bbsink_copystream_end_backup(
    _sink: *mut bbsink,
    endptr: XLogRecPtr,
    endtli: TimeLineID,
) {
    SendCopyDone();
    SendXlogRecPtrResult(endptr, endtli);
}

/*
 * Cleanup.
 */
unsafe extern "C" fn bbsink_copystream_cleanup(_sink: *mut bbsink) {
    /* Nothing to do. */
}

/*
 * Send a CopyOutResponse message.
 */
unsafe fn SendCopyOutResponse() {
    /* uninitialized in the C */
    let mut buf: StringInfoData = core::mem::zeroed();

    pq_beginmessage(&raw mut buf, PqMsg_CopyOutResponse as c_char);
    pq_sendbyte(&raw mut buf, 0); /* overall format */
    pq_sendint16(&raw mut buf, 0); /* natts */
    pq_endmessage(&raw mut buf);
}

/*
 * Send a CopyDone message.
 */
unsafe fn SendCopyDone() {
    pq_putemptymessage(PqMsg_CopyDone as c_char);
}

/*
 * Send a single resultset containing just a single
 * XLogRecPtr record (in text format)
 */
unsafe fn SendXlogRecPtrResult(ptr: XLogRecPtr, tli: TimeLineID) {
    let dest: *mut DestReceiver;
    let tstate: *mut TupOutputState;
    let tupdesc: TupleDesc;
    /* uninitialized in the C */
    let mut values: [Datum; 2] = [Datum::default(); 2];
    let nulls: [bool; 2] = [false; 2];

    dest = CreateDestReceiver(DestRemoteSimple);

    tupdesc = CreateTemplateTupleDesc(2);
    TupleDescInitBuiltinEntry(
        tupdesc,
        1 as AttrNumber,
        c"recptr".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );

    /*
     * int8 may seem like a surprising data type for this, but in theory int4
     * would not be wide enough for this, as TimeLineID is unsigned.
     */
    TupleDescInitBuiltinEntry(
        tupdesc,
        2 as AttrNumber,
        c"tli".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );

    TupleDescFinalize(tupdesc);

    /* send RowDescription */
    tstate = begin_tup_output_tupdesc(dest, tupdesc, &raw const TTSOpsVirtual);

    /* Data row */
    values[0] = CStringGetTextDatum(psprintf!(
        "%X/%08X",
        /* LSN_FORMAT_ARGS(ptr) */
        (ptr >> 32) as uint32,
        ptr as uint32
    ));
    values[1] = Int64GetDatum(tli as int64);
    do_tup_output(tstate, values.as_ptr(), nulls.as_ptr());

    end_tup_output(tstate);

    /* Send a CommandComplete message */
    pq_puttextmessage(PqMsg_CommandComplete as c_char, c"SELECT".as_ptr());
}

/*
 * Send a result set via libpq describing the tablespace list.
 */
unsafe fn SendTablespaceList(tablespaces: *mut List) {
    let dest: *mut DestReceiver;
    let tstate: *mut TupOutputState;
    let tupdesc: TupleDesc;
    let mut lc: *mut ListCell;

    dest = CreateDestReceiver(DestRemoteSimple);

    tupdesc = CreateTemplateTupleDesc(3);
    TupleDescInitBuiltinEntry(
        tupdesc,
        1 as AttrNumber,
        c"spcoid".as_ptr(),
        OIDOID as Oid,
        -1,
        0,
    );
    TupleDescInitBuiltinEntry(
        tupdesc,
        2 as AttrNumber,
        c"spclocation".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescInitBuiltinEntry(
        tupdesc,
        3 as AttrNumber,
        c"size".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescFinalize(tupdesc);

    /* send RowDescription */
    tstate = begin_tup_output_tupdesc(dest, tupdesc, &raw const TTSOpsVirtual);

    /* Construct and send the directory information */
    foreach!(lc, tablespaces, {
        let ti: *mut tablespaceinfo = (*lfirst(lc)).cast::<tablespaceinfo>();
        /* uninitialized in the C */
        let mut values: [Datum; 3] = [Datum::default(); 3];
        let mut nulls: [bool; 3] = [false; 3];

        /* Send one datarow message */
        if (*ti).path.is_null() {
            nulls[0] = true;
            nulls[1] = true;
        } else {
            values[0] = ObjectIdGetDatum((*ti).oid);
            values[1] = CStringGetTextDatum((*ti).path);
        }
        if (*ti).size >= 0 {
            /* int64 / int, in int64: cannot overflow for a divisor of 1024 */
            values[2] = Int64GetDatum((*ti).size / 1024);
        } else {
            nulls[2] = true;
        }

        do_tup_output(tstate, values.as_ptr(), nulls.as_ptr());
    });

    end_tup_output(tstate);
}

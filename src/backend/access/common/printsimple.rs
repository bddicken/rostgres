/*-------------------------------------------------------------------------
 *
 * printsimple.rs
 *	  Routines to print out tuples containing only a limited range of
 *	  builtin types without catalog access.  This is intended for
 *	  backends that don't have catalog access because they are not bound
 *	  to a specific database, such as some walsender processes.  It
 *	  doesn't handle standalone backends or protocol versions other than
 *	  3.0, because we don't need such handling for current applications.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/common/printsimple.rs
 *
 * Ported from printsimple.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::MaybeUninit;

use pg_sys::*;

pg_check_decl!(printsimple_startup(_, _, _));
pg_check_decl!(printsimple(_, _));

/*
 * At startup time, send a RowDescription message.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn printsimple_startup(
    self_: *mut DestReceiver,
    operation: c_int,
    tupdesc: TupleDesc,
) {
    let mut buf: MaybeUninit<StringInfoData> = MaybeUninit::uninit();
    let mut i: c_int;

    pq_beginmessage(buf.as_mut_ptr(), PqMsg_RowDescription as c_char);
    pq_sendint16(buf.as_mut_ptr(), (*tupdesc).natts as uint16);

    i = 0;
    while i < (*tupdesc).natts {
        let attr: Form_pg_attribute = TupleDescAttr(tupdesc, i);

        pq_sendstring(buf.as_mut_ptr(), NameStr(&raw const (*attr).attname));
        pq_sendint32(buf.as_mut_ptr(), 0); /* table oid */
        pq_sendint16(buf.as_mut_ptr(), 0); /* attnum */
        pq_sendint32(buf.as_mut_ptr(), (*attr).atttypid as c_int as uint32);
        pq_sendint16(buf.as_mut_ptr(), (*attr).attlen as uint16);
        pq_sendint32(buf.as_mut_ptr(), (*attr).atttypmod as uint32);
        pq_sendint16(buf.as_mut_ptr(), 0); /* format code */
        i += 1;
    }

    pq_endmessage(buf.as_mut_ptr());
}

/*
 * For each tuple, send a DataRow message.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn printsimple(slot: *mut TupleTableSlot, self_: *mut DestReceiver) -> bool {
    pg_func!(printsimple);
    let tupdesc: TupleDesc = (*slot).tts_tupleDescriptor;
    let mut buf: MaybeUninit<StringInfoData> = MaybeUninit::uninit();
    let mut i: c_int;

    /* Make sure the tuple is fully deconstructed */
    slot_getallattrs(slot);

    /* Prepare and send message */
    pq_beginmessage(buf.as_mut_ptr(), PqMsg_DataRow as c_char);
    pq_sendint16(buf.as_mut_ptr(), (*tupdesc).natts as uint16);

    i = 0;
    while i < (*tupdesc).natts {
        let attr: Form_pg_attribute = TupleDescAttr(tupdesc, i);
        let value: Datum;

        if *(*slot).tts_isnull.offset(i as isize) {
            pq_sendint32(buf.as_mut_ptr(), -1i32 as uint32);
            i += 1;
            continue;
        }

        value = *(*slot).tts_values.offset(i as isize);

        /*
         * We can't call the regular type output functions here because we
         * might not have catalog access.  Instead, we must hard-wire
         * knowledge of the required types.
         */
        match (*attr).atttypid {
            x if x == TEXTOID as Oid => {
                let t: *mut text = DatumGetTextPP(value);

                pq_sendcountedtext(
                    buf.as_mut_ptr(),
                    VARDATA_ANY(t),
                    VARSIZE_ANY_EXHDR(t) as c_int,
                );
            }

            x if x == INT4OID as Oid => {
                let num: int32 = DatumGetInt32(value);
                let mut str: [c_char; 12] = [0; 12]; /* sign, 10 digits and '\0' */
                let len: c_int;

                len = pg_ltoa(num, str.as_mut_ptr());
                pq_sendcountedtext(buf.as_mut_ptr(), str.as_ptr(), len);
            }

            x if x == INT8OID as Oid => {
                let num: int64 = DatumGetInt64(value);
                let mut str: [c_char; MAXINT8LEN as usize + 1] = [0; MAXINT8LEN as usize + 1];
                let len: c_int;

                len = pg_lltoa(num, str.as_mut_ptr());
                pq_sendcountedtext(buf.as_mut_ptr(), str.as_ptr(), len);
            }

            x if x == OIDOID as Oid => {
                let num: Oid = DatumGetObjectId(value);
                let mut str: [c_char; 10] = [0; 10]; /* 10 digits */
                let len: c_int;

                len = pg_ultoa_n(num, str.as_mut_ptr());
                pq_sendcountedtext(buf.as_mut_ptr(), str.as_ptr(), len);
            }

            _ => {
                elog!(ERROR, "unsupported type OID: %u", (*attr).atttypid);
            }
        }
        i += 1;
    }

    pq_endmessage(buf.as_mut_ptr());

    true
}

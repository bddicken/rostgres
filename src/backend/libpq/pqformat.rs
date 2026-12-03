/*-------------------------------------------------------------------------
 *
 * pqformat.rs
 *		Routines for formatting and parsing frontend/backend messages
 *
 * Outgoing messages are built up in a StringInfo buffer (which is expansible)
 * and then sent in a single call to pq_putmessage.  This module provides data
 * formatting/conversion routines that are needed to produce valid messages.
 * Note in particular the distinction between "raw data" and "text"; raw data
 * is message protocol characters and binary values that are not subject to
 * character set conversion, while text is converted by character encoding
 * rules.
 *
 * Incoming messages are similarly read into a StringInfo buffer, via
 * pq_getmessage, and then parsed and converted from that using the routines
 * in this module.
 *
 * These same routines support reading and writing of external binary formats
 * (typsend/typreceive routines).  The conversion routines for individual
 * data types are exactly the same, only initialization and completion
 * are different.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *	src/backend/libpq/pqformat.rs
 *
 * Ported from pqformat.c.
 *
 *-------------------------------------------------------------------------
 */
/*
 * INTERFACE ROUTINES
 * Message assembly and output:
 *		pq_beginmessage - initialize StringInfo buffer
 *		pq_sendbyte		- append a raw byte to a StringInfo buffer
 *		pq_sendint		- append a binary integer to a StringInfo buffer
 *		pq_sendint64	- append a binary 8-byte int to a StringInfo buffer
 *		pq_sendfloat4	- append a float4 to a StringInfo buffer
 *		pq_sendfloat8	- append a float8 to a StringInfo buffer
 *		pq_sendbytes	- append raw data to a StringInfo buffer
 *		pq_sendcountedtext - append a counted text string (with character set conversion)
 *		pq_sendtext		- append a text string (with conversion)
 *		pq_sendstring	- append a null-terminated text string (with conversion)
 *		pq_send_ascii_string - append a null-terminated text string (without conversion)
 *		pq_endmessage	- send the completed message to the frontend
 * Note: it is also possible to append data to the StringInfo buffer using
 * the regular StringInfo routines, but this is discouraged since required
 * character set conversion may not occur.
 *
 * typsend support (construct a bytea value containing external binary data):
 *		pq_begintypsend - initialize StringInfo buffer
 *		pq_endtypsend	- return the completed string as a "bytea*"
 *
 * Special-case message output:
 *		pq_puttextmessage - generate a character set-converted message in one step
 *		pq_putemptymessage - convenience routine for message with empty body
 *
 * Message parsing after input:
 *		pq_getmsgbyte	- get a raw byte from a message buffer
 *		pq_getmsgint	- get a binary integer from a message buffer
 *		pq_getmsgint64	- get a binary 8-byte int from a message buffer
 *		pq_getmsgfloat4 - get a float4 from a message buffer
 *		pq_getmsgfloat8 - get a float8 from a message buffer
 *		pq_getmsgbytes	- get raw data from a message buffer
 *		pq_copymsgbytes - copy raw data from a message buffer
 *		pq_getmsgtext	- get a counted text string (with conversion)
 *		pq_getmsgstring - get a null-terminated text string (with conversion)
 *		pq_getmsgrawstring - get a null-terminated text string - NO conversion
 *		pq_getmsgend	- verify message fully consumed
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::size_of;

use pg_sys::libc::{memcpy, strlen};
use pg_sys::*;

pg_check_decl!(pq_beginmessage(_, _));
pg_check_decl!(pq_beginmessage_reuse(_, _));
pg_check_decl!(pq_sendbytes(_, _, _));
pg_check_decl!(pq_sendcountedtext(_, _, _));
pg_check_decl!(pq_sendtext(_, _, _));
pg_check_decl!(pq_sendstring(_, _));
pg_check_decl!(pq_send_ascii_string(_, _));
pg_check_decl!(pq_sendfloat4(_, _));
pg_check_decl!(pq_sendfloat8(_, _));
pg_check_decl!(pq_endmessage(_));
pg_check_decl!(pq_endmessage_reuse(_));
pg_check_decl!(pq_begintypsend(_));
pg_check_decl!(pq_endtypsend(_));
pg_check_decl!(pq_puttextmessage(_, _));
pg_check_decl!(pq_putemptymessage(_));
pg_check_decl!(pq_getmsgbyte(_));
pg_check_decl!(pq_getmsgint(_, _));
pg_check_decl!(pq_getmsgint64(_));
pg_check_decl!(pq_getmsgfloat4(_));
pg_check_decl!(pq_getmsgfloat8(_));
pg_check_decl!(pq_getmsgbytes(_, _));
pg_check_decl!(pq_copymsgbytes(_, _, _));
pg_check_decl!(pq_getmsgtext(_, _, _));
pg_check_decl!(pq_getmsgstring(_));
pg_check_decl!(pq_getmsgrawstring(_));
pg_check_decl!(pq_getmsgend(_));

/* --------------------------------
 *		pq_beginmessage		- initialize for sending a message
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_beginmessage(buf: StringInfo, msgtype: c_char) {
    initStringInfo(buf);

    /*
     * We stash the message type into the buffer's cursor field, expecting
     * that the pq_sendXXX routines won't touch it.  We could alternatively
     * make it the first byte of the buffer contents, but this seems easier.
     */
    (*buf).cursor = msgtype as c_int;
}

/* --------------------------------
 *
 *		pq_beginmessage_reuse - initialize for sending a message, reuse buffer
 *
 * This requires the buffer to be allocated in a sufficiently long-lived
 * memory context.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_beginmessage_reuse(buf: StringInfo, msgtype: c_char) {
    resetStringInfo(buf);

    /*
     * We stash the message type into the buffer's cursor field, expecting
     * that the pq_sendXXX routines won't touch it.  We could alternatively
     * make it the first byte of the buffer contents, but this seems easier.
     */
    (*buf).cursor = msgtype as c_int;
}

/* --------------------------------
 *		pq_sendbytes	- append raw data to a StringInfo buffer
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_sendbytes(buf: StringInfo, data: *const c_void, datalen: c_int) {
    /* use variant that maintains a trailing null-byte, out of caution */
    appendBinaryStringInfo(buf, data, datalen);
}

/* --------------------------------
 *		pq_sendcountedtext - append a counted text string (with character set conversion)
 *
 * The data sent to the frontend by this routine is a 4-byte count field
 * followed by the string.  The count does not include itself, as required by
 * protocol version 3.0.  The passed text string need not be null-terminated,
 * and the data sent to the frontend isn't either.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_sendcountedtext(buf: StringInfo, str: *const c_char, mut slen: c_int) {
    let p: *mut c_char;

    p = pg_server_to_client(str, slen);
    if p.cast_const() != str
    /* actual conversion has been done? */
    {
        /* size_t converted to int */
        slen = strlen(p) as c_int;
        pq_sendint32(buf, slen as uint32);
        appendBinaryStringInfoNT(buf, p as *const c_void, slen);
        pfree(p as *mut c_void);
    } else {
        pq_sendint32(buf, slen as uint32);
        appendBinaryStringInfoNT(buf, str as *const c_void, slen);
    }
}

/* --------------------------------
 *		pq_sendtext		- append a text string (with conversion)
 *
 * The passed text string need not be null-terminated, and the data sent
 * to the frontend isn't either.  Note that this is not actually useful
 * for direct frontend transmissions, since there'd be no way for the
 * frontend to determine the string length.  But it is useful for binary
 * format conversions.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_sendtext(buf: StringInfo, str: *const c_char, mut slen: c_int) {
    let p: *mut c_char;

    p = pg_server_to_client(str, slen);
    if p.cast_const() != str
    /* actual conversion has been done? */
    {
        /* size_t converted to int */
        slen = strlen(p) as c_int;
        appendBinaryStringInfo(buf, p as *const c_void, slen);
        pfree(p as *mut c_void);
    } else {
        appendBinaryStringInfo(buf, str as *const c_void, slen);
    }
}

/* --------------------------------
 *		pq_sendstring	- append a null-terminated text string (with conversion)
 *
 * NB: passed text string must be null-terminated, and so is the data
 * sent to the frontend.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_sendstring(buf: StringInfo, str: *const c_char) {
    /* size_t converted to int */
    let mut slen: c_int = strlen(str) as c_int;
    let p: *mut c_char;

    p = pg_server_to_client(str, slen);
    if p.cast_const() != str
    /* actual conversion has been done? */
    {
        slen = strlen(p) as c_int;
        appendBinaryStringInfoNT(buf, p as *const c_void, slen.wrapping_add(1));
        pfree(p as *mut c_void);
    } else {
        appendBinaryStringInfoNT(buf, str as *const c_void, slen.wrapping_add(1));
    }
}

/* --------------------------------
 *		pq_send_ascii_string	- append a null-terminated text string (without conversion)
 *
 * This function intentionally bypasses encoding conversion, instead just
 * silently replacing any non-7-bit-ASCII characters with question marks.
 * It is used only when we are having trouble sending an error message to
 * the client with normal localization and encoding conversion.  The caller
 * should already have taken measures to ensure the string is just ASCII;
 * the extra work here is just to make certain we don't send a badly encoded
 * string to the client (which might or might not be robust about that).
 *
 * NB: passed text string must be null-terminated, and so is the data
 * sent to the frontend.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_send_ascii_string(buf: StringInfo, mut str: *const c_char) {
    while *str != 0 {
        let mut ch: c_char = *str;
        str = str.add(1);

        if IS_HIGHBIT_SET(ch) != 0 {
            ch = b'?' as c_char;
        }
        appendStringInfoCharMacro(buf, ch);
    }
    appendStringInfoChar(buf, b'\0' as c_char);
}

/* --------------------------------
 *		pq_sendfloat4	- append a float4 to a StringInfo buffer
 *
 * The point of this routine is to localize knowledge of the external binary
 * representation of float4, which is a component of several datatypes.
 *
 * We currently assume that float4 should be byte-swapped in the same way
 * as int4.  This rule is not perfect but it gives us portability across
 * most IEEE-float-using architectures.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_sendfloat4(buf: StringInfo, f: float4) {
    #[repr(C)]
    union Swap4 {
        f: float4,
        i: uint32,
    }
    let swap: Swap4;

    swap = Swap4 { f };
    pq_sendint32(buf, swap.i);
}

/* --------------------------------
 *		pq_sendfloat8	- append a float8 to a StringInfo buffer
 *
 * The point of this routine is to localize knowledge of the external binary
 * representation of float8, which is a component of several datatypes.
 *
 * We currently assume that float8 should be byte-swapped in the same way
 * as int8.  This rule is not perfect but it gives us portability across
 * most IEEE-float-using architectures.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_sendfloat8(buf: StringInfo, f: float8) {
    #[repr(C)]
    union Swap8 {
        f: float8,
        i: int64,
    }
    let swap: Swap8;

    swap = Swap8 { f };
    pq_sendint64(buf, swap.i as uint64);
}

/* --------------------------------
 *		pq_endmessage	- send the completed message to the frontend
 *
 * The data buffer is pfree()d, but if the StringInfo was allocated with
 * makeStringInfo then the caller must still pfree it.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_endmessage(buf: StringInfo) {
    /* msgtype was saved in cursor field */
    /* (int converted to char, and int to size_t, as for the C's call) */
    let _ = pq_putmessage((*buf).cursor as c_char, (*buf).data, (*buf).len as usize);
    /* no need to complain about any failure, since pqcomm.c already did */
    pfree((*buf).data as *mut c_void);
    (*buf).data = core::ptr::null_mut();
}

/* --------------------------------
 *		pq_endmessage_reuse	- send the completed message to the frontend
 *
 * The data buffer is *not* freed, allowing to reuse the buffer with
 * pq_beginmessage_reuse.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_endmessage_reuse(buf: StringInfo) {
    /* msgtype was saved in cursor field */
    let _ = pq_putmessage((*buf).cursor as c_char, (*buf).data, (*buf).len as usize);
}

/* --------------------------------
 *		pq_begintypsend		- initialize for constructing a bytea result
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_begintypsend(buf: StringInfo) {
    initStringInfo(buf);
    /* Reserve four bytes for the bytea length word */
    appendStringInfoCharMacro(buf, b'\0' as c_char);
    appendStringInfoCharMacro(buf, b'\0' as c_char);
    appendStringInfoCharMacro(buf, b'\0' as c_char);
    appendStringInfoCharMacro(buf, b'\0' as c_char);
}

/* --------------------------------
 *		pq_endtypsend	- finish constructing a bytea result
 *
 * The data buffer is returned as the palloc'd bytea value.  (We expect
 * that it will be suitably aligned for this because it has been palloc'd.)
 * We assume the StringInfoData is just a local variable in the caller and
 * need not be pfree'd.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_endtypsend(buf: StringInfo) -> *mut bytea {
    let result: *mut bytea = (*buf).data as *mut bytea;

    /* Insert correct length into bytea length word */
    Assert!((*buf).len >= VARHDRSZ);
    /* int converted to Size */
    SET_VARSIZE(result, (*buf).len as Size);

    result
}

/* --------------------------------
 *		pq_puttextmessage - generate a character set-converted message in one step
 *
 *		This is the same as the pqcomm.c routine pq_putmessage, except that
 *		the message body is a null-terminated string to which encoding
 *		conversion applies.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_puttextmessage(msgtype: c_char, str: *const c_char) {
    /* size_t converted to int */
    let slen: c_int = strlen(str) as c_int;
    let p: *mut c_char;

    p = pg_server_to_client(str, slen);
    if p.cast_const() != str
    /* actual conversion has been done? */
    {
        let _ = pq_putmessage(msgtype, p, strlen(p).wrapping_add(1));
        pfree(p as *mut c_void);
        return;
    }
    /* slen + 1 is computed in int, then converted to size_t */
    let _ = pq_putmessage(msgtype, str, slen.wrapping_add(1) as usize);
}

/* --------------------------------
 *		pq_putemptymessage - convenience routine for message with empty body
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_putemptymessage(msgtype: c_char) {
    let _ = pq_putmessage(msgtype, core::ptr::null(), 0);
}

/* --------------------------------
 *		pq_getmsgbyte	- get a raw byte from a message buffer
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_getmsgbyte(msg: StringInfo) -> c_int {
    pg_func!(pq_getmsgbyte);
    if (*msg).cursor >= (*msg).len {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("no data left in message")
        );
    }
    let cursor: c_int = (*msg).cursor;
    /* cursor < len, so the increment cannot overflow */
    (*msg).cursor = cursor + 1;
    *(*msg).data.offset(cursor as isize) as c_uchar as c_int
}

/* --------------------------------
 *		pq_getmsgint	- get a binary integer from a message buffer
 *
 *		Values are treated as unsigned.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_getmsgint(msg: StringInfo, b: c_int) -> c_uint {
    pg_func!(pq_getmsgint);
    let result: c_uint;
    let mut n8: c_uchar = 0;
    let mut n16: uint16 = 0;
    let mut n32: uint32 = 0;

    match b {
        1 => {
            pq_copymsgbytes(msg, (&raw mut n8).cast::<c_void>(), 1);
            result = n8 as c_uint;
        }
        2 => {
            pq_copymsgbytes(msg, (&raw mut n16).cast::<c_void>(), 2);
            result = pg_ntoh16(n16) as c_uint;
        }
        4 => {
            pq_copymsgbytes(msg, (&raw mut n32).cast::<c_void>(), 4);
            result = pg_ntoh32(n32);
        }
        _ => {
            elog!(ERROR, "unsupported integer size %d", b);
            #[allow(unreachable_code)]
            {
                result = 0; /* keep compiler quiet */
            }
        }
    }
    result
}

/* --------------------------------
 *		pq_getmsgint64	- get a binary 8-byte int from a message buffer
 *
 * It is tempting to merge this with pq_getmsgint, but we'd have to make the
 * result int64 for all data widths --- that could be a big performance
 * hit on machines where int64 isn't efficient.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_getmsgint64(msg: StringInfo) -> int64 {
    let mut n64: uint64 = 0;

    /* sizeof(n64), a size_t, converted to int */
    pq_copymsgbytes(
        msg,
        (&raw mut n64).cast::<c_void>(),
        size_of::<uint64>() as c_int,
    );

    pg_ntoh64(n64) as int64
}

/* --------------------------------
 *		pq_getmsgfloat4 - get a float4 from a message buffer
 *
 * See notes for pq_sendfloat4.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_getmsgfloat4(msg: StringInfo) -> float4 {
    #[repr(C)]
    union Swap4 {
        f: float4,
        i: uint32,
    }
    let swap: Swap4;

    swap = Swap4 {
        i: pq_getmsgint(msg, 4),
    };
    swap.f
}

/* --------------------------------
 *		pq_getmsgfloat8 - get a float8 from a message buffer
 *
 * See notes for pq_sendfloat8.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_getmsgfloat8(msg: StringInfo) -> float8 {
    #[repr(C)]
    union Swap8 {
        f: float8,
        i: int64,
    }
    let swap: Swap8;

    swap = Swap8 {
        i: pq_getmsgint64(msg),
    };
    swap.f
}

/* --------------------------------
 *		pq_getmsgbytes	- get raw data from a message buffer
 *
 *		Returns a pointer directly into the message buffer; note this
 *		may not have any particular alignment.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_getmsgbytes(msg: StringInfo, datalen: c_int) -> *const c_char {
    pg_func!(pq_getmsgbytes);
    let result: *const c_char;

    if datalen < 0 || datalen > (*msg).len.wrapping_sub((*msg).cursor) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("insufficient data left in message")
        );
    }
    result = (*msg).data.offset((*msg).cursor as isize);
    (*msg).cursor = (*msg).cursor.wrapping_add(datalen);
    result
}

/* --------------------------------
 *		pq_copymsgbytes - copy raw data from a message buffer
 *
 *		Same as above, except data is copied to caller's buffer.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_copymsgbytes(msg: StringInfo, buf: *mut c_void, datalen: c_int) {
    pg_func!(pq_copymsgbytes);
    if datalen < 0 || datalen > (*msg).len.wrapping_sub((*msg).cursor) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("insufficient data left in message")
        );
    }
    /* int converted to size_t; datalen is not negative here */
    memcpy(
        buf,
        (*msg).data.offset((*msg).cursor as isize) as *const c_void,
        datalen as usize,
    );
    (*msg).cursor = (*msg).cursor.wrapping_add(datalen);
}

/* --------------------------------
 *		pq_getmsgtext	- get a counted text string (with conversion)
 *
 *		Always returns a pointer to a freshly palloc'd result.
 *		The result has a trailing null, *and* we return its strlen in *nbytes.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_getmsgtext(
    msg: StringInfo,
    rawbytes: c_int,
    nbytes: *mut c_int,
) -> *mut c_char {
    pg_func!(pq_getmsgtext);
    let str: *mut c_char;
    let mut p: *mut c_char;

    if rawbytes < 0 || rawbytes > (*msg).len.wrapping_sub((*msg).cursor) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("insufficient data left in message")
        );
    }
    str = (*msg).data.offset((*msg).cursor as isize);
    (*msg).cursor = (*msg).cursor.wrapping_add(rawbytes);

    p = pg_client_to_server(str, rawbytes);
    if p != str
    /* actual conversion has been done? */
    {
        /* size_t converted to int */
        *nbytes = strlen(p) as c_int;
    } else {
        /* rawbytes + 1 is computed in int, then converted to Size */
        p = palloc(rawbytes.wrapping_add(1) as Size) as *mut c_char;
        memcpy(p as *mut c_void, str as *const c_void, rawbytes as usize);
        *p.offset(rawbytes as isize) = b'\0' as c_char;
        *nbytes = rawbytes;
    }
    p
}

/* --------------------------------
 *		pq_getmsgstring - get a null-terminated text string (with conversion)
 *
 *		May return a pointer directly into the message buffer, or a pointer
 *		to a palloc'd conversion result.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_getmsgstring(msg: StringInfo) -> *const c_char {
    pg_func!(pq_getmsgstring);
    let str: *mut c_char;
    let slen: c_int;

    str = (*msg).data.offset((*msg).cursor as isize);

    /*
     * It's safe to use strlen() here because a StringInfo is guaranteed to
     * have a trailing null byte.  But check we found a null inside the
     * message.
     */
    /* size_t converted to int */
    slen = strlen(str) as c_int;
    if (*msg).cursor.wrapping_add(slen) >= (*msg).len {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("invalid string in message")
        );
    }
    (*msg).cursor = (*msg).cursor.wrapping_add(slen.wrapping_add(1));

    pg_client_to_server(str, slen)
}

/* --------------------------------
 *		pq_getmsgrawstring - get a null-terminated text string - NO conversion
 *
 *		Returns a pointer directly into the message buffer.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_getmsgrawstring(msg: StringInfo) -> *const c_char {
    pg_func!(pq_getmsgrawstring);
    let str: *mut c_char;
    let slen: c_int;

    str = (*msg).data.offset((*msg).cursor as isize);

    /*
     * It's safe to use strlen() here because a StringInfo is guaranteed to
     * have a trailing null byte.  But check we found a null inside the
     * message.
     */
    /* size_t converted to int */
    slen = strlen(str) as c_int;
    if (*msg).cursor.wrapping_add(slen) >= (*msg).len {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("invalid string in message")
        );
    }
    (*msg).cursor = (*msg).cursor.wrapping_add(slen.wrapping_add(1));

    str
}

/* --------------------------------
 *		pq_getmsgend	- verify message fully consumed
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_getmsgend(msg: StringInfo) {
    pg_func!(pq_getmsgend);
    if (*msg).cursor != (*msg).len {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("invalid message format")
        );
    }
}

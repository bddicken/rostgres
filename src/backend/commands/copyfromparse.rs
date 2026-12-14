/*-------------------------------------------------------------------------
 *
 * copyfromparse.rs
 *		Parse CSV/text/binary format for COPY FROM.
 *
 * This file contains routines to parse the text, CSV and binary input
 * formats.  The main entry point is NextCopyFrom(), which parses the
 * next input line and returns it as Datums.
 *
 * In text/CSV mode, the parsing happens in multiple stages:
 *
 * [data source] --> raw_buf --> input_buf --> line_buf --> attribute_buf
 *                1.          2.            3.           4.
 *
 * 1. CopyLoadRawBuf() reads raw data from the input file or client, and
 *    places it into 'raw_buf'.
 *
 * 2. CopyConvertBuf() calls the encoding conversion function to convert
 *    the data in 'raw_buf' from client to server encoding, placing the
 *    converted result in 'input_buf'.
 *
 * 3. CopyReadLine() parses the data in 'input_buf', one line at a time.
 *    It is responsible for finding the next newline marker, taking quote and
 *    escape characters into account according to the COPY options.  The line
 *    is copied into 'line_buf', with quotes and escape characters still
 *    intact.
 *
 * 4. CopyReadAttributesText/CSV() function takes the input line from
 *    'line_buf', and splits it into fields, unescaping the data as required.
 *    The fields are stored in 'attribute_buf', and 'raw_fields' array holds
 *    pointers to each field.
 *
 * If encoding conversion is not required, a shortcut is taken in step 2 to
 * avoid copying the data unnecessarily.  The 'input_buf' pointer is set to
 * point directly to 'raw_buf', so that CopyLoadRawBuf() loads the raw data
 * directly into 'input_buf'.  CopyConvertBuf() then merely validates that
 * the data is valid in the current encoding.
 *
 * In binary mode, the pipeline is much simpler.  Input is loaded into
 * 'raw_buf', and encoding conversion is done in the datatype-specific
 * receive functions, if required.  'input_buf' and 'line_buf' are not used,
 * but 'attribute_buf' is used as a temporary buffer to hold one attribute's
 * data when it's passed the receive function.
 *
 * 'raw_buf' is always 64 kB in size (RAW_BUF_SIZE).  'input_buf' is also
 * 64 kB (INPUT_BUF_SIZE), if encoding conversion is required.  'line_buf'
 * and 'attribute_buf' are expanded on demand, to hold the longest line
 * encountered so far.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/copyfromparse.rs
 *
 * Ported from copyfromparse.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]
#![allow(non_upper_case_globals)]

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
use core::mem::zeroed;
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{isdigit, isxdigit, memchr, memcmp, memcpy, memmove, strcmp, strlen, strncmp};
use pg_sys::*;

use crate::copy::{CopyScanSet, copy_scan_byte, copy_scan_special, copy_small_memcpy};

pg_check_decl!(ReceiveCopyBegin(_));
pg_check_decl!(ReceiveCopyBinaryHeader(_));
pg_check_decl!(NextCopyFromRawFields(_, _, _));
pg_check_decl!(NextCopyFrom(_, _, _, _));
pg_check_decl!(CopyFromTextOneRow(_, _, _, _));
pg_check_decl!(CopyFromCSVOneRow(_, _, _, _));
pg_check_decl!(CopyFromBinaryOneRow(_, _, _, _));

/*
 * port/simd.h defines USE_NO_SIMD when c.h has found neither SSE2 (x86-64)
 * nor Neon (aarch64), from the compiler's target macros.  Its
 * `#ifndef USE_NO_SIMD` is written here as
 * `cfg(any(target_arch = "x86_64", all(target_arch = "aarch64",
 * target_feature = "neon")))`; see src/pg_sys/include/port/simd.rs.
 */

/* #define ISOCTAL(c) (((c) >= '0') && ((c) <= '7')) */
#[inline(always)]
fn ISOCTAL(c: c_char) -> bool {
    (c as c_int >= b'0' as c_int) && (c as c_int <= b'7' as c_int)
}

/* #define OCTVALUE(c) ((c) - '0') */
#[inline(always)]
fn OCTVALUE(c: c_char) -> c_int {
    c as c_int - b'0' as c_int
}

/*
 * These macros centralize code used to process line_buf and input_buf buffers.
 * They are macros because they often do continue/break control and to avoid
 * function call overhead in tight COPY loops.
 *
 * We must use "if (1)" because the usual "do {...} while(0)" wrapper would
 * prevent the continue/break processing from working.  We end the "if (1)"
 * with "else ((void) 0)" to ensure the "if" does not unintentionally match
 * any "else" in the calling code, and to avoid any compiler warnings about
 * empty statements.  See http://www.cit.gu.edu.au/~anthony/info/C/C.macros.
 */

/*
 * This keeps the character read at the top of the loop in the buffer
 * even if there is more than one read-ahead.
 *
 * IF_NEED_REFILL_AND_NOT_EOF_CONTINUE(extralen) contains a `continue` that
 * acts on the caller's loop; it is written out at each use in
 * CopyReadLineText(), whose every use passes 0 and is directly inside the
 * outer loop (labelled 'outer), as
 *
 *     if input_buf_ptr >= copy_buf_len && !hit_eof {
 *         input_buf_ptr = prev_raw_ptr; /* undo fetch */
 *         need_data = true;
 *         continue 'outer;
 *     }
 */

/*
 * This consumes the remainder of the buffer and breaks
 *
 * IF_NEED_REFILL_AND_EOF_BREAK(extralen) contains a `break` that acts on the
 * caller's loop; its only use passes 0, so the `if (extralen)` that would
 * consume the partial character is never taken.  It is written out as
 *
 *     if input_buf_ptr >= copy_buf_len && hit_eof {
 *         /* backslash just before EOF, treat as data char */
 *         result = true;
 *         break 'outer;
 *     }
 */

/*
 * Transfer any approved data to line_buf; must do this to be sure
 * there is some room in input_buf.
 *
 * REFILL_LINEBUF has no control flow of its own: a private function, called
 * with the caller's input_buf_ptr.
 */
#[inline(always)]
unsafe fn REFILL_LINEBUF(cstate: CopyFromState, input_buf_ptr: c_int) {
    if input_buf_ptr > (*cstate).input_buf_index {
        appendBinaryStringInfo(
            &raw mut (*cstate).line_buf,
            (*cstate)
                .input_buf
                .offset((*cstate).input_buf_index as isize) as *const c_void,
            input_buf_ptr - (*cstate).input_buf_index,
        );
        (*cstate).input_buf_index = input_buf_ptr;
    }
}

/* NOTE: there's a copy of this in copyto.c */
/* static const char BinarySignature[11] = "PGCOPY\n\377\r\n\0"; */
static BinarySignature: [u8; 11] = *b"PGCOPY\n\xff\r\n\0";

/* non-export function prototypes */

/* Low-level communications functions */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReceiveCopyBegin(cstate: CopyFromState) {
    let mut buf: MaybeUninit<StringInfoData> = MaybeUninit::uninit();
    let natts: c_int = list_length((*cstate).attnumlist);
    let format: int16 = if (*cstate).opts.format == COPY_FORMAT_BINARY {
        1
    } else {
        0
    };
    let mut i: c_int;

    pq_beginmessage(buf.as_mut_ptr(), PqMsg_CopyInResponse as c_char);
    pq_sendbyte(buf.as_mut_ptr(), format as uint8); /* overall format */
    pq_sendint16(buf.as_mut_ptr(), natts as uint16);
    i = 0;
    while i < natts {
        pq_sendint16(buf.as_mut_ptr(), format as uint16); /* per-column formats */
        i += 1;
    }
    pq_endmessage(buf.as_mut_ptr());
    (*cstate).copy_src = COPY_FRONTEND;
    (*cstate).fe_msgbuf = makeStringInfo();
    /* We *must* flush here to ensure FE knows it can send. */
    pq_flush();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReceiveCopyBinaryHeader(cstate: CopyFromState) {
    pg_func!(ReceiveCopyBinaryHeader);
    let mut readSig: [c_char; 11] = [0; 11];
    let mut tmp: int32 = 0;

    /* Signature */
    if CopyReadBinaryData(cstate, readSig.as_mut_ptr(), 11) != 11
        || memcmp(
            readSig.as_ptr() as *const c_void,
            BinarySignature.as_ptr() as *const c_void,
            11,
        ) != 0
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
            errmsg!("COPY file signature not recognized")
        );
    }
    /* Flags field */
    if !CopyGetInt32(cstate, &raw mut tmp) {
        ereport!(
            ERROR,
            errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
            errmsg!("invalid COPY file header (missing flags)")
        );
    }
    if (tmp & (1 << 16)) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
            errmsg!("invalid COPY file header (WITH OIDS)")
        );
    }
    tmp &= !(1 << 16);
    if (tmp >> 16) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
            errmsg!("unrecognized critical flags in COPY file header")
        );
    }
    /* Header extension length */
    if !CopyGetInt32(cstate, &raw mut tmp) || tmp < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
            errmsg!("invalid COPY file header (missing length)")
        );
    }
    /* Skip extension header, if present */
    /* while (tmp-- > 0): tmp is not read after the loop */
    while tmp > 0 {
        tmp -= 1;
        if CopyReadBinaryData(cstate, readSig.as_mut_ptr(), 1) != 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                errmsg!("invalid COPY file header (wrong length)")
            );
        }
    }
}

/*
 * CopyGetData reads data from the source (file or frontend)
 *
 * We attempt to read at least minread, and at most maxread, bytes from
 * the source.  The actual number of bytes read is returned; if this is
 * less than minread, EOF was detected.
 *
 * Note: when copying from the frontend, we expect a proper EOF mark per
 * protocol; if the frontend simply drops the connection, we raise error.
 * It seems unwise to allow the COPY IN to complete normally in that case.
 *
 * NB: no data conversion is applied here.
 */
unsafe fn CopyGetData(
    cstate: CopyFromState,
    mut databuf: *mut c_void,
    minread: c_int,
    mut maxread: c_int,
) -> c_int {
    pg_func!(CopyGetData);
    let mut bytesread: c_int = 0;

    match (*cstate).copy_src {
        COPY_FILE => {
            pgstat_report_wait_start(WAIT_EVENT_COPY_FROM_READ);
            bytesread = fread(databuf, 1, maxread as _, (*cstate).copy_file) as c_int;
            pgstat_report_wait_end();
            if ferror((*cstate).copy_file) != 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not read from COPY file: %m")
                );
            }
            if bytesread == 0 {
                (*cstate).raw_reached_eof = true;
            }
        }
        COPY_FRONTEND => {
            while maxread > 0 && bytesread < minread && !(*cstate).raw_reached_eof {
                let mut avail: c_int;

                while (*(*cstate).fe_msgbuf).cursor >= (*(*cstate).fe_msgbuf).len {
                    /* Try to receive another message */
                    let mut mtype: c_int;
                    let mut maxmsglen: c_int;

                    /* readmessage: the target of the goto below */
                    'readmessage: loop {
                        HOLD_CANCEL_INTERRUPTS();
                        pq_startmsgread();
                        mtype = pq_getbyte();
                        if mtype == EOF {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_CONNECTION_FAILURE),
                                errmsg!(
                                    "unexpected EOF on client connection with an open transaction"
                                )
                            );
                        }
                        /* Validate message type and set packet size limit */
                        match mtype {
                            m if m == PqMsg_CopyData as c_int => {
                                maxmsglen = PQ_LARGE_MESSAGE_LIMIT as c_int;
                            }
                            m if m == PqMsg_CopyDone as c_int
                                || m == PqMsg_CopyFail as c_int
                                || m == PqMsg_Flush as c_int
                                || m == PqMsg_Sync as c_int =>
                            {
                                maxmsglen = PQ_SMALL_MESSAGE_LIMIT;
                            }
                            _ => {
                                ereport!(
                                    ERROR,
                                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                                    errmsg!(
                                        "unexpected message type 0x%02X during COPY from stdin",
                                        mtype as c_uint
                                    )
                                );
                            }
                        }
                        /* Now collect the message body */
                        if pq_getmessage((*cstate).fe_msgbuf, maxmsglen) != 0 {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_CONNECTION_FAILURE),
                                errmsg!(
                                    "unexpected EOF on client connection with an open transaction"
                                )
                            );
                        }
                        RESUME_CANCEL_INTERRUPTS();
                        /* ... and process it */
                        match mtype {
                            m if m == PqMsg_CopyData as c_int => {}
                            m if m == PqMsg_CopyDone as c_int => {
                                /* COPY IN correctly terminated by frontend */
                                (*cstate).raw_reached_eof = true;
                                return bytesread;
                            }
                            m if m == PqMsg_CopyFail as c_int => {
                                ereport!(
                                    ERROR,
                                    errcode(ERRCODE_QUERY_CANCELED),
                                    errmsg!(
                                        "COPY from stdin failed: %s",
                                        pq_getmsgstring((*cstate).fe_msgbuf)
                                    )
                                );
                            }
                            m if m == PqMsg_Flush as c_int || m == PqMsg_Sync as c_int => {
                                /*
                                 * Ignore Flush/Sync for the convenience of client
                                 * libraries (such as libpq) that may send those
                                 * without noticing that the command they just
                                 * sent was COPY.
                                 */
                                /* goto readmessage; */
                                continue 'readmessage;
                            }
                            _ => {
                                Assert!(false); /* NOT REACHED */
                            }
                        }
                        break;
                    }
                }
                avail = (*(*cstate).fe_msgbuf).len - (*(*cstate).fe_msgbuf).cursor;
                if avail > maxread {
                    avail = maxread;
                }
                pq_copymsgbytes((*cstate).fe_msgbuf, databuf, avail);
                databuf = (databuf as *mut c_char).offset(avail as isize) as *mut c_void;
                maxread -= avail;
                bytesread += avail;
            }
        }
        COPY_CALLBACK => {
            bytesread = (*cstate).data_source_cb.unwrap_unchecked()(databuf, minread, maxread);
        }
        _ => {}
    }

    bytesread
}

/*
 * These functions do apply some data conversion
 */

/*
 * CopyGetInt32 reads an int32 that appears in network byte order
 *
 * Returns true if OK, false if EOF
 */
#[inline]
unsafe fn CopyGetInt32(cstate: CopyFromState, val: *mut int32) -> bool {
    let mut buf: uint32 = 0;

    if CopyReadBinaryData(
        cstate,
        (&raw mut buf) as *mut c_char,
        size_of::<uint32>() as c_int,
    ) as usize
        != size_of::<uint32>()
    {
        *val = 0; /* suppress compiler warning */
        return false;
    }
    *val = pg_ntoh32(buf) as int32;
    true
}

/*
 * CopyGetInt16 reads an int16 that appears in network byte order
 */
#[inline]
unsafe fn CopyGetInt16(cstate: CopyFromState, val: *mut int16) -> bool {
    let mut buf: uint16 = 0;

    if CopyReadBinaryData(
        cstate,
        (&raw mut buf) as *mut c_char,
        size_of::<uint16>() as c_int,
    ) as usize
        != size_of::<uint16>()
    {
        *val = 0; /* suppress compiler warning */
        return false;
    }
    *val = pg_ntoh16(buf) as int16;
    true
}

/*
 * Perform encoding conversion on data in 'raw_buf', writing the converted
 * data into 'input_buf'.
 *
 * On entry, there must be some data to convert in 'raw_buf'.
 */
unsafe fn CopyConvertBuf(cstate: CopyFromState) {
    /*
     * If the file and server encoding are the same, no encoding conversion is
     * required.  However, we still need to verify that the input is valid for
     * the encoding.
     */
    if !(*cstate).need_transcoding {
        /*
         * When conversion is not required, input_buf and raw_buf are the
         * same.  raw_buf_len is the total number of bytes in the buffer, and
         * input_buf_len tracks how many of those bytes have already been
         * verified.
         */
        let preverifiedlen: c_int = (*cstate).input_buf_len;
        let unverifiedlen: c_int = (*cstate).raw_buf_len - (*cstate).input_buf_len;
        let nverified: c_int;

        if unverifiedlen == 0 {
            /*
             * If no more raw data is coming, report the EOF to the caller.
             */
            if (*cstate).raw_reached_eof {
                (*cstate).input_reached_eof = true;
            }
            return;
        }

        /*
         * Verify the new data, including any residual unverified bytes from
         * previous round.
         */
        nverified = pg_encoding_verifymbstr(
            (*cstate).file_encoding,
            (*cstate).raw_buf.offset(preverifiedlen as isize),
            unverifiedlen,
        );
        if nverified == 0 {
            /*
             * Could not verify anything.
             *
             * If there is no more raw input data coming, it means that there
             * was an incomplete multi-byte sequence at the end.  Also, if
             * there's "enough" input left, we should be able to verify at
             * least one character, and a failure to do so means that we've
             * hit an invalid byte sequence.
             */
            if (*cstate).raw_reached_eof
                || unverifiedlen >= pg_encoding_max_length((*cstate).file_encoding)
            {
                (*cstate).input_reached_error = true;
            }
            return;
        }
        (*cstate).input_buf_len += nverified;
    } else {
        /*
         * Encoding conversion is needed.
         */
        let nbytes: c_int;
        let src: *mut c_uchar;
        let srclen: c_int;
        let dst: *mut c_uchar;
        let dstlen: c_int;
        let convertedlen: c_int;

        if (*cstate).raw_buf_len - (*cstate).raw_buf_index == 0 {
            /*
             * If no more raw data is coming, report the EOF to the caller.
             */
            if (*cstate).raw_reached_eof {
                (*cstate).input_reached_eof = true;
            }
            return;
        }

        /*
         * First, copy down any unprocessed data.
         */
        nbytes = (*cstate).input_buf_len - (*cstate).input_buf_index;
        if nbytes > 0 && (*cstate).input_buf_index > 0 {
            memmove(
                (*cstate).input_buf as *mut c_void,
                (*cstate)
                    .input_buf
                    .offset((*cstate).input_buf_index as isize) as *const c_void,
                nbytes as usize,
            );
        }
        (*cstate).input_buf_index = 0;
        (*cstate).input_buf_len = nbytes;
        *(*cstate).input_buf.offset(nbytes as isize) = b'\0' as c_char;

        src = (*cstate).raw_buf.offset((*cstate).raw_buf_index as isize) as *mut c_uchar;
        srclen = (*cstate).raw_buf_len - (*cstate).raw_buf_index;
        dst = (*cstate).input_buf.offset((*cstate).input_buf_len as isize) as *mut c_uchar;
        dstlen = INPUT_BUF_SIZE - (*cstate).input_buf_len + 1;

        /*
         * Do the conversion.  This might stop short, if there is an invalid
         * byte sequence in the input.  We'll convert as much as we can in
         * that case.
         *
         * Note: Even if we hit an invalid byte sequence, we don't report the
         * error until all the valid bytes have been consumed.  The input
         * might contain an end-of-input marker (\.), and we don't want to
         * report an error if the invalid byte sequence is after the
         * end-of-input marker.  We might unnecessarily convert some data
         * after the end-of-input marker as long as it's valid for the
         * encoding, but that's harmless.
         */
        convertedlen = pg_do_encoding_conversion_buf(
            (*cstate).conversion_proc,
            (*cstate).file_encoding,
            GetDatabaseEncoding(),
            src,
            srclen,
            dst,
            dstlen,
            true,
        );
        if convertedlen == 0 {
            /*
             * Could not convert anything.  If there is no more raw input data
             * coming, it means that there was an incomplete multi-byte
             * sequence at the end.  Also, if there is plenty of input left,
             * we should be able to convert at least one character, so a
             * failure to do so must mean that we've hit a byte sequence
             * that's invalid.
             */
            if (*cstate).raw_reached_eof || srclen >= MAX_CONVERSION_INPUT_LENGTH {
                (*cstate).input_reached_error = true;
            }
            return;
        }
        (*cstate).raw_buf_index += convertedlen;
        /* int += size_t: computed in size_t, converted back to int */
        (*cstate).input_buf_len =
            ((*cstate).input_buf_len as usize).wrapping_add(strlen(dst as *const c_char)) as c_int;
    }
}

/*
 * Report an encoding or conversion error.
 */
unsafe fn CopyConversionError(cstate: CopyFromState) {
    pg_func!(CopyConversionError);
    Assert!((*cstate).raw_buf_len > 0);
    Assert!((*cstate).input_reached_error);

    if !(*cstate).need_transcoding {
        /*
         * Everything up to input_buf_len was successfully verified, and
         * input_buf_len points to the invalid or incomplete character.
         */
        report_invalid_encoding(
            (*cstate).file_encoding,
            (*cstate).raw_buf.offset((*cstate).input_buf_len as isize),
            (*cstate).raw_buf_len - (*cstate).input_buf_len,
        );
    } else {
        /*
         * raw_buf_index points to the invalid or untranslatable character. We
         * let the conversion routine report the error, because it can provide
         * a more specific error message than we could here.  An earlier call
         * to the conversion routine in CopyConvertBuf() detected that there
         * is an error, now we call the conversion routine again with
         * noError=false, to have it throw the error.
         */
        let src: *mut c_uchar;
        let srclen: c_int;
        let dst: *mut c_uchar;
        let dstlen: c_int;

        src = (*cstate).raw_buf.offset((*cstate).raw_buf_index as isize) as *mut c_uchar;
        srclen = (*cstate).raw_buf_len - (*cstate).raw_buf_index;
        dst = (*cstate).input_buf.offset((*cstate).input_buf_len as isize) as *mut c_uchar;
        dstlen = INPUT_BUF_SIZE - (*cstate).input_buf_len + 1;

        let _ = pg_do_encoding_conversion_buf(
            (*cstate).conversion_proc,
            (*cstate).file_encoding,
            GetDatabaseEncoding(),
            src,
            srclen,
            dst,
            dstlen,
            false,
        );

        /*
         * The conversion routine should have reported an error, so this
         * should not be reached.
         */
        elog!(ERROR, "encoding conversion failed without error");
    }
}

/*
 * Load more data from data source to raw_buf.
 *
 * If RAW_BUF_BYTES(cstate) > 0, the unprocessed bytes are moved to the
 * beginning of the buffer, and we load new data after that.
 */
unsafe fn CopyLoadRawBuf(cstate: CopyFromState) {
    let mut nbytes: c_int;
    let inbytes: c_int;

    /*
     * In text mode, if encoding conversion is not required, raw_buf and
     * input_buf point to the same buffer.  Their len/index better agree, too.
     */
    if (*cstate).raw_buf == (*cstate).input_buf {
        Assert!(!(*cstate).need_transcoding);
        Assert!((*cstate).raw_buf_index == (*cstate).input_buf_index);
        Assert!((*cstate).input_buf_len <= (*cstate).raw_buf_len);
    }

    /*
     * Copy down the unprocessed data if any.
     */
    nbytes = (*cstate).raw_buf_len - (*cstate).raw_buf_index;
    if nbytes > 0 && (*cstate).raw_buf_index > 0 {
        memmove(
            (*cstate).raw_buf as *mut c_void,
            (*cstate).raw_buf.offset((*cstate).raw_buf_index as isize) as *const c_void,
            nbytes as usize,
        );
    }
    (*cstate).raw_buf_len -= (*cstate).raw_buf_index;
    (*cstate).raw_buf_index = 0;

    /*
     * If raw_buf and input_buf are in fact the same buffer, adjust the
     * input_buf variables, too.
     */
    if (*cstate).raw_buf == (*cstate).input_buf {
        (*cstate).input_buf_len -= (*cstate).input_buf_index;
        (*cstate).input_buf_index = 0;
    }

    /* Load more data */
    inbytes = CopyGetData(
        cstate,
        (*cstate).raw_buf.offset((*cstate).raw_buf_len as isize) as *mut c_void,
        1,
        RAW_BUF_SIZE - (*cstate).raw_buf_len,
    );
    /* inbytes is what a data source returned: wrapping */
    nbytes = nbytes.wrapping_add(inbytes);
    *(*cstate).raw_buf.offset(nbytes as isize) = b'\0' as c_char;
    (*cstate).raw_buf_len = nbytes;

    (*cstate).bytes_processed = (*cstate).bytes_processed.wrapping_add(inbytes as uint64);
    pgstat_progress_update_param(
        PROGRESS_COPY_BYTES_PROCESSED,
        (*cstate).bytes_processed as int64,
    );

    if inbytes == 0 {
        (*cstate).raw_reached_eof = true;
    }
}

/*
 * CopyLoadInputBuf loads some more data into input_buf
 *
 * On return, at least one more input character is loaded into
 * input_buf, or input_reached_eof is set.
 *
 * If INPUT_BUF_BYTES(cstate) > 0, the unprocessed bytes are moved to the start
 * of the buffer and then we load more data after that.
 *
 * If "speculative" is true, this function skips reporting any encoding or
 * conversion errors, provided there are still data for the caller to process.
 * It also won't read past a backslash in text mode, since that might begin an
 * end-of-copy marker (in which case there's no point in waiting for more data,
 * which might not materialize anyway).  Such callers must be prepared for this
 * function to return without loading anything.
 */
unsafe fn CopyLoadInputBuf(cstate: CopyFromState, speculative: bool) {
    let nbytes: c_int = (*cstate).input_buf_len - (*cstate).input_buf_index;

    /*
     * If "speculative" is true and we're in text mode, refuse to wait for
     * more input if there's a backslash in the buffer that the caller still
     * needs to process.  That might be the start of an end-of-copy marker. If
     * it _is_ an end-of-copy marker, we don't need any more data, and more
     * data might not show up, anyway (e.g., from a pipe that was left open).
     */
    if speculative
        && (*cstate).opts.format == COPY_FORMAT_TEXT
        && !memchr(
            (*cstate)
                .input_buf
                .offset((*cstate).input_buf_index as isize) as *const c_void,
            b'\\' as c_int,
            nbytes as usize,
        )
        .is_null()
    {
        return;
    }

    /*
     * The caller has updated input_buf_index to indicate how much of the
     * input has been consumed and isn't needed anymore.  If input_buf is the
     * same physical area as raw_buf, update raw_buf_index accordingly.
     */
    if (*cstate).raw_buf == (*cstate).input_buf {
        Assert!(!(*cstate).need_transcoding);
        Assert!((*cstate).input_buf_index >= (*cstate).raw_buf_index);
        (*cstate).raw_buf_index = (*cstate).input_buf_index;
    }

    loop {
        /* If we now have some unconverted data, try to convert it */
        CopyConvertBuf(cstate);

        /* If we now have some more input bytes ready, return them */
        if (*cstate).input_buf_len - (*cstate).input_buf_index > nbytes {
            return;
        }

        /*
         * If we reached an invalid byte sequence, or we're at an incomplete
         * multi-byte character but there is no more raw input data, report
         * conversion error.  As an exception, if "speculative" is true and
         * there are still data for the caller to process, just return
         * instead.
         */
        if (*cstate).input_reached_error {
            if speculative && (*cstate).input_buf_len - (*cstate).input_buf_index > 0 {
                return;
            }
            CopyConversionError(cstate);
        }

        /* no more input, and everything has been converted */
        if (*cstate).input_reached_eof {
            break;
        }

        /* Try to load more raw data */
        Assert!(!(*cstate).raw_reached_eof);
        CopyLoadRawBuf(cstate);
    }
}

/*
 * CopyReadBinaryData
 *
 * Reads up to 'nbytes' bytes from cstate->copy_file via cstate->raw_buf
 * and writes them to 'dest'.  Returns the number of bytes read (which
 * would be less than 'nbytes' only if we reach EOF).
 */
unsafe fn CopyReadBinaryData(cstate: CopyFromState, mut dest: *mut c_char, nbytes: c_int) -> c_int {
    let mut copied_bytes: c_int = 0;

    if (*cstate).raw_buf_len - (*cstate).raw_buf_index >= nbytes {
        /* Enough bytes are present in the buffer. */
        memcpy(
            dest as *mut c_void,
            (*cstate).raw_buf.offset((*cstate).raw_buf_index as isize) as *const c_void,
            nbytes as usize,
        );
        (*cstate).raw_buf_index += nbytes;
        copied_bytes = nbytes;
    } else {
        /*
         * Not enough bytes in the buffer, so must read from the file.  Need
         * to loop since 'nbytes' could be larger than the buffer size.
         */
        loop {
            let copy_bytes: c_int;

            /* Load more data if buffer is empty. */
            if (*cstate).raw_buf_len - (*cstate).raw_buf_index == 0 {
                CopyLoadRawBuf(cstate);
                if (*cstate).raw_reached_eof {
                    break; /* EOF */
                }
            }

            /* Transfer some bytes. */
            copy_bytes = Min(
                nbytes - copied_bytes,
                (*cstate).raw_buf_len - (*cstate).raw_buf_index,
            );
            memcpy(
                dest as *mut c_void,
                (*cstate).raw_buf.offset((*cstate).raw_buf_index as isize) as *const c_void,
                copy_bytes as usize,
            );
            (*cstate).raw_buf_index += copy_bytes;
            dest = dest.offset(copy_bytes as isize);
            copied_bytes += copy_bytes;
            if copied_bytes >= nbytes {
                break;
            }
        }
    }

    copied_bytes
}

/*
 * This function is exposed for use by extensions that read raw fields in the
 * next line. See NextCopyFromRawFieldsInternal() for details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn NextCopyFromRawFields(
    cstate: CopyFromState,
    fields: *mut *mut *mut c_char,
    nfields: *mut c_int,
) -> bool {
    NextCopyFromRawFieldsInternal(
        cstate,
        fields,
        nfields,
        (*cstate).opts.format == COPY_FORMAT_CSV,
    )
}

/*
 * Workhorse for NextCopyFromRawFields().
 *
 * Read raw fields in the next line for COPY FROM in text or csv mode. Return
 * false if no more lines.
 *
 * An internal temporary buffer is returned via 'fields'. It is valid until
 * the next call of the function. Since the function returns all raw fields
 * in the input file, 'nfields' could be different from the number of columns
 * in the relation.
 *
 * NOTE: force_not_null option are not applied to the returned fields.
 *
 * We use pg_always_inline to reduce function call overhead
 * and to help compilers to optimize away the 'is_csv' condition when called
 * by internal functions such as CopyFromTextLikeOneRow().
 */
#[inline(always)]
unsafe fn NextCopyFromRawFieldsInternal(
    cstate: CopyFromState,
    fields: *mut *mut *mut c_char,
    nfields: *mut c_int,
    is_csv: bool,
) -> bool {
    pg_func!(NextCopyFromRawFieldsInternal);
    let mut fldct: c_int;
    let mut done: bool = false;

    /* only available for text or csv input */
    Assert!((*cstate).opts.format == COPY_FORMAT_TEXT || (*cstate).opts.format == COPY_FORMAT_CSV);

    /* on input check that the header line is correct if needed */
    if (*cstate).cur_lineno == 0 && (*cstate).opts.header_line != COPY_HEADER_FALSE {
        let mut cur: *mut ListCell;
        let tupDesc: TupleDesc;
        let mut lines_to_skip: c_int = (*cstate).opts.header_line;

        /* If set to "match", one header line is skipped */
        if (*cstate).opts.header_line == COPY_HEADER_MATCH {
            lines_to_skip = 1;
        }

        tupDesc = RelationGetDescr((*cstate).rel);

        let mut i: c_int = 0;
        while i < lines_to_skip {
            (*cstate).cur_lineno = (*cstate).cur_lineno.wrapping_add(1);
            done = CopyReadLine(cstate, is_csv);
            if done {
                break;
            }
            i += 1;
        }

        if (*cstate).opts.header_line == COPY_HEADER_MATCH {
            let mut fldnum: c_int;

            if is_csv {
                fldct = CopyReadAttributesCSV(cstate);
            } else {
                fldct = CopyReadAttributesText(cstate);
            }

            if fldct != list_length((*cstate).attnumlist) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                    errmsg!(
                        "wrong number of fields in header line: got %d, expected %d",
                        fldct,
                        list_length((*cstate).attnumlist)
                    )
                );
            }

            fldnum = 0;
            foreach!(cur, (*cstate).attnumlist, {
                let attnum: c_int = *lfirst_int(cur);
                let colName: *mut c_char;
                let attr: Form_pg_attribute = TupleDescAttr(tupDesc, attnum - 1);

                Assert!(fldnum < (*cstate).max_fields);

                colName = *(*cstate).raw_fields.offset(fldnum as isize);
                fldnum += 1;
                if colName.is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                        errmsg!(
                            "column name mismatch in header line field %d: got null value (\"%s\"), expected \"%s\"",
                            fldnum,
                            (*cstate).opts.null_print,
                            NameStr(&raw const (*attr).attname)
                        )
                    );
                }

                if namestrcmp(&raw mut (*attr).attname, colName) != 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                        errmsg!(
                            "column name mismatch in header line field %d: got \"%s\", expected \"%s\"",
                            fldnum,
                            colName,
                            NameStr(&raw const (*attr).attname)
                        )
                    );
                }
            });
        }

        if done {
            return false;
        }
    }

    (*cstate).cur_lineno = (*cstate).cur_lineno.wrapping_add(1);

    /* Actually read the line into memory here */
    done = CopyReadLine(cstate, is_csv);

    /*
     * EOF at start of line means we're done.  If we see EOF after some
     * characters, we act as though it was newline followed by EOF, ie,
     * process the line and then exit loop on next iteration.
     */
    if done && (*cstate).line_buf.len == 0 {
        return false;
    }

    /* Parse the line into de-escaped field values */
    if is_csv {
        fldct = CopyReadAttributesCSV(cstate);
    } else {
        fldct = CopyReadAttributesText(cstate);
    }

    *fields = (*cstate).raw_fields;
    *nfields = fldct;
    true
}

/*
 * Read next tuple from file for COPY FROM. Return false if no more tuples.
 *
 * 'econtext' is used to evaluate default expression for each column that is
 * either not read from the file or is using the DEFAULT option of COPY FROM.
 * It can be NULL when no default values are used, i.e. when all columns are
 * read from the file, and DEFAULT option is unset.
 *
 * 'values' and 'nulls' arrays must be the same length as columns of the
 * relation passed to BeginCopyFrom. This function fills the arrays.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn NextCopyFrom(
    cstate: CopyFromState,
    econtext: *mut ExprContext,
    values: *mut Datum,
    nulls: *mut bool,
) -> bool {
    let tupDesc: TupleDesc;
    let num_phys_attrs: AttrNumber;
    let num_defaults: AttrNumber = (*cstate).num_defaults;
    let mut i: c_int;
    let defmap: *mut c_int = (*cstate).defmap;
    let defexprs: *mut *mut ExprState = (*cstate).defexprs;

    tupDesc = RelationGetDescr((*cstate).rel);
    num_phys_attrs = (*tupDesc).natts as AttrNumber;

    /* Initialize all values for row to NULL */
    /*
     * PERF: 19.0 does these with three MemSet()s, two of them calls of
     * memset().  For a table of up to 32 columns the same stores are done
     * here one element at a time.  (Volatile stores, so that the compiler
     * does not turn the loops back into calls of memset().)
     */
    if num_phys_attrs as c_int <= 32 {
        let mut k: isize = 0;

        while k < num_phys_attrs as isize {
            values.offset(k).write_volatile(0 as Datum);
            nulls.offset(k).write_volatile(true);
            (*cstate).defaults.offset(k).write_volatile(false);
            k += 1;
        }
    } else {
        MemSet(
            values,
            0,
            (num_phys_attrs as Size).wrapping_mul(size_of::<Datum>()),
        );
        MemSet(
            nulls,
            true as c_int,
            (num_phys_attrs as Size).wrapping_mul(size_of::<bool>()),
        );
        MemSet(
            (*cstate).defaults,
            false as c_int,
            (num_phys_attrs as Size).wrapping_mul(size_of::<bool>()),
        );
    }

    /* Get one row from source */
    if !(*(*cstate).routine).CopyFromOneRow.unwrap_unchecked()(cstate, econtext, values, nulls) {
        return false;
    }

    /*
     * Now compute and insert any defaults available for the columns not
     * provided by the input data.  Anything not processed here or above will
     * remain NULL.
     */
    i = 0;
    while i < num_defaults as c_int {
        let d: c_int = *defmap.offset(i as isize);

        /*
         * The caller must supply econtext and have switched into the
         * per-tuple memory context in it.
         */
        Assert!(!econtext.is_null());
        Assert!(CurrentMemoryContext == (*econtext).ecxt_per_tuple_memory);

        *values.offset(d as isize) = ExecEvalExpr(
            *defexprs.offset(d as isize),
            econtext,
            nulls.offset(d as isize),
        );
        i += 1;
    }

    true
}

/*
 * PERF: InputFunctionCallSafe() for one attribute.  19.0 calls it for every
 * field: it fills in a FunctionCallInfo, calls the type's input function
 * through it, then checks escontext and the null flag.  For a non-null
 * string and one of the built-in input functions below, this does what that
 * function does, directly; then the same SOFT_ERROR_OCCURRED() test.  The
 * null-flag checks cannot fail for these functions, which never return
 * NULL.  The function is identified by fn_oid: fmgr_info() resolves a
 * built-in OID to the built-in code, with no hook (fmgr_isbuiltin()).
 *	int2in, int4in, int8in: pg_strtoint16/32/64_safe(num, fcinfo->context)
 *	float8in: float8in_internal(num, NULL, "double precision", num, context)
 *	textin: cstring_to_text(inputText)
 * Errors are raised from the same functions, under the same error context
 * callbacks, as when they are called through fmgr.
 */
#[inline(always)]
unsafe fn CopyInputFunctionCallSafe(
    flinfo: *mut FmgrInfo,
    str: *mut c_char,
    typioparam: Oid,
    typmod: int32,
    escontext: *mut Node,
    result: *mut Datum,
) -> bool {
    if !str.is_null() {
        let fn_oid: Oid = (*flinfo).fn_oid;

        if fn_oid == F_INT4IN as Oid {
            *result = Int32GetDatum(pg_strtoint32_safe(str, escontext));
        } else if fn_oid == F_INT8IN as Oid {
            *result = Int64GetDatum(pg_strtoint64_safe(str, escontext));
        } else if fn_oid == F_INT2IN as Oid {
            *result = Int16GetDatum(pg_strtoint16_safe(str, escontext));
        } else if fn_oid == F_FLOAT8IN as Oid {
            *result = Float8GetDatum(float8in_internal(
                str,
                null_mut(),
                c"double precision".as_ptr(),
                str,
                escontext,
            ));
        } else if fn_oid == F_TEXTIN as Oid {
            *result = PointerGetDatum(cstring_to_text(str));
        } else {
            return InputFunctionCallSafe(flinfo, str, typioparam, typmod, escontext, result);
        }
        return !SOFT_ERROR_OCCURRED(escontext);
    }
    InputFunctionCallSafe(flinfo, str, typioparam, typmod, escontext, result)
}

/* Implementation of the per-row callback for text format */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CopyFromTextOneRow(
    cstate: CopyFromState,
    econtext: *mut ExprContext,
    values: *mut Datum,
    nulls: *mut bool,
) -> bool {
    CopyFromTextLikeOneRow(cstate, econtext, values, nulls, false)
}

/* Implementation of the per-row callback for CSV format */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CopyFromCSVOneRow(
    cstate: CopyFromState,
    econtext: *mut ExprContext,
    values: *mut Datum,
    nulls: *mut bool,
) -> bool {
    CopyFromTextLikeOneRow(cstate, econtext, values, nulls, true)
}

/*
 * Workhorse for CopyFromTextOneRow() and CopyFromCSVOneRow().
 *
 * We use pg_always_inline to reduce function call overhead
 * and to help compilers to optimize away the 'is_csv' condition.
 */
#[inline(always)]
unsafe fn CopyFromTextLikeOneRow(
    cstate: CopyFromState,
    econtext: *mut ExprContext,
    values: *mut Datum,
    nulls: *mut bool,
    is_csv: bool,
) -> bool {
    pg_func!(CopyFromTextLikeOneRow);
    let tupDesc: TupleDesc;
    let attr_count: AttrNumber;
    let in_functions: *mut FmgrInfo = (*cstate).in_functions;
    let typioparams: *mut Oid = (*cstate).typioparams;
    let defexprs: *mut *mut ExprState = (*cstate).defexprs;
    let mut field_strings: *mut *mut c_char = null_mut();
    let mut cur: *mut ListCell;
    let mut fldct: c_int = 0;
    let mut fieldno: c_int;
    let mut string: *mut c_char;
    let mut current_row_erroneous: bool = false;

    tupDesc = RelationGetDescr((*cstate).rel);
    attr_count = list_length((*cstate).attnumlist) as AttrNumber;

    /* read raw fields in the next line */
    if !NextCopyFromRawFieldsInternal(cstate, &raw mut field_strings, &raw mut fldct, is_csv) {
        return false;
    }

    /* check for overflowing fields */
    if attr_count > 0 && fldct > attr_count as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
            errmsg!("extra data after last expected column")
        );
    }

    fieldno = 0;

    /* Loop to read the user attributes on the line. */
    foreach!(cur, (*cstate).attnumlist, {
        let attnum: c_int = *lfirst_int(cur);
        let m: c_int = attnum - 1;
        let att: Form_pg_attribute = TupleDescAttr(tupDesc, m);

        if fieldno >= fldct {
            ereport!(
                ERROR,
                errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                errmsg!(
                    "missing data for column \"%s\"",
                    NameStr(&raw const (*att).attname)
                )
            );
        }
        string = *field_strings.offset(fieldno as isize);
        fieldno += 1;

        if !(*cstate).convert_select_flags.is_null()
            && !*(*cstate).convert_select_flags.offset(m as isize)
        {
            /* ignore input field, leaving column as NULL */
            continue;
        }

        if is_csv {
            if string.is_null() && *(*cstate).opts.force_notnull_flags.offset(m as isize) {
                /*
                 * FORCE_NOT_NULL option is set and column is NULL - convert
                 * it to the NULL string.
                 */
                string = (*cstate).opts.null_print;
            } else if !string.is_null()
                && *(*cstate).opts.force_null_flags.offset(m as isize)
                && strcmp(string, (*cstate).opts.null_print) == 0
            {
                /*
                 * FORCE_NULL option is set and column matches the NULL
                 * string. It must have been quoted, or otherwise the string
                 * would already have been set to NULL. Convert it to NULL as
                 * specified.
                 */
                string = null_mut();
            }
        }

        (*cstate).cur_attname = NameStr(&raw const (*att).attname);
        (*cstate).cur_attval = string;

        if !string.is_null() {
            *nulls.offset(m as isize) = false;
        }

        if *(*cstate).defaults.offset(m as isize) {
            /* We must have switched into the per-tuple memory context */
            Assert!(!econtext.is_null());
            Assert!(CurrentMemoryContext == (*econtext).ecxt_per_tuple_memory);

            *values.offset(m as isize) = ExecEvalExpr(
                *defexprs.offset(m as isize),
                econtext,
                nulls.offset(m as isize),
            );
        }
        /*
         * If ON_ERROR is specified, handle the different options
         */
        else if !CopyInputFunctionCallSafe(
            in_functions.offset(m as isize),
            string,
            *typioparams.offset(m as isize),
            (*att).atttypmod,
            (*cstate).escontext as *mut Node,
            values.offset(m as isize),
        ) {
            Assert!((*cstate).opts.on_error != COPY_ON_ERROR_STOP);

            if (*cstate).opts.on_error == COPY_ON_ERROR_IGNORE {
                (*cstate).num_errors = (*cstate).num_errors.wrapping_add(1);
            } else if (*cstate).opts.on_error == COPY_ON_ERROR_SET_NULL {
                /*
                 * Reset error state so the subsequent InputFunctionCallSafe
                 * call (for domain constraint check) can properly report
                 * whether it succeeded or failed.
                 */
                (*(*cstate).escontext).error_occurred = false;

                Assert!(!(*cstate).domain_with_constraint.is_null());

                /*
                 * For constrained domains, we need an additional
                 * InputFunctionCallSafe() to ensure that an error is thrown
                 * if the domain constraint rejects null values.
                 */
                if !*(*cstate).domain_with_constraint.offset(m as isize)
                    || InputFunctionCallSafe(
                        in_functions.offset(m as isize),
                        null_mut(),
                        *typioparams.offset(m as isize),
                        (*att).atttypmod,
                        (*cstate).escontext as *mut Node,
                        values.offset(m as isize),
                    )
                {
                    *nulls.offset(m as isize) = true;
                    *values.offset(m as isize) = 0 as Datum;
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NOT_NULL_VIOLATION),
                        errmsg!(
                            "domain %s does not allow null values",
                            format_type_be(*typioparams.offset(m as isize))
                        ),
                        errdetail!(
                            "ON_ERROR SET_NULL cannot be applied because column \"%s\" (domain %s) does not accept null values.",
                            (*cstate).cur_attname,
                            format_type_be(*typioparams.offset(m as isize))
                        ),
                        errdatatype(*typioparams.offset(m as isize))
                    );
                }

                /*
                 * We count only the number of rows (not fields) where
                 * ON_ERROR SET_NULL was applied.
                 */
                if !current_row_erroneous {
                    current_row_erroneous = true;
                    (*cstate).num_errors = (*cstate).num_errors.wrapping_add(1);
                }
            }

            if (*cstate).opts.log_verbosity == COPY_LOG_VERBOSITY_VERBOSE {
                /*
                 * Since we emit line number and column info in the below
                 * notice message, we suppress error context information other
                 * than the relation name.
                 */
                Assert!(!(*cstate).relname_only);
                (*cstate).relname_only = true;

                if !(*cstate).cur_attval.is_null() {
                    let attval: *mut c_char;

                    attval = CopyLimitPrintoutLength((*cstate).cur_attval);

                    if (*cstate).opts.on_error == COPY_ON_ERROR_IGNORE {
                        ereport!(
                            NOTICE,
                            errmsg!(
                                "skipping row due to data type incompatibility at line %llu for column \"%s\": \"%s\"",
                                (*cstate).cur_lineno,
                                (*cstate).cur_attname,
                                attval
                            )
                        );
                    } else if (*cstate).opts.on_error == COPY_ON_ERROR_SET_NULL {
                        ereport!(
                            NOTICE,
                            errmsg!(
                                "setting to null due to data type incompatibility at line %llu for column \"%s\": \"%s\"",
                                (*cstate).cur_lineno,
                                (*cstate).cur_attname,
                                attval
                            )
                        );
                    }
                    pfree(attval as *mut c_void);
                } else if (*cstate).opts.on_error == COPY_ON_ERROR_IGNORE {
                    ereport!(
                        NOTICE,
                        errmsg!(
                            "skipping row due to data type incompatibility at line %llu for column \"%s\": null input",
                            (*cstate).cur_lineno,
                            (*cstate).cur_attname
                        )
                    );
                }
                /* reset relname_only */
                (*cstate).relname_only = false;
            }

            if (*cstate).opts.on_error == COPY_ON_ERROR_IGNORE {
                /* The return below skips the clear at the bottom of the loop */
                (*cstate).cur_attname = null_mut();
                (*cstate).cur_attval = null_mut();

                return true;
            }

            /* SET_NULL falls through to the clear at the bottom of the loop */
        }

        (*cstate).cur_attname = null_mut();
        (*cstate).cur_attval = null_mut();
    });

    Assert!(fieldno == attr_count as c_int);

    true
}

/* Implementation of the per-row callback for binary format */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CopyFromBinaryOneRow(
    cstate: CopyFromState,
    _econtext: *mut ExprContext,
    values: *mut Datum,
    nulls: *mut bool,
) -> bool {
    pg_func!(CopyFromBinaryOneRow);
    let tupDesc: TupleDesc;
    let attr_count: AttrNumber;
    let in_functions: *mut FmgrInfo = (*cstate).in_functions;
    let typioparams: *mut Oid = (*cstate).typioparams;
    let mut fld_count: int16 = 0;
    let mut cur: *mut ListCell;

    tupDesc = RelationGetDescr((*cstate).rel);
    attr_count = list_length((*cstate).attnumlist) as AttrNumber;

    (*cstate).cur_lineno = (*cstate).cur_lineno.wrapping_add(1);

    if !CopyGetInt16(cstate, &raw mut fld_count) {
        /* EOF detected (end of file, or protocol-level EOF) */
        return false;
    }

    if fld_count == -1 {
        /*
         * Received EOF marker.  Wait for the protocol-level EOF, and complain
         * if it doesn't come immediately.  In COPY FROM STDIN, this ensures
         * that we correctly handle CopyFail, if client chooses to send that
         * now.  When copying from file, we could ignore the rest of the file
         * like in text mode, but we choose to be consistent with the COPY
         * FROM STDIN case.
         */
        let mut dummy: c_char = 0;

        if CopyReadBinaryData(cstate, &raw mut dummy, 1) > 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                errmsg!("received copy data after EOF marker")
            );
        }
        return false;
    }

    if fld_count != attr_count {
        ereport!(
            ERROR,
            errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
            errmsg!(
                "row field count is %d, expected %d",
                fld_count as c_int,
                attr_count as c_int
            )
        );
    }

    foreach!(cur, (*cstate).attnumlist, {
        let attnum: c_int = *lfirst_int(cur);
        let m: c_int = attnum - 1;
        let att: Form_pg_attribute = TupleDescAttr(tupDesc, m);

        (*cstate).cur_attname = NameStr(&raw const (*att).attname);
        *values.offset(m as isize) = CopyReadBinaryAttribute(
            cstate,
            in_functions.offset(m as isize),
            *typioparams.offset(m as isize),
            (*att).atttypmod,
            nulls.offset(m as isize),
        );
        (*cstate).cur_attname = null_mut();
    });

    true
}

/*
 * Read the next input line and stash it in line_buf.
 *
 * Result is true if read was terminated by EOF, false if terminated
 * by newline.  The terminating newline or EOF marker is not included
 * in the final value of line_buf.
 */
unsafe fn CopyReadLine(cstate: CopyFromState, is_csv: bool) -> bool {
    let result: bool;

    resetStringInfo(&raw mut (*cstate).line_buf);
    (*cstate).line_buf_valid = false;

    /*
     * Parse data and transfer into line_buf.
     *
     * Because this is performance critical, we inline CopyReadLineText() and
     * pass the boolean parameters as constants to allow the compiler to emit
     * specialized code with fewer branches.
     */
    if is_csv {
        result = CopyReadLineText(cstate, true);
    } else {
        result = CopyReadLineText(cstate, false);
    }

    if result {
        /*
         * Reached EOF.  In protocol version 3, we should ignore anything
         * after \. up to the protocol end of copy data.  (XXX maybe better
         * not to treat \. as special?)
         */
        if (*cstate).copy_src == COPY_FRONTEND {
            let mut inbytes: c_int;

            loop {
                inbytes = CopyGetData(
                    cstate,
                    (*cstate).input_buf as *mut c_void,
                    1,
                    INPUT_BUF_SIZE,
                );
                if inbytes <= 0 {
                    break;
                }
            }
            (*cstate).input_buf_index = 0;
            (*cstate).input_buf_len = 0;
            (*cstate).raw_buf_index = 0;
            (*cstate).raw_buf_len = 0;
        }
    } else {
        /*
         * If we didn't hit EOF, then we must have transferred the EOL marker
         * to line_buf along with the data.  Get rid of it.
         */
        match (*cstate).eol_type {
            EOL_NL => {
                Assert!((*cstate).line_buf.len >= 1);
                Assert!(
                    *(*cstate)
                        .line_buf
                        .data
                        .offset(((*cstate).line_buf.len - 1) as isize)
                        == b'\n' as c_char
                );
                (*cstate).line_buf.len -= 1;
                *(*cstate)
                    .line_buf
                    .data
                    .offset((*cstate).line_buf.len as isize) = b'\0' as c_char;
            }
            EOL_CR => {
                Assert!((*cstate).line_buf.len >= 1);
                Assert!(
                    *(*cstate)
                        .line_buf
                        .data
                        .offset(((*cstate).line_buf.len - 1) as isize)
                        == b'\r' as c_char
                );
                (*cstate).line_buf.len -= 1;
                *(*cstate)
                    .line_buf
                    .data
                    .offset((*cstate).line_buf.len as isize) = b'\0' as c_char;
            }
            EOL_CRNL => {
                Assert!((*cstate).line_buf.len >= 2);
                Assert!(
                    *(*cstate)
                        .line_buf
                        .data
                        .offset(((*cstate).line_buf.len - 2) as isize)
                        == b'\r' as c_char
                );
                Assert!(
                    *(*cstate)
                        .line_buf
                        .data
                        .offset(((*cstate).line_buf.len - 1) as isize)
                        == b'\n' as c_char
                );
                (*cstate).line_buf.len -= 2;
                *(*cstate)
                    .line_buf
                    .data
                    .offset((*cstate).line_buf.len as isize) = b'\0' as c_char;
            }
            EOL_UNKNOWN => {
                /* shouldn't get here */
                Assert!(false);
            }
            _ => {}
        }
    }

    /* Now it's safe to use the buffer in error messages */
    (*cstate).line_buf_valid = true;

    result
}

/*
 * Helper function for CopyReadLineText() that uses SIMD instructions to scan
 * the input buffer for special characters.  This can be much faster.
 *
 * Note that we disable SIMD for the remainder of the COPY FROM command upon
 * encountering a special character (except for end-of-line characters) or a
 * short line.  This is perhaps too conservative, but it should help avoid
 * regressions.  It could probably be made more lenient in the future via
 * fine-tuned heuristics.
 */
/* #ifndef USE_NO_SIMD */
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
unsafe fn CopyReadLineTextSIMDHelper(
    cstate: CopyFromState,
    is_csv: bool,
    hit_eof_p: *mut bool,
    input_buf_ptr_p: *mut c_int,
) -> bool {
    let copy_input_buf: *mut c_char;
    let mut input_buf_ptr: c_int;
    let mut copy_buf_len: c_int;
    let unique_esc_char: bool; /* for csv, do quote/esc chars differ? */
    let mut first: bool = true;
    let mut result: bool = false;
    let nl_vec: Vector8 = vector8_broadcast(b'\n');
    let cr_vec: Vector8 = vector8_broadcast(b'\r');
    let bs_or_quote_vec: Vector8; /* '\' for text, quote for csv */
    /* only for csv; uninitialized in the C */
    let mut esc_vec: Vector8 = zeroed();

    if is_csv {
        let quote: c_char = *(*cstate).opts.quote.add(0);
        let esc: c_char = *(*cstate).opts.escape.add(0);

        bs_or_quote_vec = vector8_broadcast(quote as uint8);
        esc_vec = vector8_broadcast(esc as uint8);
        unique_esc_char = quote != esc;
    } else {
        bs_or_quote_vec = vector8_broadcast(b'\\');
        unique_esc_char = false;
    }

    /*
     * For a little extra speed within the loop, we copy some state members
     * into local variables. Note that we need to use a separate local
     * variable for input_buf_ptr so that the REFILL_LINEBUF macro works.  We
     * copy its value into the input_buf_ptr_p argument before returning.
     */
    copy_input_buf = (*cstate).input_buf;
    input_buf_ptr = (*cstate).input_buf_index;
    copy_buf_len = (*cstate).input_buf_len;

    /*
     * See the corresponding loop in CopyReadLineText() for more information
     * about the purpose of this loop.  This one does the same thing using
     * SIMD instructions, although we are quick to bail out to the scalar path
     * if we encounter a special character.
     */
    loop {
        /* uninitialized in the C; filled by vector8_load */
        let mut chunk: Vector8 = zeroed();
        let mut match_: Vector8;

        /* Load more data if needed. */
        /* int compared with size_t: the difference is converted to size_t */
        if (copy_buf_len.wrapping_sub(input_buf_ptr) as usize) < size_of::<Vector8>() {
            REFILL_LINEBUF(cstate, input_buf_ptr);

            CopyLoadInputBuf(cstate, true);
            /* update our local variables */
            *hit_eof_p = (*cstate).input_reached_eof;
            input_buf_ptr = (*cstate).input_buf_index;
            copy_buf_len = (*cstate).input_buf_len;

            /*
             * If we are completely out of data, break out of the loop,
             * reporting EOF.
             */
            if (*cstate).input_buf_len - (*cstate).input_buf_index <= 0 {
                result = true;
                break;
            }
        }

        /*
         * If we still don't have enough data for the SIMD path, fall back to
         * the scalar code.  Note that this doesn't necessarily mean we
         * encountered a short line, so we leave cstate->simd_enabled set to
         * true.
         */
        if (copy_buf_len.wrapping_sub(input_buf_ptr) as usize) < size_of::<Vector8>() {
            break;
        }

        /*
         * If we made it here, we have at least enough data to fit in a
         * Vector8, so we can use SIMD instructions to scan for special
         * characters.
         */
        vector8_load(
            &raw mut chunk,
            copy_input_buf.offset(input_buf_ptr as isize) as *const uint8,
        );

        /*
         * Check for \n, \r, \\ (for text), quotes (for csv), and escapes (for
         * csv, if different from quotes).
         */
        match_ = vector8_eq(chunk, nl_vec);
        match_ = vector8_or(match_, vector8_eq(chunk, cr_vec));
        match_ = vector8_or(match_, vector8_eq(chunk, bs_or_quote_vec));
        if unique_esc_char {
            match_ = vector8_or(match_, vector8_eq(chunk, esc_vec));
        }

        /*
         * If we found a special character, advance to it and hand off to the
         * scalar path.  Except for end-of-line characters, we also disable
         * SIMD processing for the remainder of the COPY FROM command.
         */
        if vector8_is_highbit_set(match_) {
            let mask: uint32;
            let c: c_char;

            mask = vector8_highbit_mask(match_);
            /* at most 15: plain + */
            input_buf_ptr += pg_rightmost_one_pos32(mask);

            /*
             * Don't disable SIMD if we found \n or \r, else we'd stop using
             * SIMD instructions after the first line.  As an exception, we do
             * disable it if this is the first vector we processed, as that
             * means the line is too short for SIMD.
             */
            c = *copy_input_buf.offset(input_buf_ptr as isize);
            if first || (c != b'\n' as c_char && c != b'\r' as c_char) {
                (*cstate).simd_enabled = false;
            }

            break;
        }

        /* That chunk was clear of special characters, so we can skip it. */
        /* int += size_t: computed in size_t; bounded by copy_buf_len */
        input_buf_ptr = (input_buf_ptr as usize + size_of::<Vector8>()) as c_int;
        first = false;
    }

    *input_buf_ptr_p = input_buf_ptr;
    result
}
/* ! USE_NO_SIMD */

/*
 * CopyReadLineText - inner loop of CopyReadLine for text mode
 */
#[inline(always)]
unsafe fn CopyReadLineText(cstate: CopyFromState, is_csv: bool) -> bool {
    pg_func!(CopyReadLineText);
    let copy_input_buf: *mut c_char;
    let mut input_buf_ptr: c_int;
    let mut copy_buf_len: c_int;
    let mut need_data: bool = false;
    let mut hit_eof: bool = false;
    let mut result: bool = false;

    /* CSV variables */
    let mut in_quote: bool = false;
    let mut last_was_esc: bool = false;
    let mut quotec: c_char = b'\0' as c_char;
    let mut escapec: c_char = b'\0' as c_char;

    if is_csv {
        quotec = *(*cstate).opts.quote.add(0);
        escapec = *(*cstate).opts.escape.add(0);
        /* ignore special escape processing if it's the same as quotec */
        if quotec == escapec {
            escapec = b'\0' as c_char;
        }
    }

    /*
     * The objective of this loop is to transfer the entire next input line
     * into line_buf.  Hence, we only care for detecting newlines (\r and/or
     * \n) and the end-of-copy marker (\.).
     *
     * In CSV mode, \r and \n inside a quoted field are just part of the data
     * value and are put in line_buf.  We keep just enough state to know if we
     * are currently in a quoted field or not.
     *
     * The input has already been converted to the database encoding.  All
     * supported server encodings have the property that all bytes in a
     * multi-byte sequence have the high bit set, so a multibyte character
     * cannot contain any newline or escape characters embedded in the
     * multibyte sequence.  Therefore, we can process the input byte-by-byte,
     * regardless of the encoding.
     *
     * For speed, we try to move data from input_buf to line_buf in chunks
     * rather than one character at a time.  input_buf_ptr points to the next
     * character to examine; any characters from input_buf_index to
     * input_buf_ptr have been determined to be part of the line, but not yet
     * transferred to line_buf.
     *
     * For a little extra speed within the loop, we copy some state
     * information into local variables.  input_buf_ptr could be changed in
     * the SIMD path, so we must set that one before it.  The others are set
     * afterwards.
     */
    input_buf_ptr = (*cstate).input_buf_index;

    /*
     * We first try to use SIMD for the task described above, falling back to
     * the scalar path (i.e., the loop below) if needed.
     */
    /* #ifndef USE_NO_SIMD */
    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    ))]
    if (*cstate).simd_enabled {
        /*
         * Using temporary variables seems to encourage the compiler to keep
         * them in a register, which is beneficial for performance.
         */
        let mut tmp_hit_eof: bool = false;
        let mut tmp_input_buf_ptr: c_int = 0; /* silence compiler warning */

        result = CopyReadLineTextSIMDHelper(
            cstate,
            is_csv,
            &raw mut tmp_hit_eof,
            &raw mut tmp_input_buf_ptr,
        );
        hit_eof = tmp_hit_eof;
        input_buf_ptr = tmp_input_buf_ptr;

        if result {
            /* Transfer any still-uncopied data to line_buf. */
            REFILL_LINEBUF(cstate, input_buf_ptr);

            return result;
        }
    }
    /* ! USE_NO_SIMD */

    copy_input_buf = (*cstate).input_buf;
    copy_buf_len = (*cstate).input_buf_len;

    /* PERF: the bytes the loop below has to look at */
    let line_set: CopyScanSet = if is_csv {
        CopyScanSet {
            lt: 0,
            c: [b'\n', b'\r', quotec as u8, escapec as u8],
        }
    } else {
        CopyScanSet {
            lt: 0,
            c: *b"\n\r\\\\",
        }
    };

    'outer: loop {
        let prev_raw_ptr: c_int;
        let mut c: c_char;

        /*
         * Load more data if needed.
         *
         * TODO: We could just force four bytes of read-ahead and avoid the
         * many calls to IF_NEED_REFILL_AND_NOT_EOF_CONTINUE().  That was
         * unsafe with the old v2 COPY protocol, but we don't support that
         * anymore.
         */
        if input_buf_ptr >= copy_buf_len || need_data {
            REFILL_LINEBUF(cstate, input_buf_ptr);

            CopyLoadInputBuf(cstate, false);
            /* update our local variables */
            hit_eof = (*cstate).input_reached_eof;
            input_buf_ptr = (*cstate).input_buf_index;
            copy_buf_len = (*cstate).input_buf_len;

            /*
             * If we are completely out of data, break out of the loop,
             * reporting EOF.
             */
            if (*cstate).input_buf_len - (*cstate).input_buf_index <= 0 {
                result = true;
                break 'outer;
            }
            need_data = false;
        }

        /*
         * PERF: 19.0 goes round this loop once for every byte.  A byte other
         * than \r, \n, a backslash (text) or the quote and escape
         * characters (CSV; escapec is '\0' here when it is the quote) does
         * nothing in it, except that in CSV it clears last_was_esc.  So the
         * run of such bytes up to the next byte that matters (or to the end
         * of the buffered input) is stepped over at once, with that effect.
         */
        if !copy_scan_byte::<false>(
            *copy_input_buf.offset(input_buf_ptr as isize) as u8,
            &line_set,
        ) {
            let p: *const u8 = copy_input_buf.offset(input_buf_ptr as isize) as *const u8;
            let r: *const u8 = copy_scan_special::<false>(
                p,
                copy_input_buf.offset(copy_buf_len as isize) as *const u8,
                &line_set,
            );

            if r != p {
                input_buf_ptr += r.offset_from(p) as c_int;
                if is_csv {
                    last_was_esc = false;
                }
                if input_buf_ptr >= copy_buf_len {
                    continue 'outer;
                }
            }
        }

        /* OK to fetch a character */
        prev_raw_ptr = input_buf_ptr;
        c = *copy_input_buf.offset(input_buf_ptr as isize);
        input_buf_ptr += 1;

        if is_csv {
            /*
             * If character is '\r', we may need to look ahead below.  Force
             * fetch of the next character if we don't already have it.  We
             * need to do this before changing CSV state, in case '\r' is also
             * the quote or escape character.
             */
            if c == b'\r' as c_char {
                /* IF_NEED_REFILL_AND_NOT_EOF_CONTINUE(0); */
                if input_buf_ptr >= copy_buf_len && !hit_eof {
                    input_buf_ptr = prev_raw_ptr; /* undo fetch */
                    need_data = true;
                    continue 'outer;
                }
            }

            /*
             * Dealing with quotes and escapes here is mildly tricky. If the
             * quote char is also the escape char, there's no problem - we
             * just use the char as a toggle. If they are different, we need
             * to ensure that we only take account of an escape inside a
             * quoted field and immediately preceding a quote char, and not
             * the second in an escape-escape sequence.
             */
            if in_quote && c == escapec {
                last_was_esc = !last_was_esc;
            }
            if c == quotec && !last_was_esc {
                in_quote = !in_quote;
            }
            if c != escapec {
                last_was_esc = false;
            }

            /*
             * Updating the line count for embedded CR and/or LF chars is
             * necessarily a little fragile - this test is probably about the
             * best we can do.  (XXX it's arguable whether we should do this
             * at all --- is cur_lineno a physical or logical count?)
             */
            if in_quote
                && c as c_int
                    == (if (*cstate).eol_type == EOL_NL {
                        b'\n'
                    } else {
                        b'\r'
                    }) as c_int
            {
                (*cstate).cur_lineno = (*cstate).cur_lineno.wrapping_add(1);
            }
        }

        /* Process \r */
        if c == b'\r' as c_char && (!is_csv || !in_quote) {
            /* Check for \r\n on first line, _and_ handle \r\n. */
            if (*cstate).eol_type == EOL_UNKNOWN || (*cstate).eol_type == EOL_CRNL {
                /*
                 * If need more data, go back to loop top to load it.
                 *
                 * Note that if we are at EOF, c will wind up as '\0' because
                 * of the guaranteed pad of input_buf.
                 */
                /* IF_NEED_REFILL_AND_NOT_EOF_CONTINUE(0); */
                if input_buf_ptr >= copy_buf_len && !hit_eof {
                    input_buf_ptr = prev_raw_ptr; /* undo fetch */
                    need_data = true;
                    continue 'outer;
                }

                /* get next char */
                c = *copy_input_buf.offset(input_buf_ptr as isize);

                if c == b'\n' as c_char {
                    input_buf_ptr += 1; /* eat newline */
                    (*cstate).eol_type = EOL_CRNL; /* in case not set yet */
                } else {
                    /* found \r, but no \n */
                    if (*cstate).eol_type == EOL_CRNL {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                            if !is_csv {
                                errmsg!("literal carriage return found in data")
                            } else {
                                errmsg!("unquoted carriage return found in data")
                            },
                            if !is_csv {
                                errhint!("Use \"\\r\" to represent carriage return.")
                            } else {
                                errhint!("Use quoted CSV field to represent carriage return.")
                            }
                        );
                    }

                    /*
                     * if we got here, it is the first line and we didn't find
                     * \n, so don't consume the peeked character
                     */
                    (*cstate).eol_type = EOL_CR;
                }
            } else if (*cstate).eol_type == EOL_NL {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                    if !is_csv {
                        errmsg!("literal carriage return found in data")
                    } else {
                        errmsg!("unquoted carriage return found in data")
                    },
                    if !is_csv {
                        errhint!("Use \"\\r\" to represent carriage return.")
                    } else {
                        errhint!("Use quoted CSV field to represent carriage return.")
                    }
                );
            }
            /* If reach here, we have found the line terminator */
            break 'outer;
        }

        /* Process \n */
        if c == b'\n' as c_char && (!is_csv || !in_quote) {
            if (*cstate).eol_type == EOL_CR || (*cstate).eol_type == EOL_CRNL {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                    if !is_csv {
                        errmsg!("literal newline found in data")
                    } else {
                        errmsg!("unquoted newline found in data")
                    },
                    if !is_csv {
                        errhint!("Use \"\\n\" to represent newline.")
                    } else {
                        errhint!("Use quoted CSV field to represent newline.")
                    }
                );
            }
            (*cstate).eol_type = EOL_NL; /* in case not set yet */
            /* If reach here, we have found the line terminator */
            break 'outer;
        }

        /*
         * Process backslash, except in CSV mode where backslash is a normal
         * character.
         */
        if c == b'\\' as c_char && !is_csv {
            let mut c2: c_char;

            /* IF_NEED_REFILL_AND_NOT_EOF_CONTINUE(0); */
            if input_buf_ptr >= copy_buf_len && !hit_eof {
                input_buf_ptr = prev_raw_ptr; /* undo fetch */
                need_data = true;
                continue 'outer;
            }
            /* IF_NEED_REFILL_AND_EOF_BREAK(0); */
            if input_buf_ptr >= copy_buf_len && hit_eof {
                /* (extralen is 0: the partial character is not consumed) */
                /* backslash just before EOF, treat as data char */
                result = true;
                break 'outer;
            }

            /* -----
             * get next character
             * Note: we do not change c so if it isn't \., we can fall
             * through and continue processing.
             * -----
             */
            c2 = *copy_input_buf.offset(input_buf_ptr as isize);

            if c2 == b'.' as c_char {
                input_buf_ptr += 1; /* consume the '.' */
                if (*cstate).eol_type == EOL_CRNL {
                    /* Get the next character */
                    /* IF_NEED_REFILL_AND_NOT_EOF_CONTINUE(0); */
                    if input_buf_ptr >= copy_buf_len && !hit_eof {
                        input_buf_ptr = prev_raw_ptr; /* undo fetch */
                        need_data = true;
                        continue 'outer;
                    }
                    /* if hit_eof, c2 will become '\0' */
                    c2 = *copy_input_buf.offset(input_buf_ptr as isize);
                    input_buf_ptr += 1;

                    if c2 == b'\n' as c_char {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                            errmsg!("end-of-copy marker does not match previous newline style")
                        );
                    } else if c2 != b'\r' as c_char {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                            errmsg!("end-of-copy marker is not alone on its line")
                        );
                    }
                }

                /* Get the next character */
                /* IF_NEED_REFILL_AND_NOT_EOF_CONTINUE(0); */
                if input_buf_ptr >= copy_buf_len && !hit_eof {
                    input_buf_ptr = prev_raw_ptr; /* undo fetch */
                    need_data = true;
                    continue 'outer;
                }
                /* if hit_eof, c2 will become '\0' */
                c2 = *copy_input_buf.offset(input_buf_ptr as isize);
                input_buf_ptr += 1;

                if c2 != b'\r' as c_char && c2 != b'\n' as c_char {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                        errmsg!("end-of-copy marker is not alone on its line")
                    );
                }

                if ((*cstate).eol_type == EOL_NL && c2 != b'\n' as c_char)
                    || ((*cstate).eol_type == EOL_CRNL && c2 != b'\n' as c_char)
                    || ((*cstate).eol_type == EOL_CR && c2 != b'\r' as c_char)
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                        errmsg!("end-of-copy marker does not match previous newline style")
                    );
                }

                /*
                 * If there is any data on this line before the \., complain.
                 */
                if (*cstate).line_buf.len > 0 || prev_raw_ptr > (*cstate).input_buf_index {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                        errmsg!("end-of-copy marker is not alone on its line")
                    );
                }

                /*
                 * Discard the \. and newline, then report EOF.
                 */
                (*cstate).input_buf_index = input_buf_ptr;
                result = true; /* report EOF */
                break 'outer;
            } else {
                /*
                 * If we are here, it means we found a backslash followed by
                 * something other than a period.  In non-CSV mode, anything
                 * after a backslash is special, so we skip over that second
                 * character too.  If we didn't do that \\. would be
                 * considered an eof-of copy, while in non-CSV mode it is a
                 * literal backslash followed by a period.
                 */
                input_buf_ptr += 1;
            }
        }
    } /* end of outer loop */

    /*
     * Transfer any still-uncopied data to line_buf.
     */
    REFILL_LINEBUF(cstate, input_buf_ptr);

    result
}

/*
 *	Return decimal value for a hexadecimal digit
 */
unsafe fn GetDecimalFromHex(hex: c_char) -> c_int {
    if isdigit(hex as c_uchar as c_int) != 0 {
        hex as c_int - b'0' as c_int
    } else {
        pg_ascii_tolower(hex as c_uchar) as c_int - b'a' as c_int + 10
    }
}

/*
 * Parse the current line into separate attributes (fields),
 * performing de-escaping as needed.
 *
 * The input is in line_buf.  We use attribute_buf to hold the result
 * strings.  cstate->raw_fields[k] is set to point to the k'th attribute
 * string, or NULL when the input matches the null marker string.
 * This array is expanded as necessary.
 *
 * (Note that the caller cannot check for nulls since the returned
 * string would be the post-de-escaping equivalent, which may look
 * the same as some valid data string.)
 *
 * delim is the column delimiter string (must be just one byte for now).
 * null_print is the null marker string.  Note that this is compared to
 * the pre-de-escaped input string.
 *
 * The return value is the number of fields actually read.
 */
unsafe fn CopyReadAttributesText(cstate: CopyFromState) -> c_int {
    pg_func!(CopyReadAttributesText);
    let delimc: c_char = *(*cstate).opts.delim.add(0);
    let mut fieldno: c_int;
    let mut output_ptr: *mut c_char;
    let mut cur_ptr: *mut c_char;
    let line_end_ptr: *mut c_char;

    /*
     * We need a special case for zero-column tables: check that the input
     * line is empty, and return.
     */
    if (*cstate).max_fields <= 0 {
        if (*cstate).line_buf.len != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                errmsg!("extra data after last expected column")
            );
        }
        return 0;
    }

    resetStringInfo(&raw mut (*cstate).attribute_buf);

    /*
     * The de-escaped attributes will certainly not be longer than the input
     * data line, so we can just force attribute_buf to be large enough and
     * then transfer data without any checks for enough space.  We need to do
     * it this way because enlarging attribute_buf mid-stream would invalidate
     * pointers already stored into cstate->raw_fields[].
     */
    if (*cstate).attribute_buf.maxlen <= (*cstate).line_buf.len {
        enlargeStringInfo(&raw mut (*cstate).attribute_buf, (*cstate).line_buf.len);
    }
    output_ptr = (*cstate).attribute_buf.data;

    /* PERF: the bytes the field loop below stops at */
    let set: CopyScanSet = CopyScanSet {
        lt: 0,
        c: [delimc as u8, b'\\', delimc as u8, b'\\'],
    };

    /* set pointer variables for loop */
    cur_ptr = (*cstate).line_buf.data;
    line_end_ptr = (*cstate)
        .line_buf
        .data
        .offset((*cstate).line_buf.len as isize);

    /* Outer loop iterates over fields */
    fieldno = 0;
    loop {
        let mut found_delim: bool = false;
        let start_ptr: *mut c_char;
        let mut end_ptr: *mut c_char;
        let input_len: c_int;
        let mut saw_non_ascii: bool = false;

        /* Make sure there is enough space for the next value */
        if fieldno >= (*cstate).max_fields {
            (*cstate).max_fields = (*cstate).max_fields.wrapping_mul(2);
            (*cstate).raw_fields = repalloc(
                (*cstate).raw_fields as *mut c_void,
                ((*cstate).max_fields as Size).wrapping_mul(size_of::<*mut c_char>()),
            ) as *mut *mut c_char;
        }

        /* Remember start of field on both input and output sides */
        start_ptr = cur_ptr;
        *(*cstate).raw_fields.offset(fieldno as isize) = output_ptr;

        /*
         * Scan data for field.
         *
         * Note that in this loop, we are scanning to locate the end of field
         * and also speculatively performing de-escaping.  Once we find the
         * end-of-field, we can match the raw field contents against the null
         * marker string.  Only after that comparison fails do we know that
         * de-escaping is actually the right thing to do; therefore we *must
         * not* throw any syntax errors before we've done the null-marker
         * check.
         */
        loop {
            let mut c: c_char;

            /*
             * PERF: 19.0 copies one byte at a time to the output until it
             * meets the delimiter, a backslash or the end of the line.  The
             * bytes before the first of those are copied here in one go;
             * then the C's steps run on that byte.
             */
            {
                let run_end: *mut c_char = copy_scan_special::<false>(
                    cur_ptr as *const u8,
                    line_end_ptr as *const u8,
                    &set,
                ) as *mut c_char;
                let n: usize = run_end.offset_from(cur_ptr) as usize;

                copy_small_memcpy(output_ptr as *mut u8, cur_ptr as *const u8, n);
                output_ptr = output_ptr.add(n);
                cur_ptr = run_end;
            }

            end_ptr = cur_ptr;
            if cur_ptr >= line_end_ptr {
                break;
            }
            c = *cur_ptr;
            cur_ptr = cur_ptr.add(1);
            if c == delimc {
                found_delim = true;
                break;
            }
            if c == b'\\' as c_char {
                if cur_ptr >= line_end_ptr {
                    break;
                }
                c = *cur_ptr;
                cur_ptr = cur_ptr.add(1);
                /*
                 * The case labels are ASCII; `c as u8` maps each char value
                 * to a distinct byte, so matching on it is matching on c.
                 */
                match c as u8 {
                    b'0' | b'1' | b'2' | b'3' | b'4' | b'5' | b'6' | b'7' => {
                        /* handle \013 */
                        let mut val: c_int;

                        val = OCTVALUE(c);
                        if cur_ptr < line_end_ptr {
                            c = *cur_ptr;
                            if ISOCTAL(c) {
                                cur_ptr = cur_ptr.add(1);
                                val = (val << 3) + OCTVALUE(c);
                                if cur_ptr < line_end_ptr {
                                    c = *cur_ptr;
                                    if ISOCTAL(c) {
                                        cur_ptr = cur_ptr.add(1);
                                        val = (val << 3) + OCTVALUE(c);
                                    }
                                }
                            }
                        }
                        c = (val & 0o377) as c_char;
                        if c == b'\0' as c_char || IS_HIGHBIT_SET(c) != 0 {
                            saw_non_ascii = true;
                        }
                    }
                    b'x' => {
                        /* Handle \x3F */
                        if cur_ptr < line_end_ptr {
                            let mut hexchar: c_char = *cur_ptr;

                            if isxdigit(hexchar as c_uchar as c_int) != 0 {
                                let mut val: c_int = GetDecimalFromHex(hexchar);

                                cur_ptr = cur_ptr.add(1);
                                if cur_ptr < line_end_ptr {
                                    hexchar = *cur_ptr;
                                    if isxdigit(hexchar as c_uchar as c_int) != 0 {
                                        cur_ptr = cur_ptr.add(1);
                                        val = (val << 4) + GetDecimalFromHex(hexchar);
                                    }
                                }
                                c = (val & 0xff) as c_char;
                                if c == b'\0' as c_char || IS_HIGHBIT_SET(c) != 0 {
                                    saw_non_ascii = true;
                                }
                            }
                        }
                    }
                    b'b' => {
                        c = b'\x08' as c_char;
                    }
                    b'f' => {
                        c = b'\x0c' as c_char;
                    }
                    b'n' => {
                        c = b'\n' as c_char;
                    }
                    b'r' => {
                        c = b'\r' as c_char;
                    }
                    b't' => {
                        c = b'\t' as c_char;
                    }
                    b'v' => {
                        c = b'\x0b' as c_char;
                    }

                    /*
                     * in all other cases, take the char after '\'
                     * literally
                     */
                    _ => {}
                }
            }

            /* Add c to output string */
            *output_ptr = c;
            output_ptr = output_ptr.add(1);
        }

        /* Check whether raw input matched null marker */
        input_len = end_ptr.offset_from(start_ptr) as c_int;
        if input_len == (*cstate).opts.null_print_len
            && strncmp(start_ptr, (*cstate).opts.null_print, input_len as usize) == 0
        {
            *(*cstate).raw_fields.offset(fieldno as isize) = null_mut();
        }
        /* Check whether raw input matched default marker */
        else if fieldno < list_length((*cstate).attnumlist)
            && !(*cstate).opts.default_print.is_null()
            && input_len == (*cstate).opts.default_print_len
            && strncmp(start_ptr, (*cstate).opts.default_print, input_len as usize) == 0
        {
            /* fieldno is 0-indexed and attnum is 1-indexed */
            let m: c_int = list_nth_int((*cstate).attnumlist, fieldno) - 1;

            if !(*(*cstate).defexprs.offset(m as isize)).is_null() {
                /* defaults contain entries for all physical attributes */
                *(*cstate).defaults.offset(m as isize) = true;
            } else {
                let tupDesc: TupleDesc = RelationGetDescr((*cstate).rel);
                let att: Form_pg_attribute = TupleDescAttr(tupDesc, m);

                ereport!(
                    ERROR,
                    errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                    errmsg!("unexpected default marker in COPY data"),
                    errdetail!(
                        "Column \"%s\" has no default value.",
                        NameStr(&raw const (*att).attname)
                    )
                );
            }
        } else {
            /*
             * At this point we know the field is supposed to contain data.
             *
             * If we de-escaped any non-7-bit-ASCII chars, make sure the
             * resulting string is valid data for the db encoding.
             */
            if saw_non_ascii {
                let fld: *mut c_char = *(*cstate).raw_fields.offset(fieldno as isize);

                pg_verifymbstr(fld, output_ptr.offset_from(fld) as c_int, false);
            }
        }

        /* Terminate attribute value in output area */
        *output_ptr = b'\0' as c_char;
        output_ptr = output_ptr.add(1);

        fieldno += 1;
        /* Done if we hit EOL instead of a delim */
        if !found_delim {
            break;
        }
    }

    /* Clean up state of attribute_buf */
    output_ptr = output_ptr.sub(1);
    Assert!(*output_ptr == b'\0' as c_char);
    (*cstate).attribute_buf.len = output_ptr.offset_from((*cstate).attribute_buf.data) as c_int;

    fieldno
}

/*
 * Parse the current line into separate attributes (fields),
 * performing de-escaping as needed.  This has exactly the same API as
 * CopyReadAttributesText, except we parse the fields according to
 * "standard" (i.e. common) CSV usage.
 */
/* The C's store to end_ptr at the top of the in-quote loop is dead on
 * every path but the error report; it is kept. */
#[allow(unused_assignments)]
unsafe fn CopyReadAttributesCSV(cstate: CopyFromState) -> c_int {
    pg_func!(CopyReadAttributesCSV);
    let delimc: c_char = *(*cstate).opts.delim.add(0);
    let quotec: c_char = *(*cstate).opts.quote.add(0);
    let escapec: c_char = *(*cstate).opts.escape.add(0);
    let mut fieldno: c_int;
    let mut output_ptr: *mut c_char;
    let mut cur_ptr: *mut c_char;
    let line_end_ptr: *mut c_char;

    /*
     * We need a special case for zero-column tables: check that the input
     * line is empty, and return.
     */
    if (*cstate).max_fields <= 0 {
        if (*cstate).line_buf.len != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                errmsg!("extra data after last expected column")
            );
        }
        return 0;
    }

    resetStringInfo(&raw mut (*cstate).attribute_buf);

    /*
     * The de-escaped attributes will certainly not be longer than the input
     * data line, so we can just force attribute_buf to be large enough and
     * then transfer data without any checks for enough space.  We need to do
     * it this way because enlarging attribute_buf mid-stream would invalidate
     * pointers already stored into cstate->raw_fields[].
     */
    if (*cstate).attribute_buf.maxlen <= (*cstate).line_buf.len {
        enlargeStringInfo(&raw mut (*cstate).attribute_buf, (*cstate).line_buf.len);
    }
    output_ptr = (*cstate).attribute_buf.data;

    /* PERF: the bytes the field loops below stop at */
    let set_unquoted: CopyScanSet = CopyScanSet {
        lt: 0,
        c: [delimc as u8, quotec as u8, delimc as u8, quotec as u8],
    };
    let set_quoted: CopyScanSet = CopyScanSet {
        lt: 0,
        c: [escapec as u8, quotec as u8, escapec as u8, quotec as u8],
    };

    /* set pointer variables for loop */
    cur_ptr = (*cstate).line_buf.data;
    line_end_ptr = (*cstate)
        .line_buf
        .data
        .offset((*cstate).line_buf.len as isize);

    /* Outer loop iterates over fields */
    fieldno = 0;
    loop {
        let mut found_delim: bool = false;
        let mut saw_quote: bool = false;
        let start_ptr: *mut c_char;
        let mut end_ptr: *mut c_char;
        let input_len: c_int;

        /* Make sure there is enough space for the next value */
        if fieldno >= (*cstate).max_fields {
            (*cstate).max_fields = (*cstate).max_fields.wrapping_mul(2);
            (*cstate).raw_fields = repalloc(
                (*cstate).raw_fields as *mut c_void,
                ((*cstate).max_fields as Size).wrapping_mul(size_of::<*mut c_char>()),
            ) as *mut *mut c_char;
        }

        /* Remember start of field on both input and output sides */
        start_ptr = cur_ptr;
        *(*cstate).raw_fields.offset(fieldno as isize) = output_ptr;

        /*
         * Scan data for field,
         *
         * The loop starts in "not quote" mode and then toggles between that
         * and "in quote" mode. The loop exits normally if it is in "not
         * quote" mode and a delimiter or line end is seen.
         */
        /* `goto endfield` is `break 'endfield` out of this labelled block */
        'endfield: {
            loop {
                let mut c: c_char;

                /* Not in quote */
                loop {
                    /*
                     * PERF: the bytes before the next delimiter or quote are
                     * copied in one go; 19.0 copies them one at a time.
                     */
                    {
                        let run_end: *mut c_char = copy_scan_special::<false>(
                            cur_ptr as *const u8,
                            line_end_ptr as *const u8,
                            &set_unquoted,
                        ) as *mut c_char;
                        let n: usize = run_end.offset_from(cur_ptr) as usize;

                        copy_small_memcpy(output_ptr as *mut u8, cur_ptr as *const u8, n);
                        output_ptr = output_ptr.add(n);
                        cur_ptr = run_end;
                    }
                    end_ptr = cur_ptr;
                    if cur_ptr >= line_end_ptr {
                        break 'endfield;
                    }
                    c = *cur_ptr;
                    cur_ptr = cur_ptr.add(1);
                    /* unquoted field delimiter */
                    if c == delimc {
                        found_delim = true;
                        break 'endfield;
                    }
                    /* start of quoted field (or part of field) */
                    if c == quotec {
                        saw_quote = true;
                        break;
                    }
                    /* Add c to output string */
                    *output_ptr = c;
                    output_ptr = output_ptr.add(1);
                }

                /* In quote */
                loop {
                    /*
                     * PERF: the same for the bytes before the next escape or
                     * quote character.
                     */
                    {
                        let run_end: *mut c_char = copy_scan_special::<false>(
                            cur_ptr as *const u8,
                            line_end_ptr as *const u8,
                            &set_quoted,
                        ) as *mut c_char;
                        let n: usize = run_end.offset_from(cur_ptr) as usize;

                        copy_small_memcpy(output_ptr as *mut u8, cur_ptr as *const u8, n);
                        output_ptr = output_ptr.add(n);
                        cur_ptr = run_end;
                    }
                    end_ptr = cur_ptr;
                    if cur_ptr >= line_end_ptr {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                            errmsg!("unterminated CSV quoted field")
                        );
                    }

                    c = *cur_ptr;
                    cur_ptr = cur_ptr.add(1);

                    /* escape within a quoted field */
                    if c == escapec {
                        /*
                         * peek at the next char if available, and escape it if it
                         * is an escape char or a quote char
                         */
                        if cur_ptr < line_end_ptr {
                            let nextc: c_char = *cur_ptr;

                            if nextc == escapec || nextc == quotec {
                                *output_ptr = nextc;
                                output_ptr = output_ptr.add(1);
                                cur_ptr = cur_ptr.add(1);
                                continue;
                            }
                        }
                    }

                    /*
                     * end of quoted field. Must do this test after testing for
                     * escape in case quote char and escape char are the same
                     * (which is the common case).
                     */
                    if c == quotec {
                        break;
                    }

                    /* Add c to output string */
                    *output_ptr = c;
                    output_ptr = output_ptr.add(1);
                }
            }
        }
        /* endfield: */

        /* Terminate attribute value in output area */
        *output_ptr = b'\0' as c_char;
        output_ptr = output_ptr.add(1);

        /* Check whether raw input matched null marker */
        input_len = end_ptr.offset_from(start_ptr) as c_int;
        if !saw_quote
            && input_len == (*cstate).opts.null_print_len
            && strncmp(start_ptr, (*cstate).opts.null_print, input_len as usize) == 0
        {
            *(*cstate).raw_fields.offset(fieldno as isize) = null_mut();
        }
        /* Check whether raw input matched default marker */
        else if fieldno < list_length((*cstate).attnumlist)
            && !(*cstate).opts.default_print.is_null()
            && input_len == (*cstate).opts.default_print_len
            && strncmp(start_ptr, (*cstate).opts.default_print, input_len as usize) == 0
        {
            /* fieldno is 0-index and attnum is 1-index */
            let m: c_int = list_nth_int((*cstate).attnumlist, fieldno) - 1;

            if !(*(*cstate).defexprs.offset(m as isize)).is_null() {
                /* defaults contain entries for all physical attributes */
                *(*cstate).defaults.offset(m as isize) = true;
            } else {
                let tupDesc: TupleDesc = RelationGetDescr((*cstate).rel);
                let att: Form_pg_attribute = TupleDescAttr(tupDesc, m);

                ereport!(
                    ERROR,
                    errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
                    errmsg!("unexpected default marker in COPY data"),
                    errdetail!(
                        "Column \"%s\" has no default value.",
                        NameStr(&raw const (*att).attname)
                    )
                );
            }
        }

        fieldno += 1;
        /* Done if we hit EOL instead of a delim */
        if !found_delim {
            break;
        }
    }

    /* Clean up state of attribute_buf */
    output_ptr = output_ptr.sub(1);
    Assert!(*output_ptr == b'\0' as c_char);
    (*cstate).attribute_buf.len = output_ptr.offset_from((*cstate).attribute_buf.data) as c_int;

    fieldno
}

/*
 * Read a binary attribute
 */
unsafe fn CopyReadBinaryAttribute(
    cstate: CopyFromState,
    flinfo: *mut FmgrInfo,
    typioparam: Oid,
    typmod: int32,
    isnull: *mut bool,
) -> Datum {
    pg_func!(CopyReadBinaryAttribute);
    let mut fld_size: int32 = 0;
    let result: Datum;

    if !CopyGetInt32(cstate, &raw mut fld_size) {
        ereport!(
            ERROR,
            errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
            errmsg!("unexpected EOF in COPY data")
        );
    }
    if fld_size == -1 {
        *isnull = true;
        return ReceiveFunctionCall(flinfo, null_mut(), typioparam, typmod);
    }
    if fld_size < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
            errmsg!("invalid field size")
        );
    }

    /* reset attribute_buf to empty, and load raw data in it */
    resetStringInfo(&raw mut (*cstate).attribute_buf);

    enlargeStringInfo(&raw mut (*cstate).attribute_buf, fld_size);
    if CopyReadBinaryData(cstate, (*cstate).attribute_buf.data, fld_size) != fld_size {
        ereport!(
            ERROR,
            errcode(ERRCODE_BAD_COPY_FILE_FORMAT),
            errmsg!("unexpected EOF in COPY data")
        );
    }

    (*cstate).attribute_buf.len = fld_size;
    *(*cstate).attribute_buf.data.offset(fld_size as isize) = b'\0' as c_char;

    /* Call the column type's binary input converter */
    result = ReceiveFunctionCall(flinfo, &raw mut (*cstate).attribute_buf, typioparam, typmod);

    /* Trouble if it didn't eat the whole buffer */
    if (*cstate).attribute_buf.cursor != (*cstate).attribute_buf.len {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("incorrect binary data format")
        );
    }

    *isnull = false;
    result
}

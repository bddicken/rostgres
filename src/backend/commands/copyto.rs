/*-------------------------------------------------------------------------
 *
 * copyto.rs
 *		COPY <table> TO file/program/client
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/copyto.rs
 *
 * Ported from copyto.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{EACCES, ENOENT, S_ISDIR, errno, memchr, memcmp, stdout, strcmp, strlen};
use pg_sys::*;

use crate::copy::{CopyScanSet, copy_append_binary, copy_scan_special};

pg_check_decl!(BeginCopyTo(_, _, _, _, _, _, _, _, _));
pg_check_decl!(EndCopyTo(_));
pg_check_decl!(DoCopyTo(_));
pg_check_decl!(CreateCopyDestReceiver());

/*
 * Represents the different dest cases we need to worry about at
 * the bottom level
 */
type CopyDest = c_uint;
const COPY_FILE: CopyDest = 0; /* to file (or a piped program) */
const COPY_FRONTEND: CopyDest = 1; /* to frontend */
const COPY_CALLBACK: CopyDest = 2; /* to callback function */

/*
 * This struct contains all the state variables used throughout a COPY TO
 * operation.
 *
 * Multi-byte encodings: all supported client-side encodings encode multi-byte
 * characters by having the first byte's high bit set. Subsequent bytes of the
 * character can have the high bit not set. When scanning data in such an
 * encoding to look for a match to a single-byte (ie ASCII) character, we must
 * use the full pg_encoding_mblen() machinery to skip over multibyte
 * characters, else we might find a false match to a trailing byte. In
 * supported server encodings, there is no possibility of a false match, and
 * it's faster to make useless comparisons to trailing bytes than it is to
 * invoke pg_encoding_mblen() to skip over them. encoding_embeds_ascii is true
 * when we have to do it the hard way.
 */
/*
 * commands/copy.h declares CopyToStateData as an incomplete type, which the
 * bindings carry as an opaque struct, pg_sys::CopyToStateData.  The
 * definition here is a type of its own, which shadows the opaque one (and
 * CopyToState with it) in this file.  The exported functions and the
 * CopyToRoutine callbacks take and return pg_sys::CopyToState, as their
 * declarations say, and convert the pointer on the way in or out.
 */
#[repr(C)]
struct CopyToStateData {
    /* format-specific routines */
    routine: *const CopyToRoutine,

    /* low-level state data */
    copy_dest: CopyDest,   /* type of copy source/destination */
    copy_file: *mut FILE,  /* used if copy_dest == COPY_FILE */
    fe_msgbuf: StringInfo, /* used for all dests during COPY TO */

    file_encoding: c_int,        /* file or remote side's character encoding */
    need_transcoding: bool,      /* file encoding diff from server? */
    encoding_embeds_ascii: bool, /* ASCII can be non-first byte? */

    /* parameters from the COPY command */
    rel: Relation,               /* relation to copy to */
    queryDesc: *mut QueryDesc,   /* executable query to copy from */
    attnumlist: *mut List,       /* integer list of attnums to copy */
    filename: *mut c_char,       /* filename, or NULL for STDOUT */
    is_program: bool,            /* is 'filename' a program to popen? */
    json_row_delim_needed: bool, /* need delimiter before next row */
    json_buf: StringInfo,        /* reusable buffer for JSON output,
                                  * initialized in BeginCopyTo */
    tupDesc: TupleDesc, /* Descriptor for JSON output; for a column
                         * list this is a projected descriptor */
    json_projvalues: *mut Datum, /* pre-allocated projection values, or
                                  * NULL */
    json_projnulls: *mut bool, /* pre-allocated projection nulls, or NULL */
    data_dest_cb: copy_data_dest_cb, /* function for writing data */

    opts: CopyFormatOptions,
    whereClause: *mut Node, /* WHERE condition (or NULL) */
    partitions: *mut List,  /* OID list of partitions to copy data from */

    /*
     * Working state
     */
    copycontext: MemoryContext, /* per-copy execution context */

    out_functions: *mut FmgrInfo, /* lookup info for output functions */
    rowcontext: MemoryContext,    /* per-row evaluation context */
    bytes_processed: uint64,      /* number of bytes processed so far */
}

type CopyToState = *mut CopyToStateData;

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<CopyDest>() == 4);
const _: () = assert!(size_of::<CopyToStateData>() == 360);
const _: () = assert!(offset_of!(CopyToStateData, routine) == 0);
const _: () = assert!(offset_of!(CopyToStateData, copy_dest) == 8);
const _: () = assert!(offset_of!(CopyToStateData, copy_file) == 16);
const _: () = assert!(offset_of!(CopyToStateData, fe_msgbuf) == 24);
const _: () = assert!(offset_of!(CopyToStateData, file_encoding) == 32);
const _: () = assert!(offset_of!(CopyToStateData, need_transcoding) == 36);
const _: () = assert!(offset_of!(CopyToStateData, encoding_embeds_ascii) == 37);
const _: () = assert!(offset_of!(CopyToStateData, rel) == 40);
const _: () = assert!(offset_of!(CopyToStateData, queryDesc) == 48);
const _: () = assert!(offset_of!(CopyToStateData, attnumlist) == 56);
const _: () = assert!(offset_of!(CopyToStateData, filename) == 64);
const _: () = assert!(offset_of!(CopyToStateData, is_program) == 72);
const _: () = assert!(offset_of!(CopyToStateData, json_row_delim_needed) == 73);
const _: () = assert!(offset_of!(CopyToStateData, json_buf) == 80);
const _: () = assert!(offset_of!(CopyToStateData, tupDesc) == 88);
const _: () = assert!(offset_of!(CopyToStateData, json_projvalues) == 96);
const _: () = assert!(offset_of!(CopyToStateData, json_projnulls) == 104);
const _: () = assert!(offset_of!(CopyToStateData, data_dest_cb) == 112);
const _: () = assert!(offset_of!(CopyToStateData, opts) == 120);
const _: () = assert!(offset_of!(CopyToStateData, whereClause) == 312);
const _: () = assert!(offset_of!(CopyToStateData, partitions) == 320);
const _: () = assert!(offset_of!(CopyToStateData, copycontext) == 328);
const _: () = assert!(offset_of!(CopyToStateData, out_functions) == 336);
const _: () = assert!(offset_of!(CopyToStateData, rowcontext) == 344);
const _: () = assert!(offset_of!(CopyToStateData, bytes_processed) == 352);

/* DestReceiver for COPY (query) TO */
#[repr(C)]
struct DR_copy {
    pub_: DestReceiver,  /* publicly-known function pointers */
    cstate: CopyToState, /* CopyToStateData for the command */
    processed: uint64,   /* # of tuples processed */
}

const _: () = assert!(size_of::<DR_copy>() == 56);
const _: () = assert!(offset_of!(DR_copy, pub_) == 0);
const _: () = assert!(offset_of!(DR_copy, cstate) == 40);
const _: () = assert!(offset_of!(DR_copy, processed) == 48);

/* NOTE: there's a copy of this in copyfromparse.c */
static BinarySignature: [c_char; 11] = [
    b'P' as c_char,
    b'G' as c_char,
    b'C' as c_char,
    b'O' as c_char,
    b'P' as c_char,
    b'Y' as c_char,
    b'\n' as c_char,
    0o377_u8 as c_char,
    b'\r' as c_char,
    b'\n' as c_char,
    0,
];

/*
 * COPY TO routines for built-in formats.
 */

/* text format */
static CopyToRoutineText: CopyToRoutine = CopyToRoutine {
    CopyToStart: Some(CopyToTextLikeStart),
    CopyToOutFunc: Some(CopyToTextLikeOutFunc),
    CopyToOneRow: Some(CopyToTextOneRow),
    CopyToEnd: Some(CopyToTextLikeEnd),
};

/* CSV format */
static CopyToRoutineCSV: CopyToRoutine = CopyToRoutine {
    CopyToStart: Some(CopyToTextLikeStart),
    CopyToOutFunc: Some(CopyToTextLikeOutFunc),
    CopyToOneRow: Some(CopyToCSVOneRow),
    CopyToEnd: Some(CopyToTextLikeEnd),
};

/* json format */
static CopyToRoutineJson: CopyToRoutine = CopyToRoutine {
    CopyToStart: Some(CopyToTextLikeStart),
    CopyToOutFunc: Some(CopyToTextLikeOutFunc),
    CopyToOneRow: Some(CopyToJsonOneRow),
    CopyToEnd: Some(CopyToJsonEnd),
};

/* binary format */
static CopyToRoutineBinary: CopyToRoutine = CopyToRoutine {
    CopyToStart: Some(CopyToBinaryStart),
    CopyToOutFunc: Some(CopyToBinaryOutFunc),
    CopyToOneRow: Some(CopyToBinaryOneRow),
    CopyToEnd: Some(CopyToBinaryEnd),
};

/* Return a COPY TO routine for the given options */
unsafe fn CopyToGetRoutine(opts: *const CopyFormatOptions) -> *const CopyToRoutine {
    if (*opts).format == COPY_FORMAT_CSV {
        return &raw const CopyToRoutineCSV;
    } else if (*opts).format == COPY_FORMAT_BINARY {
        return &raw const CopyToRoutineBinary;
    } else if (*opts).format == COPY_FORMAT_JSON {
        return &raw const CopyToRoutineJson;
    }

    /* default is text */
    &raw const CopyToRoutineText
}

/* Implementation of the start callback for text, CSV, and json formats */
unsafe extern "C" fn CopyToTextLikeStart(cstate: pg_sys::CopyToState, tupDesc: TupleDesc) {
    let cstate: CopyToState = cstate as CopyToState;

    /*
     * For non-binary copy, we need to convert null_print to file encoding,
     * because it will be sent directly with CopySendString.
     */
    if (*cstate).need_transcoding {
        (*cstate).opts.null_print_client = pg_server_to_any(
            (*cstate).opts.null_print,
            (*cstate).opts.null_print_len,
            (*cstate).file_encoding,
        );
    }

    /* if a header has been requested send the line */
    if (*cstate).opts.header_line == COPY_HEADER_TRUE {
        let mut cur: *mut ListCell;
        let mut hdr_delim: bool = false;

        Assert!((*cstate).opts.format != COPY_FORMAT_JSON);

        foreach!(cur, (*cstate).attnumlist, {
            let attnum: c_int = *lfirst_int(cur);
            let colname: *mut c_char;

            if hdr_delim {
                CopySendChar(cstate, *(*cstate).opts.delim.offset(0));
            }
            hdr_delim = true;

            colname = NameStr(&raw const (*TupleDescAttr(tupDesc, attnum - 1)).attname);

            if (*cstate).opts.format == COPY_FORMAT_CSV {
                CopyAttributeOutCSV(cstate, colname, false);
            } else {
                CopyAttributeOutText(cstate, colname);
            }
        });

        CopySendTextLikeEndOfRow(cstate);
    }

    /*
     * If FORCE_ARRAY has been specified, send the opening bracket.
     */
    if (*cstate).opts.format == COPY_FORMAT_JSON && (*cstate).opts.force_array {
        CopySendChar(cstate, b'[' as c_char);
        CopySendTextLikeEndOfRow(cstate);
    }
}

/*
 * Implementation of the outfunc callback for text, CSV, and json formats. Assign
 * the output function data to the given *finfo.
 */
#[allow(unused_variables)]
unsafe extern "C" fn CopyToTextLikeOutFunc(
    cstate: pg_sys::CopyToState,
    atttypid: Oid,
    finfo: *mut FmgrInfo,
) {
    let mut func_oid: Oid = 0;
    let mut is_varlena: bool = false;

    /* Set output function for an attribute */
    getTypeOutputInfo(atttypid, &raw mut func_oid, &raw mut is_varlena);
    fmgr_info(func_oid, finfo);
}

/* Implementation of the per-row callback for text format */
unsafe extern "C" fn CopyToTextOneRow(cstate: pg_sys::CopyToState, slot: *mut TupleTableSlot) {
    let cstate: CopyToState = cstate as CopyToState;

    CopyToTextLikeOneRow(cstate, slot, false);
}

/* Implementation of the per-row callback for CSV format */
unsafe extern "C" fn CopyToCSVOneRow(cstate: pg_sys::CopyToState, slot: *mut TupleTableSlot) {
    let cstate: CopyToState = cstate as CopyToState;

    CopyToTextLikeOneRow(cstate, slot, true);
}

/*
 * Workhorse for CopyToTextOneRow() and CopyToCSVOneRow().
 *
 * We use pg_always_inline to reduce function call overhead
 * and to help compilers to optimize away the 'is_csv' condition.
 */
#[inline(always)]
unsafe fn CopyToTextLikeOneRow(cstate: CopyToState, slot: *mut TupleTableSlot, is_csv: bool) {
    let mut need_delim: bool = false;
    let out_functions: *mut FmgrInfo = (*cstate).out_functions;
    /* PERF: CopyAttributeOutTextPlain() and friends apply */
    let plain: bool = !(*cstate).need_transcoding && !(*cstate).encoding_embeds_ascii;
    let delimc: c_char = *(*cstate).opts.delim.offset(0);
    let mut fastbuf: MaybeUninit<[c_char; (MAXDATELEN + 1) as usize]> = MaybeUninit::uninit();

    foreach_int!(attnum, attnum__state, (*cstate).attnumlist, {
        let value: Datum = *(*slot).tts_values.offset((attnum - 1) as isize);
        let isnull: bool = *(*slot).tts_isnull.offset((attnum - 1) as isize);

        if need_delim {
            CopySendChar(cstate, *(*cstate).opts.delim.offset(0));
        }
        need_delim = true;

        if isnull {
            CopySendString(cstate, (*cstate).opts.null_print_client);
        } else {
            let string: *mut c_char;

            /* PERF: see CopyOutFast() */
            match CopyOutFast(
                out_functions.offset((attnum - 1) as isize),
                value,
                fastbuf.as_mut_ptr() as *mut c_char,
                plain,
            ) {
                CopyOutFastResult::Slow => {}
                CopyOutFastResult::CString(len) => {
                    let buf: *const c_char = fastbuf.as_ptr() as *const c_char;

                    if is_csv {
                        let use_quote: bool = *(*cstate)
                            .opts
                            .force_quote_flags
                            .offset((attnum - 1) as isize);

                        if plain {
                            CopyAttributeOutCSVPlainLen(cstate, buf, len, use_quote);
                        } else {
                            CopyAttributeOutCSV(cstate, buf, use_quote);
                        }
                    } else if plain {
                        CopyAttributeOutTextPlain(cstate, buf, len, delimc);
                    } else {
                        CopyAttributeOutText(cstate, buf);
                    }
                    continue;
                }
                CopyOutFastResult::Bytes(data, len) => {
                    if is_csv {
                        CopyAttributeOutCSVPlainLen(
                            cstate,
                            data,
                            copy_strnlen(data, len),
                            *(*cstate)
                                .opts
                                .force_quote_flags
                                .offset((attnum - 1) as isize),
                        );
                    } else {
                        CopyAttributeOutTextPlain(cstate, data, len, delimc);
                    }
                    continue;
                }
            }

            string = OutputFunctionCall(out_functions.offset((attnum - 1) as isize), value);

            if is_csv {
                CopyAttributeOutCSV(
                    cstate,
                    string,
                    *(*cstate)
                        .opts
                        .force_quote_flags
                        .offset((attnum - 1) as isize),
                );
            } else {
                CopyAttributeOutText(cstate, string);
            }
        }
    });

    CopySendTextLikeEndOfRow(cstate);
}

/*
 * PERF: what CopyOutFast() found for one attribute value.
 */
enum CopyOutFastResult {
    /* call the output function, as 19.0 does */
    Slow,
    /* the output function's result is in the buffer: len bytes and a NUL */
    CString(usize),
    /* the output function's result is the len bytes at data, up to the first
     * NUL among them; only when plain */
    Bytes(*const c_char, usize),
}

/*
 * PERF: 19.0 calls the type's output function for every attribute value:
 * a call through fmgr, a palloc'd cstring, then strlen() and a copy of it.
 * For a few built-in output functions, this produces the same bytes without
 * the call and the palloc, by doing what that function does with a buffer
 * on the stack:
 *
 * int2out, int4out, int8out: pg_itoa(), pg_ltoa(), pg_lltoa().
 * float4out, float8out(_internal): with extra_float_digits > 0, the
 *	shortest-decimal conversion; otherwise the function is called.
 * date_out, timestamp_out, timestamptz_out: for a finite value that
 *	timestamp2tm() converts, EncodeDateOnly() / EncodeDateTime() with
 *	DateStyle (and the session time zone, through timestamp2tm), as the
 *	functions do; anything else (infinities, out of range values with
 *	their error) goes to the function.
 * textout, varcharout, bpcharout: text_to_cstring() copies the bytes of a
 *	value that is neither compressed nor external; when plain, those bytes
 *	are used where they are.  The cstring of the C ends at the first NUL
 *	among them, and so does every use here.
 *
 * The function is identified by finfo->fn_oid.  fmgr_info() resolves a
 * built-in function's OID to the built-in code without looking at pg_proc
 * (fmgr_isbuiltin()), and with no hook and no statistics tracking, so an
 * fn_oid below names exactly that code.  A user-defined output function
 * has an OID of its own and takes the slow path.
 */
#[inline(always)]
unsafe fn CopyOutFast(
    finfo: *mut FmgrInfo,
    value: Datum,
    buf: *mut c_char,
    plain: bool,
) -> CopyOutFastResult {
    let fn_oid: Oid = (*finfo).fn_oid;

    if fn_oid == F_INT4OUT as Oid {
        return CopyOutFastResult::CString(pg_ltoa(DatumGetInt32(value), buf) as usize);
    } else if fn_oid == F_INT8OUT as Oid {
        return CopyOutFastResult::CString(pg_lltoa(DatumGetInt64(value), buf) as usize);
    } else if fn_oid == F_INT2OUT as Oid {
        return CopyOutFastResult::CString(pg_itoa(DatumGetInt16(value), buf) as usize);
    } else if fn_oid == F_FLOAT8OUT as Oid {
        if extra_float_digits > 0 {
            let len: c_int = double_to_shortest_decimal_bufn(DatumGetFloat8(value), buf);

            *buf.offset(len as isize) = 0;
            return CopyOutFastResult::CString(len as usize);
        }
    } else if fn_oid == F_FLOAT4OUT as Oid {
        if extra_float_digits > 0 {
            let len: c_int = float_to_shortest_decimal_bufn(DatumGetFloat4(value), buf);

            *buf.offset(len as isize) = 0;
            return CopyOutFastResult::CString(len as usize);
        }
    } else if fn_oid == F_TIMESTAMPTZ_OUT as Oid {
        let dt: TimestampTz = DatumGetTimestampTz(value);
        let mut tz: c_int = 0;
        let mut tt: pg_tm = core::mem::zeroed();
        let mut fsec: fsec_t = 0;
        let mut tzn: *const c_char = null_mut();

        if !TIMESTAMP_NOT_FINITE(dt)
            && timestamp2tm(
                dt,
                &raw mut tz,
                &raw mut tt,
                &raw mut fsec,
                &raw mut tzn,
                null_mut(),
            ) == 0
        {
            EncodeDateTime(&raw mut tt, fsec, true, tz, tzn, DateStyle, buf);
            return CopyOutFastResult::CString(strlen(buf));
        }
    } else if fn_oid == F_TIMESTAMP_OUT as Oid {
        let timestamp: Timestamp = DatumGetTimestamp(value);
        let mut tt: pg_tm = core::mem::zeroed();
        let mut fsec: fsec_t = 0;

        if !TIMESTAMP_NOT_FINITE(timestamp)
            && timestamp2tm(
                timestamp,
                null_mut(),
                &raw mut tt,
                &raw mut fsec,
                null_mut(),
                null_mut(),
            ) == 0
        {
            EncodeDateTime(&raw mut tt, fsec, false, 0, null_mut(), DateStyle, buf);
            return CopyOutFastResult::CString(strlen(buf));
        }
    } else if fn_oid == F_DATE_OUT as Oid {
        let date: DateADT = DatumGetDateADT(value);
        let mut tt: pg_tm = core::mem::zeroed();

        if !DATE_NOT_FINITE(date) {
            j2date(
                date.wrapping_add(POSTGRES_EPOCH_JDATE as DateADT),
                &raw mut tt.tm_year,
                &raw mut tt.tm_mon,
                &raw mut tt.tm_mday,
            );
            EncodeDateOnly(&raw mut tt, DateStyle, buf);
            return CopyOutFastResult::CString(strlen(buf));
        }
    } else if plain
        && (fn_oid == F_TEXTOUT as Oid
            || fn_oid == F_VARCHAROUT as Oid
            || fn_oid == F_BPCHAROUT as Oid)
    {
        let t: *const c_char = DatumGetPointer(value) as *const c_char;

        if !VARATT_IS_COMPRESSED(t) && !VARATT_IS_EXTERNAL(t) {
            return CopyOutFastResult::Bytes(VARDATA_ANY(t), VARSIZE_ANY_EXHDR(t));
        }
    }
    CopyOutFastResult::Slow
}

/* PERF: the length of the cstring that the len bytes at s make, up to the
 * first NUL among them */
#[inline(always)]
unsafe fn copy_strnlen(s: *const c_char, len: usize) -> usize {
    let nul: *mut c_void = memchr(s as *const c_void, 0, len);

    if nul.is_null() {
        len
    } else {
        (nul as *const c_char).offset_from(s) as usize
    }
}

/* Implementation of the end callback for text and CSV formats */
#[allow(unused_variables)]
unsafe extern "C" fn CopyToTextLikeEnd(cstate: pg_sys::CopyToState) {
    /* Nothing to do here */
}

/* Implementation of the end callback for json format */
unsafe extern "C" fn CopyToJsonEnd(cstate: pg_sys::CopyToState) {
    let cstate: CopyToState = cstate as CopyToState;

    if (*cstate).opts.force_array {
        CopySendChar(cstate, b']' as c_char);
        CopySendTextLikeEndOfRow(cstate);
    }
}

/* Implementation of per-row callback for json format */
unsafe extern "C" fn CopyToJsonOneRow(cstate: pg_sys::CopyToState, slot: *mut TupleTableSlot) {
    let cstate: CopyToState = cstate as CopyToState;
    let rowdata: Datum;

    resetStringInfo((*cstate).json_buf);

    if !(*cstate).json_projvalues.is_null() {
        /*
         * Column list case: project selected column values into sequential
         * positions matching the custom TupleDesc, then form a new tuple.
         */
        let tup: HeapTuple;
        let mut i: c_int = 0;

        foreach_int!(attnum, attnum__state, (*cstate).attnumlist, {
            *(*cstate).json_projvalues.offset(i as isize) =
                *(*slot).tts_values.offset((attnum - 1) as isize);
            *(*cstate).json_projnulls.offset(i as isize) =
                *(*slot).tts_isnull.offset((attnum - 1) as isize);
            i += 1;
        });

        tup = heap_form_tuple(
            (*cstate).tupDesc,
            (*cstate).json_projvalues,
            (*cstate).json_projnulls,
        );

        /*
         * heap_form_tuple already stamps the datum-length, type-id, and
         * type-mod fields on t_data, so we can use it directly as a composite
         * Datum without the extra pallocmemcpy that heap_copy_tuple_as_datum
         * would do.  Any TOAST pointers in the projected values will be
         * detoasted by the per-column output functions called from
         * composite_to_json.
         */
        rowdata = HeapTupleGetDatum(tup);
    } else {
        /*
         * Full table or query without column list.  For a query, the slot's
         * descriptor is either an unregistered RECORD type, which
         * composite_to_json's lookup_rowtype_tupdesc() cannot look up, or,
         * when the top plan node does not project, the row type of a scanned
         * table, whose column names need not match the query's.  Either way,
         * the datum must be stamped with the query's blessed descriptor.
         *
         * A virtual slot has no physical tuple, so form one directly.
         * Otherwise copy the slot's tuple and stamp the copy with the query's
         * descriptor.  That is safe because the tuple's physical layout
         * matches the query's result descriptor: a scan returns its scan
         * tuple unprojected only if tlist_matches_tupdesc() holds, which
         * rules out dropped columns and columns with missing values.
         */
        if !(*cstate).rel.is_null() {
            rowdata = ExecFetchSlotHeapTupleDatum(slot);
        } else if TTS_IS_VIRTUAL(slot) {
            rowdata = HeapTupleGetDatum(heap_form_tuple(
                (*cstate).tupDesc,
                (*slot).tts_values,
                (*slot).tts_isnull,
            ));
        } else {
            let tup: HeapTuple;
            let mut shouldFree: bool = false;

            Assert!((*(*slot).tts_tupleDescriptor).natts == (*(*cstate).tupDesc).natts);

            tup = ExecFetchSlotHeapTuple(slot, false, &raw mut shouldFree);
            rowdata = heap_copy_tuple_as_datum(tup, (*cstate).tupDesc);
            if shouldFree {
                heap_freetuple(tup);
            }
        }
    }

    composite_to_json(rowdata, (*cstate).json_buf, false);

    if (*cstate).opts.force_array {
        if (*cstate).json_row_delim_needed {
            CopySendChar(cstate, b',' as c_char);
        } else {
            /* first row needs no delimiter */
            CopySendChar(cstate, b' ' as c_char);
            (*cstate).json_row_delim_needed = true;
        }
    }

    /*
     * Convert the JSON output to the target encoding if needed.  Unlike the
     * text and CSV paths which convert per-attribute via CopyAttributeOut*,
     * composite_to_json() emits the whole row as one buffer, so we transcode
     * it here in a single call before sending.
     */
    if (*cstate).need_transcoding {
        let converted: *mut c_char;

        converted = pg_server_to_any(
            (*(*cstate).json_buf).data,
            (*(*cstate).json_buf).len,
            (*cstate).file_encoding,
        );
        /* size_t to int, as the C's argument passing converts */
        CopySendData(
            cstate,
            converted as *const c_void,
            strlen(converted) as c_int,
        );
        if converted != (*(*cstate).json_buf).data {
            pfree(converted as *mut c_void);
        }
    } else {
        CopySendData(
            cstate,
            (*(*cstate).json_buf).data as *const c_void,
            (*(*cstate).json_buf).len,
        );
    }

    CopySendTextLikeEndOfRow(cstate);
}

/*
 * Implementation of the start callback for binary format. Send a header
 * for a binary copy.
 */
#[allow(unused_variables)]
unsafe extern "C" fn CopyToBinaryStart(cstate: pg_sys::CopyToState, tupDesc: TupleDesc) {
    let cstate: CopyToState = cstate as CopyToState;
    let mut tmp: int32;

    /* Signature */
    CopySendData(cstate, BinarySignature.as_ptr() as *const c_void, 11);
    /* Flags field */
    tmp = 0;
    CopySendInt32(cstate, tmp);
    /* No header extension */
    tmp = 0;
    CopySendInt32(cstate, tmp);
}

/*
 * Implementation of the outfunc callback for binary format. Assign
 * the binary output function to the given *finfo.
 */
#[allow(unused_variables)]
unsafe extern "C" fn CopyToBinaryOutFunc(
    cstate: pg_sys::CopyToState,
    atttypid: Oid,
    finfo: *mut FmgrInfo,
) {
    let mut func_oid: Oid = 0;
    let mut is_varlena: bool = false;

    /* Set output function for an attribute */
    getTypeBinaryOutputInfo(atttypid, &raw mut func_oid, &raw mut is_varlena);
    fmgr_info(func_oid, finfo);
}

/* Implementation of the per-row callback for binary format */
unsafe extern "C" fn CopyToBinaryOneRow(cstate: pg_sys::CopyToState, slot: *mut TupleTableSlot) {
    let cstate: CopyToState = cstate as CopyToState;
    let out_functions: *mut FmgrInfo = (*cstate).out_functions;

    /* Binary per-tuple header */
    CopySendInt16(cstate, list_length((*cstate).attnumlist) as int16);

    foreach_int!(attnum, attnum__state, (*cstate).attnumlist, {
        let value: Datum = *(*slot).tts_values.offset((attnum - 1) as isize);
        let isnull: bool = *(*slot).tts_isnull.offset((attnum - 1) as isize);

        if isnull {
            CopySendInt32(cstate, -1);
        } else {
            let outputbytes: *mut bytea;

            outputbytes = SendFunctionCall(out_functions.offset((attnum - 1) as isize), value);
            /* Size - int is computed in Size, then converted to int32 */
            CopySendInt32(
                cstate,
                VARSIZE(outputbytes).wrapping_sub(VARHDRSZ as Size) as int32,
            );
            CopySendData(
                cstate,
                VARDATA(outputbytes) as *const c_void,
                VARSIZE(outputbytes).wrapping_sub(VARHDRSZ as Size) as c_int,
            );
        }
    });

    CopySendEndOfRow(cstate);
}

/* Implementation of the end callback for binary format */
unsafe extern "C" fn CopyToBinaryEnd(cstate: pg_sys::CopyToState) {
    let cstate: CopyToState = cstate as CopyToState;

    /* Generate trailer for a binary copy */
    CopySendInt16(cstate, -1);
    /* Need to flush out the trailer */
    CopySendEndOfRow(cstate);
}

/*
 * Send copy start/stop messages for frontend copies.  These have changed
 * in past protocol redesigns.
 */
unsafe fn SendCopyBegin(cstate: CopyToState) {
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let natts: c_int = list_length((*cstate).attnumlist);
    let format: int16 = if (*cstate).opts.format == COPY_FORMAT_BINARY {
        1
    } else {
        0
    };
    let mut i: c_int;

    pq_beginmessage(buf.as_mut_ptr(), PqMsg_CopyOutResponse as c_char);
    pq_sendbyte(buf.as_mut_ptr(), format as uint8); /* overall format */
    if (*cstate).opts.format != COPY_FORMAT_JSON {
        pq_sendint16(buf.as_mut_ptr(), natts as uint16);
        i = 0;
        while i < natts {
            pq_sendint16(buf.as_mut_ptr(), format as uint16); /* per-column formats */
            i += 1;
        }
    } else {
        /*
         * For JSON format, report one text-format column.  Each CopyData
         * message contains one complete JSON object, not individual column
         * values, so the per-column count is always 1.
         */
        pq_sendint16(buf.as_mut_ptr(), 1);
        pq_sendint16(buf.as_mut_ptr(), 0);
    }

    pq_endmessage(buf.as_mut_ptr());
    (*cstate).copy_dest = COPY_FRONTEND;
}

#[allow(unused_variables)]
unsafe fn SendCopyEnd(cstate: CopyToState) {
    /* Shouldn't have any unsent data */
    Assert!((*(*cstate).fe_msgbuf).len == 0);
    /* Send Copy Done message */
    pq_putemptymessage(PqMsg_CopyDone as c_char);
}

/*----------
 * CopySendData sends output data to the destination (file or frontend)
 * CopySendString does the same for null-terminated strings
 * CopySendChar does the same for single characters
 * CopySendEndOfRow does the appropriate thing at end of each data row
 *	(data is not actually flushed except by CopySendEndOfRow)
 *
 * NB: no data conversion is applied by these functions
 *----------
 */
/*
 * PERF: CopySendData and CopySendString call appendBinaryStringInfo() in
 * 19.0; copy_append_binary() does the same with the common case inline.
 */
#[inline(always)]
unsafe fn CopySendData(cstate: CopyToState, databuf: *const c_void, datasize: c_int) {
    copy_append_binary((*cstate).fe_msgbuf, databuf as *const c_char, datasize);
}

#[inline(always)]
unsafe fn CopySendString(cstate: CopyToState, str: *const c_char) {
    /* size_t to int, as the C's argument passing converts */
    copy_append_binary((*cstate).fe_msgbuf, str, strlen(str) as c_int);
}

unsafe fn CopySendChar(cstate: CopyToState, c: c_char) {
    appendStringInfoCharMacro((*cstate).fe_msgbuf, c);
}

unsafe fn CopySendEndOfRow(cstate: CopyToState) {
    pg_func!(CopySendEndOfRow);

    let fe_msgbuf: StringInfo = (*cstate).fe_msgbuf;

    match (*cstate).copy_dest {
        COPY_FILE => {
            pgstat_report_wait_start(WAIT_EVENT_COPY_TO_WRITE);
            /* the int length is converted to size_t by the argument passing */
            if fwrite(
                (*fe_msgbuf).data as *const c_void,
                (*fe_msgbuf).len as usize as _,
                1,
                (*cstate).copy_file,
            ) != 1
                || ferror((*cstate).copy_file) != 0
            {
                if (*cstate).is_program {
                    if *errno() == EPIPE as c_int {
                        /*
                         * The pipe will be closed automatically on error at
                         * the end of transaction, but we might get a better
                         * error message from the subprocess' exit code than
                         * just "Broken Pipe"
                         */
                        ClosePipeToProgram(cstate);

                        /*
                         * If ClosePipeToProgram() didn't throw an error, the
                         * program terminated normally, but closed the pipe
                         * first. Restore errno, and throw an error.
                         */
                        *errno() = EPIPE as c_int;
                    }
                    ereport!(
                        ERROR,
                        errcode_for_file_access(),
                        errmsg!("could not write to COPY program: %m")
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode_for_file_access(),
                        errmsg!("could not write to COPY file: %m")
                    );
                }
            }
            pgstat_report_wait_end();
        }
        COPY_FRONTEND => {
            /* Dump the accumulated row as one CopyData message */
            /* the int length is converted to size_t by the argument passing */
            let _ = pq_putmessage(
                PqMsg_CopyData as c_char,
                (*fe_msgbuf).data,
                (*fe_msgbuf).len as usize,
            );
        }
        COPY_CALLBACK => {
            (*cstate).data_dest_cb.unwrap_unchecked()(
                (*fe_msgbuf).data as *mut c_void,
                (*fe_msgbuf).len,
            );
        }
        _ => {}
    }

    /* Update the progress */
    /* uint64 += int: the int is converted to uint64 */
    (*cstate).bytes_processed = (*cstate)
        .bytes_processed
        .wrapping_add((*fe_msgbuf).len as uint64);
    pgstat_progress_update_param(
        PROGRESS_COPY_BYTES_PROCESSED,
        (*cstate).bytes_processed as int64,
    );

    resetStringInfo(fe_msgbuf);
}

/*
 * Wrapper function of CopySendEndOfRow for text, CSV, and json formats. Sends the
 * line termination and do common appropriate things for the end of row.
 */
#[inline]
unsafe fn CopySendTextLikeEndOfRow(cstate: CopyToState) {
    match (*cstate).copy_dest {
        COPY_FILE => {
            /* Default line termination depends on platform */
            #[cfg(not(windows))]
            CopySendChar(cstate, b'\n' as c_char);
            #[cfg(windows)]
            CopySendString(cstate, c"\r\n".as_ptr());
        }
        COPY_FRONTEND => {
            /* The FE/BE protocol uses \n as newline for all platforms */
            CopySendChar(cstate, b'\n' as c_char);
        }
        _ => {}
    }

    /* Now take the actions related to the end of a row */
    CopySendEndOfRow(cstate);
}

/*
 * These functions do apply some data conversion
 */

/*
 * CopySendInt32 sends an int32 in network byte order
 */
#[inline]
unsafe fn CopySendInt32(cstate: CopyToState, val: int32) {
    let buf: uint32;

    buf = pg_hton32(val as uint32);
    CopySendData(
        cstate,
        (&raw const buf) as *const c_void,
        size_of::<uint32>() as c_int,
    );
}

/*
 * CopySendInt16 sends an int16 in network byte order
 */
#[inline]
unsafe fn CopySendInt16(cstate: CopyToState, val: int16) {
    let buf: uint16;

    buf = pg_hton16(val as uint16);
    CopySendData(
        cstate,
        (&raw const buf) as *const c_void,
        size_of::<uint16>() as c_int,
    );
}

/*
 * Closes the pipe to an external program, checking the pclose() return code.
 */
unsafe fn ClosePipeToProgram(cstate: CopyToState) {
    pg_func!(ClosePipeToProgram);

    let pclose_rc: c_int;

    Assert!((*cstate).is_program);

    pclose_rc = ClosePipeStream((*cstate).copy_file);
    if pclose_rc == -1 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close pipe to external command: %m")
        );
    } else if pclose_rc != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_EXTERNAL_ROUTINE_EXCEPTION),
            errmsg!("program \"%s\" failed", (*cstate).filename),
            errdetail_internal!("%s", wait_result_to_str(pclose_rc))
        );
    }
}

/*
 * Release resources allocated in a cstate for COPY TO.
 */
unsafe fn EndCopy(cstate: CopyToState) {
    pg_func!(EndCopy);

    if (*cstate).is_program {
        ClosePipeToProgram(cstate);
    } else if !(*cstate).filename.is_null() && FreeFile((*cstate).copy_file) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", (*cstate).filename)
        );
    }

    pgstat_progress_end_command();

    MemoryContextDelete((*cstate).copycontext);

    if !(*cstate).partitions.is_null() {
        list_free((*cstate).partitions);
    }

    pfree(cstate as *mut c_void);
}

/*
 * Setup CopyToState to read tuples from a table or a query for COPY TO.
 *
 * 'rel': Relation to be copied
 * 'raw_query': Query whose results are to be copied
 * 'queryRelId': OID of base relation to convert to a query (for RLS)
 * 'filename': Name of server-local file to write, NULL for STDOUT
 * 'is_program': true if 'filename' is program to execute
 * 'data_dest_cb': Callback that processes the output data
 * 'attnamelist': List of char *, columns to include. NIL selects all cols.
 * 'options': List of DefElem. See copy_opt_item in gram.y for selections.
 *
 * Returns a CopyToState, to be passed to DoCopyTo() and related functions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BeginCopyTo(
    pstate: *mut ParseState,
    rel: Relation,
    raw_query: *mut RawStmt,
    queryRelId: Oid,
    filename: *const c_char,
    is_program: bool,
    data_dest_cb: copy_data_dest_cb,
    attnamelist: *mut List,
    options: *mut List,
) -> pg_sys::CopyToState {
    pg_func!(BeginCopyTo);

    let cstate: CopyToState;
    let pipe: bool = filename.is_null() && data_dest_cb.is_none();
    let mut tupDesc: TupleDesc;
    let num_phys_attrs: c_int;
    let oldcontext: MemoryContext;
    let progress_cols: [c_int; 2] = [PROGRESS_COPY_COMMAND, PROGRESS_COPY_TYPE];
    let mut progress_vals: [int64; 2] = [PROGRESS_COPY_COMMAND_TO as int64, 0];
    let mut children: *mut List = NIL;

    if !rel.is_null() && (*(*rel).rd_rel).relkind != RELKIND_RELATION as c_char {
        if (*(*rel).rd_rel).relkind == RELKIND_VIEW as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("cannot copy from view \"%s\"", RelationGetRelationName(rel)),
                errhint!("Try the COPY (SELECT ...) TO variant.")
            );
        } else if (*(*rel).rd_rel).relkind == RELKIND_MATVIEW as c_char {
            if !RelationIsPopulated(rel) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "cannot copy from unpopulated materialized view \"%s\"",
                        RelationGetRelationName(rel)
                    ),
                    errhint!("Use the REFRESH MATERIALIZED VIEW command.")
                );
            }
        } else if (*(*rel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot copy from foreign table \"%s\"",
                    RelationGetRelationName(rel)
                ),
                errhint!("Try the COPY (SELECT ...) TO variant.")
            );
        } else if (*(*rel).rd_rel).relkind == RELKIND_SEQUENCE as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot copy from sequence \"%s\"",
                    RelationGetRelationName(rel)
                )
            );
        } else if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            /*
             * Collect OIDs of relation containing data, so that later
             * DoCopyTo can copy the data from them.
             */
            children = find_all_inheritors(
                RelationGetRelid(rel),
                AccessShareLock as LOCKMODE,
                null_mut(),
            );

            foreach_oid!(child, child__state, children, {
                let relkind: c_char = get_rel_relkind(child);

                if relkind == RELKIND_FOREIGN_TABLE as c_char {
                    let relation_name: *mut c_char = get_rel_name(child);

                    ereport!(
                        ERROR,
                        errcode(ERRCODE_WRONG_OBJECT_TYPE),
                        errmsg!("cannot copy from foreign table \"%s\"", relation_name),
                        errdetail!(
                            "Partition \"%s\" is a foreign table in partitioned table \"%s\".",
                            relation_name,
                            RelationGetRelationName(rel)
                        ),
                        errhint!("Try the COPY (SELECT ...) TO variant.")
                    );
                }

                /* Unlogged partitions are inaccessible during recovery. */
                if RecoveryInProgress()
                    && get_rel_persistence(child) == RELPERSISTENCE_UNLOGGED as c_char
                {
                    let relation_name: *mut c_char = get_rel_name(child);

                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("cannot access temporary or unlogged relations during recovery"),
                        errdetail!(
                            "Partition \"%s\" is an unlogged table in partitioned table \"%s\".",
                            relation_name,
                            RelationGetRelationName(rel)
                        )
                    );
                }

                /* Exclude tables with no data */
                if RELKIND_HAS_PARTITIONS(relkind) {
                    children = foreach_delete_current!(children, child__state);
                }
            });
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot copy from non-table relation \"%s\"",
                    RelationGetRelationName(rel)
                )
            );
        }
    }

    /* Temporary and unlogged relations are inaccessible during recovery. */
    if !rel.is_null() && !RelationIsPermanent(rel) && RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot access temporary or unlogged relations during recovery")
        );
    }

    /* Allocate workspace and zero all fields */
    cstate = palloc0_object::<CopyToStateData>();

    /*
     * We allocate everything used by a cstate in a new memory context. This
     * avoids memory leaks during repeated use of COPY in a query.
     */
    (*cstate).copycontext = AllocSetContextCreate(
        CurrentMemoryContext,
        c"COPY",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    oldcontext = MemoryContextSwitchTo((*cstate).copycontext);

    /* Extract options from the statement node tree */
    ProcessCopyOptions(
        pstate,
        &raw mut (*cstate).opts,
        false, /* is_from */
        options,
    );

    /* Set format routine */
    (*cstate).routine = CopyToGetRoutine(&raw const (*cstate).opts);

    /* Process the source/target relation or query */
    if !rel.is_null() {
        Assert!(raw_query.is_null());

        (*cstate).rel = rel;

        tupDesc = RelationGetDescr((*cstate).rel);
        (*cstate).partitions = children;
        (*cstate).tupDesc = tupDesc;
    } else {
        let rewritten: *mut List;
        let query: *mut Query;
        let plan: *mut PlannedStmt;
        let dest: *mut DestReceiver;

        (*cstate).rel = null_mut();
        (*cstate).partitions = NIL;

        /*
         * Run parse analysis and rewrite.  Note this also acquires sufficient
         * locks on the source table(s).
         */
        rewritten = pg_analyze_and_rewrite_fixedparams(
            raw_query,
            (*pstate).p_sourcetext,
            null_mut(),
            0,
            null_mut(),
        );

        /* check that we got back something we can work with */
        if rewritten == NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("DO INSTEAD NOTHING rules are not supported for COPY")
            );
        } else if list_length(rewritten) > 1 {
            let mut lc: *mut ListCell;

            /* examine queries to determine which error message to issue */
            foreach!(lc, rewritten, {
                let q: *mut Query = lfirst_node::<Query>(T_Query, lc);

                if (*q).querySource == QSRC_QUAL_INSTEAD_RULE {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("conditional DO INSTEAD rules are not supported for COPY")
                    );
                }
                if (*q).querySource == QSRC_NON_INSTEAD_RULE {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("DO ALSO rules are not supported for COPY")
                    );
                }
            });

            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("multi-statement DO INSTEAD rules are not supported for COPY")
            );
        }

        query = linitial_node::<Query>(T_Query, rewritten);

        /* The grammar allows SELECT INTO, but we don't support that */
        if !(*query).utilityStmt.is_null() && IsA((*query).utilityStmt, T_CreateTableAsStmt) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("COPY (SELECT INTO) is not supported")
            );
        }

        /* The only other utility command we could see is NOTIFY */
        if !(*query).utilityStmt.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("COPY query must not be a utility command")
            );
        }

        /*
         * Similarly the grammar doesn't enforce the presence of a RETURNING
         * clause, but this is required here.
         */
        if (*query).commandType != CMD_SELECT && (*query).returningList == NIL {
            Assert!(
                (*query).commandType == CMD_INSERT
                    || (*query).commandType == CMD_UPDATE
                    || (*query).commandType == CMD_DELETE
                    || (*query).commandType == CMD_MERGE
            );

            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("COPY query must have a RETURNING clause")
            );
        }

        /* plan the query */
        plan = pg_plan_query(
            query,
            (*pstate).p_sourcetext,
            CURSOR_OPT_PARALLEL_OK,
            null_mut(),
            null_mut(),
        );

        /*
         * With row-level security and a user using "COPY relation TO", we
         * have to convert the "COPY relation TO" to a query-based COPY (eg:
         * "COPY (SELECT * FROM ONLY relation) TO"), to allow the rewriter to
         * add in any RLS clauses.
         *
         * When this happens, we are passed in the relid of the originally
         * found relation (which we have locked).  As the planner will look up
         * the relation again, we double-check here to make sure it found the
         * same one that we have locked.
         */
        if queryRelId != InvalidOid {
            /*
             * Note that with RLS involved there may be multiple relations,
             * and while the one we need is almost certainly first, we don't
             * make any guarantees of that in the planner, so check the whole
             * list and make sure we find the original relation.
             */
            if !list_member_oid((*plan).relationOids, queryRelId) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!("relation referenced by COPY statement has changed")
                );
            }
        }

        /*
         * Use a snapshot with an updated command ID to ensure this query sees
         * results of any previously executed queries.
         */
        PushCopiedSnapshot(GetActiveSnapshot());
        UpdateActiveSnapshotCommandId();

        /* Create dest receiver for COPY OUT */
        dest = CreateDestReceiver(DestCopyOut);
        (*(dest as *mut DR_copy)).cstate = cstate;

        /* Create a QueryDesc requesting no output */
        (*cstate).queryDesc = CreateQueryDesc(
            plan,
            (*pstate).p_sourcetext,
            GetActiveSnapshot(),
            InvalidSnapshot,
            dest,
            null_mut(),
            null_mut(),
            0,
        );

        /*
         * Call ExecutorStart to prepare the plan for execution.
         *
         * ExecutorStart computes a result tupdesc for us
         */
        ExecutorStart((*cstate).queryDesc, 0);

        tupDesc = (*(*cstate).queryDesc).tupDesc;
        tupDesc = BlessTupleDesc(tupDesc);
        (*cstate).tupDesc = tupDesc;
    }

    /* Generate or convert list of attributes to process */
    (*cstate).attnumlist = CopyGetAttnums(tupDesc, (*cstate).rel, attnamelist);

    /* Set up JSON-specific state */
    if (*cstate).opts.format == COPY_FORMAT_JSON {
        (*cstate).json_buf = makeStringInfo();

        /*
         * Build a projected TupleDesc describing only the selected columns so
         * that composite_to_json() emits the right column names and types;
         * needed when an explicit column list was given (possibly with a
         * different column order) or when generated columns are excluded from
         * the output.
         */
        if !rel.is_null()
            && (attnamelist != NIL || list_length((*cstate).attnumlist) < (*tupDesc).natts)
        {
            let natts: c_int = list_length((*cstate).attnumlist);
            let resultDesc: TupleDesc;

            resultDesc = CreateTemplateTupleDesc(natts);

            foreach_int!(attnum, attnum__state, (*cstate).attnumlist, {
                let attr: Form_pg_attribute = TupleDescAttr(tupDesc, attnum - 1);

                TupleDescInitEntry(
                    resultDesc,
                    (foreach_current_index!(attnum__state) + 1) as AttrNumber,
                    NameStr(&raw const (*attr).attname),
                    (*attr).atttypid,
                    (*attr).atttypmod,
                    (*attr).attndims as c_int,
                );
            });

            TupleDescFinalize(resultDesc);
            (*cstate).tupDesc = BlessTupleDesc(resultDesc);

            /*
             * Pre-allocate arrays for projecting selected column values into
             * sequential positions matching the custom TupleDesc.
             */
            (*cstate).json_projvalues = palloc_array::<Datum>(natts as Size);
            (*cstate).json_projnulls = palloc_array::<bool>(natts as Size);
        }
    }

    num_phys_attrs = (*tupDesc).natts;

    /* Convert FORCE_QUOTE name list to per-column flags, check validity */
    (*cstate).opts.force_quote_flags =
        palloc0((num_phys_attrs as Size).wrapping_mul(size_of::<bool>())) as *mut bool;
    if (*cstate).opts.force_quote_all {
        MemSet(
            (*cstate).opts.force_quote_flags,
            true as c_int,
            (num_phys_attrs as Size).wrapping_mul(size_of::<bool>()),
        );
    } else if !(*cstate).opts.force_quote.is_null() {
        let attnums: *mut List;
        let mut cur: *mut ListCell;

        attnums = CopyGetAttnums(tupDesc, (*cstate).rel, (*cstate).opts.force_quote);

        foreach!(cur, attnums, {
            let attnum: c_int = *lfirst_int(cur);
            let attr: Form_pg_attribute = TupleDescAttr(tupDesc, attnum - 1);

            if !list_member_int((*cstate).attnumlist, attnum) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
                    /*- translator: %s is the name of a COPY option, e.g. FORCE_NOT_NULL */
                    errmsg!(
                        "%s column \"%s\" not referenced by COPY",
                        c"FORCE_QUOTE".as_ptr(),
                        NameStr(&raw const (*attr).attname)
                    )
                );
            }
            *(*cstate)
                .opts
                .force_quote_flags
                .offset((attnum - 1) as isize) = true;
        });
    }

    /* Use client encoding when ENCODING option is not specified. */
    if (*cstate).opts.file_encoding < 0 {
        (*cstate).file_encoding = pg_get_client_encoding();
    } else {
        (*cstate).file_encoding = (*cstate).opts.file_encoding;
    }

    /*
     * Set up encoding conversion info if the file and server encodings differ
     * (see also pg_server_to_any).
     */
    #[allow(clippy::needless_bool_assign)] /* as the C has it */
    if (*cstate).file_encoding == GetDatabaseEncoding()
        || (*cstate).file_encoding == PG_SQL_ASCII as c_int
    {
        (*cstate).need_transcoding = false;
    } else {
        (*cstate).need_transcoding = true;
    }

    /* See Multibyte encoding comment above */
    (*cstate).encoding_embeds_ascii = PG_ENCODING_IS_CLIENT_ONLY((*cstate).file_encoding);

    (*cstate).copy_dest = COPY_FILE; /* default */

    if data_dest_cb.is_some() {
        progress_vals[1] = PROGRESS_COPY_TYPE_CALLBACK as int64;
        (*cstate).copy_dest = COPY_CALLBACK;
        (*cstate).data_dest_cb = data_dest_cb;
    } else if pipe {
        progress_vals[1] = PROGRESS_COPY_TYPE_PIPE as int64;

        Assert!(!is_program); /* the grammar does not allow this */
        if whereToSendOutput != DestRemote {
            (*cstate).copy_file = stdout;
        }
    } else {
        (*cstate).filename = pstrdup(filename);
        (*cstate).is_program = is_program;

        if is_program {
            progress_vals[1] = PROGRESS_COPY_TYPE_PROGRAM as int64;
            (*cstate).copy_file = OpenPipeStream((*cstate).filename, PG_BINARY_W.as_ptr());
            if (*cstate).copy_file.is_null() {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not execute command \"%s\": %m", (*cstate).filename)
                );
            }
        } else {
            let oumask: mode_t; /* Pre-existing umask value */
            let mut st = MaybeUninit::<stat>::uninit();

            progress_vals[1] = PROGRESS_COPY_TYPE_FILE as int64;

            /*
             * Prevent write to relative path ... too easy to shoot oneself in
             * the foot by overwriting a database file ...
             */
            if is_absolute_path(filename) == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_NAME),
                    errmsg!("relative path not allowed for COPY to file")
                );
            }

            /* int | int, converted to mode_t by the argument passing */
            oumask = umask((S_IWGRP | S_IWOTH) as mode_t);
            let mut pg_try = PG_TRY(|| {
                (*cstate).copy_file = AllocateFile((*cstate).filename, PG_BINARY_W.as_ptr());
            });
            PG_FINALLY(&mut pg_try);
            {
                umask(oumask);
            }
            PG_END_TRY(pg_try);
            if (*cstate).copy_file.is_null() {
                /* copy errno because ereport subfunctions might change it */
                let save_errno: c_int = *errno();

                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not open file \"%s\" for writing: %m",
                        (*cstate).filename
                    ),
                    if save_errno == ENOENT || save_errno == EACCES {
                        errhint!(
                            "COPY TO instructs the PostgreSQL server process to write a file. You may want a client-side facility such as psql's \\copy."
                        )
                    } else {
                        0
                    }
                );
            }

            if fstat(fileno((*cstate).copy_file), st.as_mut_ptr()) != 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not stat file \"%s\": %m", (*cstate).filename)
                );
            }

            if S_ISDIR((*st.as_ptr()).st_mode) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!("\"%s\" is a directory", (*cstate).filename)
                );
            }
        }
    }

    /* initialize progress */
    pgstat_progress_start_command(
        PROGRESS_COMMAND_COPY,
        if !(*cstate).rel.is_null() {
            RelationGetRelid((*cstate).rel)
        } else {
            InvalidOid
        },
    );
    pgstat_progress_update_multi_param(2, progress_cols.as_ptr(), progress_vals.as_ptr());

    (*cstate).bytes_processed = 0;

    MemoryContextSwitchTo(oldcontext);

    cstate as pg_sys::CopyToState
}

/*
 * Clean up storage and release resources for COPY TO.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EndCopyTo(cstate: pg_sys::CopyToState) {
    let cstate: CopyToState = cstate as CopyToState;

    if !(*cstate).queryDesc.is_null() {
        /* Close down the query and free resources. */
        ExecutorFinish((*cstate).queryDesc);
        ExecutorEnd((*cstate).queryDesc);
        FreeQueryDesc((*cstate).queryDesc);
        PopActiveSnapshot();
    }

    /* Clean up storage */
    EndCopy(cstate);
}

/*
 * Copy from relation or query TO file.
 *
 * Returns the number of rows processed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DoCopyTo(cstate: pg_sys::CopyToState) -> uint64 {
    let cstate: CopyToState = cstate as CopyToState;
    let pipe: bool = (*cstate).filename.is_null() && (*cstate).data_dest_cb.is_none();
    let fe_copy: bool = pipe && whereToSendOutput == DestRemote;
    let tupDesc: TupleDesc;
    let num_phys_attrs: c_int;
    let mut cur: *mut ListCell;
    let mut processed: uint64 = 0;

    if fe_copy {
        SendCopyBegin(cstate);
    }

    if !(*cstate).rel.is_null() {
        tupDesc = RelationGetDescr((*cstate).rel);
    } else {
        tupDesc = (*(*cstate).queryDesc).tupDesc;
    }
    num_phys_attrs = (*tupDesc).natts;
    (*cstate).opts.null_print_client = (*cstate).opts.null_print; /* default */

    /* We use fe_msgbuf as a per-row buffer regardless of copy_dest */
    (*cstate).fe_msgbuf = makeStringInfo();

    /* Get info about the columns we need to process. */
    (*cstate).out_functions =
        palloc((num_phys_attrs as Size).wrapping_mul(size_of::<FmgrInfo>())) as *mut FmgrInfo;
    foreach!(cur, (*cstate).attnumlist, {
        let attnum: c_int = *lfirst_int(cur);
        let attr: Form_pg_attribute = TupleDescAttr(tupDesc, attnum - 1);

        (*(*cstate).routine).CopyToOutFunc.unwrap_unchecked()(
            cstate as pg_sys::CopyToState,
            (*attr).atttypid,
            (*cstate).out_functions.offset((attnum - 1) as isize),
        );
    });

    /*
     * Create a temporary memory context that we can reset once per row to
     * recover palloc'd memory.  This avoids any problems with leaks inside
     * datatype output routines, and should be faster than retail pfree's
     * anyway.  (We don't need a whole econtext as CopyFrom does.)
     */
    (*cstate).rowcontext = AllocSetContextCreate(
        CurrentMemoryContext,
        c"COPY TO",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    (*(*cstate).routine).CopyToStart.unwrap_unchecked()(cstate as pg_sys::CopyToState, tupDesc);

    if !(*cstate).rel.is_null() {
        /*
         * If COPY TO source table is a partitioned table, then open each
         * partition and process each individual partition.
         */
        if (*(*(*cstate).rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            foreach_oid!(child, child__state, (*cstate).partitions, {
                let scan_rel: Relation;

                /* We already got the lock in BeginCopyTo */
                scan_rel = table_open(child, NoLock as LOCKMODE);
                CopyRelationTo(cstate, scan_rel, (*cstate).rel, &raw mut processed);
                table_close(scan_rel, NoLock as LOCKMODE);
            });
        } else {
            CopyRelationTo(cstate, (*cstate).rel, null_mut(), &raw mut processed);
        }
    } else {
        /* run the plan --- the dest receiver will send tuples */
        ExecutorRun((*cstate).queryDesc, ForwardScanDirection, 0);
        processed = (*((*(*cstate).queryDesc).dest as *mut DR_copy)).processed;
    }

    (*(*cstate).routine).CopyToEnd.unwrap_unchecked()(cstate as pg_sys::CopyToState);

    MemoryContextDelete((*cstate).rowcontext);

    if fe_copy {
        SendCopyEnd(cstate);
    }

    processed
}

/*
 * Scans a single table and exports its rows to the COPY destination.
 *
 * root_rel can be set to the root table of rel if rel is a partition
 * table so that we can send tuples in root_rel's rowtype, which might
 * differ from individual partitions.
 */
unsafe fn CopyRelationTo(
    cstate: CopyToState,
    rel: Relation,
    root_rel: Relation,
    processed: *mut uint64,
) {
    let slot: *mut TupleTableSlot;
    let scandesc: TableScanDesc;
    let mut map: *mut AttrMap = null_mut();
    let mut root_slot: *mut TupleTableSlot = null_mut();

    scandesc = table_beginscan(rel, GetActiveSnapshot(), 0, null_mut(), SO_NONE as uint32);
    slot = table_slot_create(rel, null_mut());

    /*
     * If we are exporting partition data here, we check if converting tuples
     * to the root table's rowtype, because a partition might have column
     * order different than its root table.
     */
    if !root_rel.is_null() {
        root_slot = table_slot_create(root_rel, null_mut());
        map =
            build_attrmap_by_name_if_req(RelationGetDescr(rel), RelationGetDescr(root_rel), false);
    }

    while table_scan_getnextslot(scandesc, ForwardScanDirection, slot) {
        let copyslot: *mut TupleTableSlot;

        CHECK_FOR_INTERRUPTS();

        if !map.is_null() {
            copyslot = execute_attr_map_slot(map, slot, root_slot);
        } else {
            /* Deconstruct the tuple */
            slot_getallattrs(slot);
            copyslot = slot;
        }

        /* Format and send the data */
        CopyOneRowTo(cstate, copyslot);

        /*
         * Increment the number of processed tuples, and report the progress.
         */
        *processed = (*processed).wrapping_add(1);
        pgstat_progress_update_param(PROGRESS_COPY_TUPLES_PROCESSED, *processed as int64);
    }

    ExecDropSingleTupleTableSlot(slot);

    if !root_slot.is_null() {
        ExecDropSingleTupleTableSlot(root_slot);
    }

    if !map.is_null() {
        free_attrmap(map);
    }

    table_endscan(scandesc);
}

/*
 * Emit one row during DoCopyTo().
 */
#[inline]
unsafe fn CopyOneRowTo(cstate: CopyToState, slot: *mut TupleTableSlot) {
    let oldcontext: MemoryContext;

    MemoryContextReset((*cstate).rowcontext);
    oldcontext = MemoryContextSwitchTo((*cstate).rowcontext);

    /* Make sure the tuple is fully deconstructed */
    slot_getallattrs(slot);

    (*(*cstate).routine).CopyToOneRow.unwrap_unchecked()(cstate as pg_sys::CopyToState, slot);

    MemoryContextSwitchTo(oldcontext);
}

/*
 * Send text representation of one attribute, with conversion and escaping
 */
/*
 * #define DUMPSOFAR() \
 *	do { \
 *		if (ptr > start) \
 *			CopySendData(cstate, start, ptr - start); \
 *	} while (0)
 *
 * The macro reads the caller's cstate, start and ptr; the function takes
 * them as arguments.  ptr - start is a ptrdiff_t, converted to int by the
 * argument passing.
 */
#[inline(always)]
unsafe fn DUMPSOFAR(cstate: CopyToState, start: *const c_char, ptr: *const c_char) {
    if ptr > start {
        CopySendData(
            cstate,
            start as *const c_void,
            ptr.offset_from(start) as c_int,
        );
    }
}

unsafe fn CopyAttributeOutText(cstate: CopyToState, string: *const c_char) {
    let mut ptr: *const c_char;
    let mut start: *const c_char;
    let mut c: c_char;
    let delimc: c_char = *(*cstate).opts.delim.offset(0);

    if (*cstate).need_transcoding {
        /* size_t to int, as the C's argument passing converts */
        ptr = pg_server_to_any(string, strlen(string) as c_int, (*cstate).file_encoding);
    } else {
        ptr = string;
    }

    /*
     * We have to grovel through the string searching for control characters
     * and instances of the delimiter character.  In most cases, though, these
     * are infrequent.  To avoid overhead from calling CopySendData once per
     * character, we dump out all characters between escaped characters in a
     * single call.  The loop invariant is that the data from "start" to "ptr"
     * can be sent literally, but hasn't yet been.
     *
     * We can skip pg_encoding_mblen() overhead when encoding is safe, because
     * in valid backend encodings, extra bytes of a multibyte character never
     * look like ASCII.  This loop is sufficiently performance-critical that
     * it's worth making two copies of it to get the IS_HIGHBIT_SET() test out
     * of the normal safe-encoding path.
     */
    /*
     * As in the C, the pg_encoding_mblen() steps below are not bounded by
     * the terminating NUL.  When the converted string ends in a lead byte
     * whose mblen exceeds the bytes left, ptr steps over the NUL and the loop
     * reads, escapes and sends the bytes that follow until it lands on a NUL.
     * Built-in conversions that do this: UTF8 to GBK writes U+20AC as the lone
     * byte 0x80 (pg_gbk_mblen gives 2), and UTF8 to JOHAB writes 112 Hangul
     * syllables, U+B028 among them, with the lead byte 0x8F, which
     * pg_johab_mblen (pg_euc_mblen) takes for SS3 (3).  19.0 does this; the
     * reads and writes here are the C's, byte for byte, and the output past
     * the string depends only on what memory holds there.  ptr.offset() past
     * the allocation is undefined in Rust as ptr += is in C; both lower to
     * the same inbounds address arithmetic.
     */
    if (*cstate).encoding_embeds_ascii {
        start = ptr;
        loop {
            c = *ptr;
            if c == 0 {
                break;
            }
            if (c as c_uchar) < (0x20 as c_uchar) {
                /*
                 * \r and \n must be escaped, the others are traditional. We
                 * prefer to dump these using the C-like notation, rather than
                 * a backslash and the literal character, because it makes the
                 * dump file a bit more proof against Microsoftish data
                 * mangling.
                 */
                match c as c_uchar {
                    b'\x08' => {
                        c = b'b' as c_char;
                    }
                    b'\x0c' => {
                        c = b'f' as c_char;
                    }
                    b'\n' => {
                        c = b'n' as c_char;
                    }
                    b'\r' => {
                        c = b'r' as c_char;
                    }
                    b'\t' => {
                        c = b't' as c_char;
                    }
                    b'\x0b' => {
                        c = b'v' as c_char;
                    }
                    _ => {
                        /* If it's the delimiter, must backslash it */
                        if c != delimc {
                            /* All ASCII control chars are length 1 */
                            ptr = ptr.offset(1);
                            continue; /* fall to end of loop */
                        }
                    }
                }
                /* if we get here, we need to convert the control char */
                DUMPSOFAR(cstate, start, ptr);
                CopySendChar(cstate, b'\\' as c_char);
                CopySendChar(cstate, c);
                ptr = ptr.offset(1);
                start = ptr; /* do not include char in next run */
            } else if c == b'\\' as c_char || c == delimc {
                DUMPSOFAR(cstate, start, ptr);
                CopySendChar(cstate, b'\\' as c_char);
                start = ptr; /* we include char in next run */
                ptr = ptr.offset(1);
            } else if IS_HIGHBIT_SET(c) != 0 {
                ptr = ptr.offset(pg_encoding_mblen((*cstate).file_encoding, ptr) as isize);
            } else {
                ptr = ptr.offset(1);
            }
        }
    } else {
        /*
         * PERF: 19.0 runs the loop above without the IS_HIGHBIT_SET() test
         * here, one byte at a time.  CopyAttributeOutTextPlain() does the
         * same with the bytes that need no attention skipped many at a time.
         */
        CopyAttributeOutTextPlain(cstate, ptr, strlen(ptr), delimc);
        return;
    }

    DUMPSOFAR(cstate, start, ptr);
}

/*
 * PERF: the loop of CopyAttributeOutText() for encodings that do not embed
 * ASCII, over the len bytes at ptr.  19.0 looks at each byte in turn and
 * does nothing for any byte that is not below 0x20, a backslash or the
 * delimiter; copy_scan_special() skips such bytes many at a time, and the
 * body below is the C's for each byte it stops at.  A NUL ends the string,
 * as the C's loop condition does (callers that pass the length of a
 * cstring never have one inside).
 */
#[inline(always)]
unsafe fn CopyAttributeOutTextPlain(
    cstate: CopyToState,
    mut ptr: *const c_char,
    len: usize,
    delimc: c_char,
) {
    let end: *const c_char = ptr.add(len);
    let set: CopyScanSet = CopyScanSet {
        lt: 0x20,
        c: [b'\\', delimc as u8, delimc as u8, delimc as u8],
    };
    let mut start: *const c_char = ptr;
    let mut c: c_char;

    loop {
        ptr = copy_scan_special::<true>(ptr as *const u8, end as *const u8, &set) as *const c_char;
        if ptr == end {
            break;
        }
        c = *ptr;
        if c == 0 {
            break;
        }
        if (c as c_uchar) < (0x20 as c_uchar) {
            match c as c_uchar {
                b'\x08' => {
                    c = b'b' as c_char;
                }
                b'\x0c' => {
                    c = b'f' as c_char;
                }
                b'\n' => {
                    c = b'n' as c_char;
                }
                b'\r' => {
                    c = b'r' as c_char;
                }
                b'\t' => {
                    c = b't' as c_char;
                }
                b'\x0b' => {
                    c = b'v' as c_char;
                }
                _ => {
                    /* If it's the delimiter, must backslash it */
                    if c != delimc {
                        /* All ASCII control chars are length 1 */
                        ptr = ptr.offset(1);
                        continue; /* fall to end of loop */
                    }
                }
            }
            /* if we get here, we need to convert the control char */
            DUMPSOFAR(cstate, start, ptr);
            CopySendChar(cstate, b'\\' as c_char);
            CopySendChar(cstate, c);
            ptr = ptr.offset(1);
            start = ptr; /* do not include char in next run */
        } else {
            /* c == '\\' || c == delimc */
            DUMPSOFAR(cstate, start, ptr);
            CopySendChar(cstate, b'\\' as c_char);
            start = ptr; /* we include char in next run */
            ptr = ptr.offset(1);
        }
    }

    DUMPSOFAR(cstate, start, ptr);
}

/*
 * PERF: CopyAttributeOutCSV() for encodings that do not embed ASCII.  The
 * same steps as 19.0's, with the length of the string taken once:
 * strcmp() with null_print is a length and memcmp() test (null_print_len
 * is strlen(null_print)), strcmp() with "\\." a test of two bytes, the two
 * scans use copy_scan_special(), and the unquoted value is sent with the
 * length already known.
 */
#[inline(always)]
unsafe fn CopyAttributeOutCSVPlain(cstate: CopyToState, string: *const c_char, use_quote: bool) {
    CopyAttributeOutCSVPlainLen(cstate, string, strlen(string), use_quote);
}

/*
 * CopyAttributeOutCSVPlain() for a string of len bytes, which has no NUL
 * in it.  It need not be NUL-terminated unless need_transcoding is set.
 */
#[inline(always)]
unsafe fn CopyAttributeOutCSVPlainLen(
    cstate: CopyToState,
    string: *const c_char,
    len: usize,
    mut use_quote: bool,
) {
    let ptr: *const c_char;
    let plen: usize;
    let delimc: c_char = *(*cstate).opts.delim.offset(0);
    let quotec: c_char = *(*cstate).opts.quote.offset(0);
    let escapec: c_char = *(*cstate).opts.escape.offset(0);

    /* force quoting if it matches null_print (before conversion!) */
    if !use_quote
        && len == (*cstate).opts.null_print_len as usize
        && memcmp(
            string as *const c_void,
            (*cstate).opts.null_print as *const c_void,
            len,
        ) == 0
    {
        use_quote = true;
    }

    if (*cstate).need_transcoding {
        /* size_t to int, as the C's argument passing converts */
        ptr = pg_server_to_any(string, len as c_int, (*cstate).file_encoding);
        plen = strlen(ptr);
    } else {
        ptr = string;
        plen = len;
    }
    let end: *const c_char = ptr.add(plen);

    /*
     * Make a preliminary pass to discover if it needs quoting
     */
    if !use_quote {
        /*
         * Quote '\.' if it appears alone on a line, so that it will not be
         * interpreted as an end-of-data marker.
         */
        if plen == 2
            && *ptr == b'\\' as c_char
            && *ptr.add(1) == b'.' as c_char
            && list_length((*cstate).attnumlist) == 1
        {
            use_quote = true;
        } else {
            let set: CopyScanSet = CopyScanSet {
                lt: 0,
                c: [delimc as u8, quotec as u8, b'\n', b'\r'],
            };

            if copy_scan_special::<false>(ptr as *const u8, end as *const u8, &set)
                != end as *const u8
            {
                use_quote = true;
            }
        }
    }

    if use_quote {
        let set: CopyScanSet = CopyScanSet {
            lt: 0,
            c: [quotec as u8, escapec as u8, quotec as u8, escapec as u8],
        };
        let mut start: *const c_char = ptr;
        let mut p: *const c_char = ptr;

        CopySendChar(cstate, quotec);

        loop {
            p = copy_scan_special::<false>(p as *const u8, end as *const u8, &set) as *const c_char;
            if p == end {
                break;
            }
            /* c == quotec || c == escapec */
            DUMPSOFAR(cstate, start, p);
            CopySendChar(cstate, escapec);
            start = p; /* we include char in next run */
            p = p.offset(1);
        }
        DUMPSOFAR(cstate, start, end);

        CopySendChar(cstate, quotec);
    } else {
        /* If it doesn't need quoting, we can just dump it as-is */
        /* size_t to int, as CopySendString's argument passing converts */
        CopySendData(cstate, ptr as *const c_void, plen as c_int);
    }
}

/*
 * Send text representation of one attribute, with conversion and
 * CSV-style escaping
 */
unsafe fn CopyAttributeOutCSV(cstate: CopyToState, string: *const c_char, mut use_quote: bool) {
    if !(*cstate).encoding_embeds_ascii {
        CopyAttributeOutCSVPlain(cstate, string, use_quote);
        return;
    }

    let mut ptr: *const c_char;
    let mut start: *const c_char;
    let mut c: c_char;
    let delimc: c_char = *(*cstate).opts.delim.offset(0);
    let quotec: c_char = *(*cstate).opts.quote.offset(0);
    let escapec: c_char = *(*cstate).opts.escape.offset(0);
    let single_attr: bool = list_length((*cstate).attnumlist) == 1;

    /* force quoting if it matches null_print (before conversion!) */
    if !use_quote && strcmp(string, (*cstate).opts.null_print) == 0 {
        use_quote = true;
    }

    if (*cstate).need_transcoding {
        /* size_t to int, as the C's argument passing converts */
        ptr = pg_server_to_any(string, strlen(string) as c_int, (*cstate).file_encoding);
    } else {
        ptr = string;
    }

    /*
     * Make a preliminary pass to discover if it needs quoting
     */
    if !use_quote {
        /*
         * Quote '\.' if it appears alone on a line, so that it will not be
         * interpreted as an end-of-data marker.  (PG 18 and up will not
         * interpret '\.' in CSV that way, except in embedded-in-SQL data; but
         * we want the data to be loadable by older versions too.  Also, this
         * avoids breaking clients that are still using PQgetline().)
         */
        if single_attr && strcmp(ptr, c"\\.".as_ptr()) == 0 {
            use_quote = true;
        } else {
            let mut tptr: *const c_char = ptr;

            /* See CopyAttributeOutText: these steps can pass the NUL, as in the C. */
            loop {
                c = *tptr;
                if c == 0 {
                    break;
                }
                if c == delimc || c == quotec || c == b'\n' as c_char || c == b'\r' as c_char {
                    use_quote = true;
                    break;
                }
                if IS_HIGHBIT_SET(c) != 0 && (*cstate).encoding_embeds_ascii {
                    tptr = tptr.offset(pg_encoding_mblen((*cstate).file_encoding, tptr) as isize);
                } else {
                    tptr = tptr.offset(1);
                }
            }
        }
    }

    if use_quote {
        CopySendChar(cstate, quotec);

        /*
         * We adopt the same optimization strategy as in CopyAttributeOutText
         */
        start = ptr;
        /* See CopyAttributeOutText: these steps can pass the NUL, as in the C. */
        loop {
            c = *ptr;
            if c == 0 {
                break;
            }
            if c == quotec || c == escapec {
                DUMPSOFAR(cstate, start, ptr);
                CopySendChar(cstate, escapec);
                start = ptr; /* we include char in next run */
            }
            if IS_HIGHBIT_SET(c) != 0 && (*cstate).encoding_embeds_ascii {
                ptr = ptr.offset(pg_encoding_mblen((*cstate).file_encoding, ptr) as isize);
            } else {
                ptr = ptr.offset(1);
            }
        }
        DUMPSOFAR(cstate, start, ptr);

        CopySendChar(cstate, quotec);
    } else {
        /* If it doesn't need quoting, we can just dump it as-is */
        CopySendString(cstate, ptr);
    }
}

/*
 * copy_dest_startup --- executor startup
 */
#[allow(unused_variables)]
unsafe extern "C" fn copy_dest_startup(
    self_: *mut DestReceiver,
    operation: c_int,
    typeinfo: TupleDesc,
) {
    /* no-op */
}

/*
 * copy_dest_receive --- receive one tuple
 */
unsafe extern "C" fn copy_dest_receive(
    slot: *mut TupleTableSlot,
    self_: *mut DestReceiver,
) -> bool {
    let myState: *mut DR_copy = self_ as *mut DR_copy;
    let cstate: CopyToState = (*myState).cstate;

    /* Send the data */
    CopyOneRowTo(cstate, slot);

    /* Increment the number of processed tuples, and report the progress */
    (*myState).processed = (*myState).processed.wrapping_add(1);
    pgstat_progress_update_param(
        PROGRESS_COPY_TUPLES_PROCESSED,
        (*myState).processed as int64,
    );

    true
}

/*
 * copy_dest_shutdown --- executor end
 */
#[allow(unused_variables)]
unsafe extern "C" fn copy_dest_shutdown(self_: *mut DestReceiver) {
    /* no-op */
}

/*
 * copy_dest_destroy --- release DestReceiver object
 */
unsafe extern "C" fn copy_dest_destroy(self_: *mut DestReceiver) {
    pfree(self_ as *mut c_void);
}

/*
 * CreateCopyDestReceiver -- create a suitable DestReceiver object
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateCopyDestReceiver() -> *mut DestReceiver {
    let self_: *mut DR_copy = palloc_object::<DR_copy>();

    (*self_).pub_.receiveSlot = Some(copy_dest_receive);
    (*self_).pub_.rStartup = Some(copy_dest_startup);
    (*self_).pub_.rShutdown = Some(copy_dest_shutdown);
    (*self_).pub_.rDestroy = Some(copy_dest_destroy);
    (*self_).pub_.mydest = DestCopyOut;

    (*self_).cstate = null_mut(); /* will be set later */
    (*self_).processed = 0;

    self_ as *mut DestReceiver
}

/*-------------------------------------------------------------------------
 *
 * mbutils.rs
 *	  This file contains functions for encoding conversion.
 *
 * The string-conversion functions in this file share some API quirks.
 * Note the following:
 *
 * The functions return a palloc'd, null-terminated string if conversion
 * is required.  However, if no conversion is performed, the given source
 * string pointer is returned as-is.
 *
 * Although the presence of a length argument means that callers can pass
 * non-null-terminated strings, care is required because the same string
 * will be passed back if no conversion occurs.  Such callers *must* check
 * whether result == src and handle that case differently.
 *
 * If the source and destination encodings are the same, the source string
 * is returned without any verification; it's assumed to be valid data.
 * If that might not be the case, the caller is responsible for validating
 * the string using a separate call to pg_verify_mbstr().  Whenever the
 * source and destination encodings are different, the functions ensure that
 * the result is validly encoded according to the destination encoding.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/mb/mbutils.rs
 *
 * Ported from mbutils.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::ptr::null_mut;

use pg_sys::libc::{memchr, memcpy, strlen};
use pg_sys::*;

pg_check_decl!(PrepareClientEncoding(_));
pg_check_decl!(SetClientEncoding(_));
pg_check_decl!(InitializeClientEncoding());
pg_check_decl!(pg_get_client_encoding());
pg_check_decl!(pg_get_client_encoding_name());
pg_check_decl!(pg_do_encoding_conversion(_, _, _, _));
pg_check_decl!(pg_do_encoding_conversion_buf(_, _, _, _, _, _, _, _));
pg_check_decl!(pg_convert_to(_));
pg_check_decl!(pg_convert_from(_));
pg_check_decl!(pg_convert(_));
pg_check_decl!(length_in_encoding(_));
pg_check_decl!(pg_encoding_max_length_sql(_));
pg_check_decl!(pg_client_to_server(_, _));
pg_check_decl!(pg_any_to_server(_, _, _));
pg_check_decl!(pg_server_to_client(_, _));
pg_check_decl!(pg_server_to_any(_, _, _));
pg_check_decl!(pg_unicode_to_server(_, _));
pg_check_decl!(pg_unicode_to_server_noerror(_, _));
pg_check_decl!(pg_mb2wchar(_, _));
pg_check_decl!(pg_mb2wchar_with_len(_, _, _));
pg_check_decl!(pg_encoding_mb2wchar_with_len(_, _, _, _));
pg_check_decl!(pg_wchar2mb(_, _));
pg_check_decl!(pg_wchar2mb_with_len(_, _, _));
pg_check_decl!(pg_encoding_wchar2mb_with_len(_, _, _, _));
pg_check_decl!(pg_mblen_cstr(_));
pg_check_decl!(pg_mblen_range(_, _));
pg_check_decl!(pg_mblen_with_len(_, _));
pg_check_decl!(pg_mblen_unbounded(_));
pg_check_decl!(pg_mblen(_));
pg_check_decl!(pg_dsplen(_));
pg_check_decl!(pg_mbstrlen(_));
pg_check_decl!(pg_mbstrlen_with_len(_, _));
pg_check_decl!(pg_mbcliplen(_, _, _));
pg_check_decl!(pg_encoding_mbcliplen(_, _, _, _));
pg_check_decl!(pg_mbcharcliplen(_, _, _));
pg_check_decl!(SetDatabaseEncoding(_));
pg_check_decl!(SetMessageEncoding(_));
#[cfg(ENABLE_NLS)]
pg_check_decl!(pg_bind_textdomain_codeset(_));
pg_check_decl!(GetDatabaseEncoding());
pg_check_decl!(GetDatabaseEncodingName());
pg_check_decl!(getdatabaseencoding(_));
pg_check_decl!(pg_client_encoding(_));
pg_check_decl!(PG_char_to_encoding(_));
pg_check_decl!(PG_encoding_to_char(_));
pg_check_decl!(GetMessageEncoding());
pg_check_decl!(pg_database_encoding_character_incrementer());
pg_check_decl!(pg_database_encoding_max_length());
pg_check_decl!(pg_verifymbstr(_, _, _));
pg_check_decl!(pg_verify_mbstr(_, _, _, _));
pg_check_decl!(pg_verify_mbstr_len(_, _, _, _));
pg_check_decl!(check_encoding_conversion_args(_, _, _, _, _));
pg_check_decl!(report_invalid_encoding(_, _, _));
pg_check_decl!(report_untranslatable_char(_, _, _, _));
#[cfg(windows)]
pg_check_decl!(pgwin32_message_to_UTF16(_, _, _));

/*
 * The C includes access/xact.h, catalog/namespace.h, mb/pg_wchar.h,
 * utils/fmgrprotos.h, utils/memdebug.h, utils/memutils.h, utils/relcache.h
 * and varatt.h here; their declarations and twins come from pg_sys.
 *
 * #ifdef ENABLE_NLS is #[cfg(ENABLE_NLS)] (a CONFIG_CFGS symbol), #ifdef
 * WIN32 is #[cfg(windows)], and #ifdef VALGRIND_EXPENSIVE, a developer-only
 * symbol that nothing defines, is #[cfg(VALGRIND_EXPENSIVE)].
 *
 * pg_sys has no declarations of the Windows API (MultiByteToWideChar(),
 * WCHAR, UINT, CP_UTF8) and the bindings have no pg_enc2name.codepage
 * (declared only under WIN32) yet, so a Windows build fails to compile in
 * the #[cfg(windows)] code below until they are added, as in
 * pg_locale_libc.rs.
 */

/*
 * pg_enc2name_tbl[] and pg_wchar_table[] are declared in pg_wchar.h as
 * arrays of unknown size, which the bindings give as zero-length arrays.
 * These return &pg_enc2name_tbl[encoding] and &pg_wchar_table[encoding];
 * the int index is converted to a pointer offset, as C's subscript does.
 */
#[inline(always)]
unsafe fn pg_enc2name_tbl_at(encoding: c_int) -> *const pg_enc2name {
    (&raw const pg_enc2name_tbl)
        .cast::<pg_enc2name>()
        .offset(encoding as isize)
}

#[inline(always)]
unsafe fn pg_wchar_table_at(encoding: c_int) -> *const pg_wchar_tbl {
    (&raw const pg_wchar_table)
        .cast::<pg_wchar_tbl>()
        .offset(encoding as isize)
}

/*
 * We maintain a simple linked list caching the fmgr lookup info for the
 * currently selected conversion functions, as well as any that have been
 * selected previously in the current session.  (We remember previous
 * settings because we must be able to restore a previous setting during
 * transaction rollback, without doing any fresh catalog accesses.)
 *
 * Since we'll never release this data, we just keep it in TopMemoryContext.
 */
#[repr(C)]
struct ConvProcInfo {
    s_encoding: c_int, /* server and client encoding IDs */
    c_encoding: c_int,
    to_server_info: FmgrInfo, /* lookup info for conversion procs */
    to_client_info: FmgrInfo,
}

static mut ConvProcList: *mut List = NIL; /* List of ConvProcInfo */

/*
 * These variables point to the currently active conversion functions,
 * or are NULL when no conversion is needed.
 */
static mut ToServerConvProc: *mut FmgrInfo = null_mut();
static mut ToClientConvProc: *mut FmgrInfo = null_mut();

/*
 * This variable stores the conversion function to convert from UTF-8
 * to the server encoding.  It's NULL if the server encoding *is* UTF-8,
 * or if we lack a conversion function for this.
 */
static mut Utf8ToServerConvProc: *mut FmgrInfo = null_mut();

/*
 * These variables track the currently-selected encodings.
 *
 * Each is &pg_enc2name_tbl[PG_SQL_ASCII], computed at compile time.
 */
static mut ClientEncoding: *const pg_enc2name = (&raw const pg_enc2name_tbl)
    .cast::<pg_enc2name>()
    .wrapping_add(PG_SQL_ASCII as usize);
static mut DatabaseEncoding: *const pg_enc2name = (&raw const pg_enc2name_tbl)
    .cast::<pg_enc2name>()
    .wrapping_add(PG_SQL_ASCII as usize);
static mut MessageEncoding: *const pg_enc2name = (&raw const pg_enc2name_tbl)
    .cast::<pg_enc2name>()
    .wrapping_add(PG_SQL_ASCII as usize);

/*
 * During backend startup we can't set client encoding because we (a)
 * can't look up the conversion functions, and (b) may not know the database
 * encoding yet either.  So SetClientEncoding() just accepts anything and
 * remembers it for InitializeClientEncoding() to apply later.
 */
static mut backend_startup_complete: bool = false;
static mut pending_client_encoding: c_int = PG_SQL_ASCII as c_int;

/* Internal functions */
/*
 * static char *perform_default_encoding_conversion(const char *src,
 *                                                  int len, bool is_client_to_server);
 * static int	cliplen(const char *str, int len, int limit);
 *
 * pg_noreturn
 * static void report_invalid_encoding_int(int encoding, const char *mbstr,
 *                                         int mblen, int len);
 *
 * pg_noreturn
 * static void report_invalid_encoding_db(const char *mbstr, int mblen, int len);
 *
 * Forward declarations have no Rust equivalent; pg_noreturn is the "-> !"
 * of the two functions.
 */

/*
 * Prepare for a future call to SetClientEncoding.  Success should mean
 * that SetClientEncoding is guaranteed to succeed for this encoding request.
 *
 * (But note that success before backend_startup_complete does not guarantee
 * success after ...)
 *
 * Returns 0 if okay, -1 if not (bad encoding or can't support conversion)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrepareClientEncoding(encoding: c_int) -> c_int {
    let current_server_encoding: c_int;
    let mut lc: *mut ListCell;

    if !PG_VALID_FE_ENCODING(encoding) {
        return -1;
    }

    /* Can't do anything during startup, per notes above */
    if !backend_startup_complete {
        return 0;
    }

    current_server_encoding = GetDatabaseEncoding();

    /*
     * Check for cases that require no conversion function.
     */
    if current_server_encoding == encoding
        || current_server_encoding == PG_SQL_ASCII as c_int
        || encoding == PG_SQL_ASCII as c_int
    {
        return 0;
    }

    if IsTransactionState() {
        /*
         * If we're in a live transaction, it's safe to access the catalogs,
         * so look up the functions.  We repeat the lookup even if the info is
         * already cached, so that we can react to changes in the contents of
         * pg_conversion.
         */
        let to_server_proc: Oid;
        let to_client_proc: Oid;
        let convinfo: *mut ConvProcInfo;
        let oldcontext: MemoryContext;

        to_server_proc = FindDefaultConversionProc(encoding, current_server_encoding);
        if !OidIsValid(to_server_proc) {
            return -1;
        }
        to_client_proc = FindDefaultConversionProc(current_server_encoding, encoding);
        if !OidIsValid(to_client_proc) {
            return -1;
        }

        /*
         * Load the fmgr info into TopMemoryContext (could still fail here)
         */
        convinfo =
            MemoryContextAlloc(TopMemoryContext, size_of::<ConvProcInfo>()) as *mut ConvProcInfo;
        (*convinfo).s_encoding = current_server_encoding;
        (*convinfo).c_encoding = encoding;
        fmgr_info_cxt(
            to_server_proc,
            &raw mut (*convinfo).to_server_info,
            TopMemoryContext,
        );
        fmgr_info_cxt(
            to_client_proc,
            &raw mut (*convinfo).to_client_info,
            TopMemoryContext,
        );

        /* Attach new info to head of list */
        oldcontext = MemoryContextSwitchTo(TopMemoryContext);
        ConvProcList = lcons(convinfo as *mut c_void, ConvProcList);
        MemoryContextSwitchTo(oldcontext);

        /*
         * We cannot yet remove any older entry for the same encoding pair,
         * since it could still be in use.  SetClientEncoding will clean up.
         */

        return 0; /* success */
    } else {
        /*
         * If we're not in a live transaction, the only thing we can do is
         * restore a previous setting using the cache.  This covers all
         * transaction-rollback cases.  The only case it might not work for is
         * trying to change client_encoding on the fly by editing
         * postgresql.conf and SIGHUP'ing.  Which would probably be a stupid
         * thing to do anyway.
         */
        foreach!(lc, ConvProcList, {
            let oldinfo: *mut ConvProcInfo = *lfirst(lc) as *mut ConvProcInfo;

            if (*oldinfo).s_encoding == current_server_encoding && (*oldinfo).c_encoding == encoding
            {
                return 0;
            }
        });

        return -1; /* it's not cached, so fail */
    }
}

/*
 * Set the active client encoding and set up the conversion-function pointers.
 * PrepareClientEncoding should have been called previously for this encoding.
 *
 * Returns 0 if okay, -1 if not (bad encoding or can't support conversion)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetClientEncoding(encoding: c_int) -> c_int {
    let current_server_encoding: c_int;
    let mut found: bool;
    let mut lc: *mut ListCell;

    if !PG_VALID_FE_ENCODING(encoding) {
        return -1;
    }

    /* Can't do anything during startup, per notes above */
    if !backend_startup_complete {
        pending_client_encoding = encoding;
        return 0;
    }

    current_server_encoding = GetDatabaseEncoding();

    /*
     * Check for cases that require no conversion function.
     */
    if current_server_encoding == encoding
        || current_server_encoding == PG_SQL_ASCII as c_int
        || encoding == PG_SQL_ASCII as c_int
    {
        ClientEncoding = pg_enc2name_tbl_at(encoding);
        ToServerConvProc = null_mut();
        ToClientConvProc = null_mut();
        return 0;
    }

    /*
     * Search the cache for the entry previously prepared by
     * PrepareClientEncoding; if there isn't one, we lose.  While at it,
     * release any duplicate entries so that repeated Prepare/Set cycles don't
     * leak memory.
     */
    found = false;
    foreach!(lc, ConvProcList, lc__state, {
        let convinfo: *mut ConvProcInfo = *lfirst(lc) as *mut ConvProcInfo;

        if (*convinfo).s_encoding == current_server_encoding && (*convinfo).c_encoding == encoding {
            if !found {
                /* Found newest entry, so set up */
                ClientEncoding = pg_enc2name_tbl_at(encoding);
                ToServerConvProc = &raw mut (*convinfo).to_server_info;
                ToClientConvProc = &raw mut (*convinfo).to_client_info;
                found = true;
            } else {
                /* Duplicate entry, release it */
                ConvProcList = foreach_delete_current!(ConvProcList, lc__state);
                pfree(convinfo as *mut c_void);
            }
        }
    });

    if found {
        return 0; /* success */
    } else {
        return -1; /* it's not cached, so fail */
    }
}

/*
 * Initialize client encoding conversions.
 *		Called from InitPostgres() once during backend startup.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitializeClientEncoding() {
    pg_func!(InitializeClientEncoding);
    let current_server_encoding: c_int;

    Assert!(!backend_startup_complete);
    backend_startup_complete = true;

    if PrepareClientEncoding(pending_client_encoding) < 0
        || SetClientEncoding(pending_client_encoding) < 0
    {
        /*
         * Oops, the requested conversion is not available. We couldn't fail
         * before, but we can now.
         */
        ereport!(
            FATAL,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "conversion between %s and %s is not supported",
                (*pg_enc2name_tbl_at(pending_client_encoding)).name,
                GetDatabaseEncodingName()
            )
        );
    }

    /*
     * Also look up the UTF8-to-server conversion function if needed.  Since
     * the server encoding is fixed within any one backend process, we don't
     * have to do this more than once.
     */
    current_server_encoding = GetDatabaseEncoding();
    if current_server_encoding != PG_UTF8 as c_int
        && current_server_encoding != PG_SQL_ASCII as c_int
    {
        let utf8_to_server_proc: Oid;

        AssertCouldGetRelation();
        utf8_to_server_proc = FindDefaultConversionProc(PG_UTF8 as int32, current_server_encoding);
        /* If there's no such conversion, just leave the pointer as NULL */
        if OidIsValid(utf8_to_server_proc) {
            let finfo: *mut FmgrInfo;

            finfo = MemoryContextAlloc(TopMemoryContext, size_of::<FmgrInfo>()) as *mut FmgrInfo;
            fmgr_info_cxt(utf8_to_server_proc, finfo, TopMemoryContext);
            /* Set Utf8ToServerConvProc only after data is fully valid */
            Utf8ToServerConvProc = finfo;
        }
    }
}

/*
 * returns the current client encoding
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_client_encoding() -> c_int {
    (*ClientEncoding).encoding as c_int
}

/*
 * returns the current client encoding name
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_client_encoding_name() -> *const c_char {
    (*ClientEncoding).name
}

/*
 * Convert src string to another encoding (general case).
 *
 * See the notes about string conversion functions at the top of this file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_do_encoding_conversion(
    src: *mut c_uchar,
    len: c_int,
    src_encoding: c_int,
    dest_encoding: c_int,
) -> *mut c_uchar {
    pg_func!(pg_do_encoding_conversion);
    let mut result: *mut c_uchar;
    let proc_: Oid;

    if len <= 0 {
        return src; /* empty string is always valid */
    }

    if src_encoding == dest_encoding {
        return src; /* no conversion required, assume valid */
    }

    if dest_encoding == PG_SQL_ASCII as c_int {
        return src; /* any string is valid in SQL_ASCII */
    }

    if src_encoding == PG_SQL_ASCII as c_int {
        /* No conversion is possible, but we must validate the result */
        let _ = pg_verify_mbstr(dest_encoding, src as *const c_char, len, false);
        return src;
    }

    if !IsTransactionState() {
        /* shouldn't happen */
        elog!(
            ERROR,
            "cannot perform encoding conversion outside a transaction"
        );
    }

    proc_ = FindDefaultConversionProc(src_encoding, dest_encoding);
    if !OidIsValid(proc_) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "default conversion function for encoding \"%s\" to \"%s\" does not exist",
                pg_encoding_to_char(src_encoding),
                pg_encoding_to_char(dest_encoding)
            )
        );
    }

    /*
     * Allocate space for conversion result, being wary of integer overflow.
     *
     * len * MAX_CONVERSION_GROWTH is typically a vast overestimate of the
     * required space, so it might exceed MaxAllocSize even though the result
     * would actually fit.  We do not want to hand back a result string that
     * exceeds MaxAllocSize, because callers might not cope gracefully --- but
     * if we just allocate more than that, and don't use it, that's fine.
     */
    if len as Size >= (MaxAllocHugeSize / MAX_CONVERSION_GROWTH as Size) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("out of memory"),
            errdetail!(
                "String of %d bytes is too long for encoding conversion.",
                len
            )
        );
    }

    result = MemoryContextAllocHuge(
        CurrentMemoryContext,
        (len as Size)
            .wrapping_mul(MAX_CONVERSION_GROWTH as Size)
            .wrapping_add(1),
    ) as *mut c_uchar;

    let _ = OidFunctionCall6(
        proc_,
        Int32GetDatum(src_encoding),
        Int32GetDatum(dest_encoding),
        CStringGetDatum(src as *mut c_char),
        CStringGetDatum(result as *mut c_char),
        Int32GetDatum(len),
        BoolGetDatum(false),
    );

    /*
     * If the result is large, it's worth repalloc'ing to release any extra
     * space we asked for.  The cutoff here is somewhat arbitrary, but we
     * *must* check when len * MAX_CONVERSION_GROWTH exceeds MaxAllocSize.
     */
    if len > 1000000 {
        let resultlen: Size = strlen(result as *mut c_char);

        if resultlen >= MaxAllocSize {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("out of memory"),
                errdetail!(
                    "String of %d bytes is too long for encoding conversion.",
                    len
                )
            );
        }

        result = repalloc(result as *mut c_void, resultlen + 1) as *mut c_uchar;
    }

    result
}

/*
 * Convert src string to another encoding.
 *
 * This function has a different API than the other conversion functions.
 * The caller should've looked up the conversion function using
 * FindDefaultConversionProc().  Unlike the other functions, the converted
 * result is not palloc'd.  It is written to the caller-supplied buffer
 * instead.
 *
 * src_encoding   - encoding to convert from
 * dest_encoding  - encoding to convert to
 * src, srclen    - input buffer and its length in bytes
 * dest, destlen  - destination buffer and its size in bytes
 *
 * The output is null-terminated.
 *
 * If destlen < srclen * MAX_CONVERSION_INPUT_LENGTH + 1, the converted output
 * wouldn't necessarily fit in the output buffer, and the function will not
 * convert the whole input.
 *
 * TODO: The conversion function interface is not great.  Firstly, it
 * would be nice to pass through the destination buffer size to the
 * conversion function, so that if you pass a shorter destination buffer, it
 * could still continue to fill up the whole buffer.  Currently, we have to
 * assume worst case expansion and stop the conversion short, even if there
 * is in fact space left in the destination buffer.  Secondly, it would be
 * nice to return the number of bytes written to the caller, to avoid a call
 * to strlen().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_do_encoding_conversion_buf(
    proc_: Oid,
    src_encoding: c_int,
    dest_encoding: c_int,
    src: *mut c_uchar,
    mut srclen: c_int,
    dest: *mut c_uchar,
    destlen: c_int,
    noError: bool,
) -> c_int {
    let result: Datum;

    /*
     * If the destination buffer is not large enough to hold the result in the
     * worst case, limit the input size passed to the conversion function.
     *
     * destlen - 1 is computed in int and converted to Size for the division;
     * the quotient, a Size, is converted back to int by the assignment.
     */
    if srclen as Size >= (destlen.wrapping_sub(1) as Size / MAX_CONVERSION_GROWTH as Size) {
        srclen = (destlen.wrapping_sub(1) as Size / MAX_CONVERSION_GROWTH as Size) as c_int;
    }

    result = OidFunctionCall6(
        proc_,
        Int32GetDatum(src_encoding),
        Int32GetDatum(dest_encoding),
        CStringGetDatum(src as *mut c_char),
        CStringGetDatum(dest as *mut c_char),
        Int32GetDatum(srclen),
        BoolGetDatum(noError),
    );
    DatumGetInt32(result)
}

/*
 * Convert string to encoding encoding_name. The source
 * encoding is the DB encoding.
 *
 * BYTEA convert_to(TEXT string, NAME encoding_name)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_convert_to(fcinfo: FunctionCallInfo) -> Datum {
    let string: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let dest_encoding_name: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let src_encoding_name: Datum =
        DirectFunctionCall1(namein, CStringGetDatum((*DatabaseEncoding).name));
    let result: Datum;

    /*
     * pg_convert expects a bytea as its first argument. We're passing it a
     * text argument here, relying on the fact that they are both in fact
     * varlena types, and thus structurally identical.
     */
    result = DirectFunctionCall3(pg_convert, string, src_encoding_name, dest_encoding_name);

    result
}

/*
 * Convert string from encoding encoding_name. The destination
 * encoding is the DB encoding.
 *
 * TEXT convert_from(BYTEA string, NAME encoding_name)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_convert_from(fcinfo: FunctionCallInfo) -> Datum {
    let string: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let src_encoding_name: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let dest_encoding_name: Datum =
        DirectFunctionCall1(namein, CStringGetDatum((*DatabaseEncoding).name));
    let result: Datum;

    result = DirectFunctionCall3(pg_convert, string, src_encoding_name, dest_encoding_name);

    /*
     * pg_convert returns a bytea, which we in turn return as text, relying on
     * the fact that they are both in fact varlena types, and thus
     * structurally identical. Although not all bytea values are valid text,
     * in this case it will be because we've told pg_convert to return one
     * that is valid as text in the current database encoding.
     */
    result
}

/*
 * Convert string between two arbitrary encodings.
 *
 * BYTEA convert(BYTEA string, NAME src_encoding_name, NAME dest_encoding_name)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_convert(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_convert);
    let string: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let src_encoding_name: *mut c_char = NameStr(PG_GETARG_NAME(fcinfo, 1));
    let src_encoding: c_int = pg_char_to_encoding(src_encoding_name);
    let dest_encoding_name: *mut c_char = NameStr(PG_GETARG_NAME(fcinfo, 2));
    let dest_encoding: c_int = pg_char_to_encoding(dest_encoding_name);
    let src_str: *const c_char;
    let dest_str: *mut c_char;
    let retval: *mut bytea;
    let mut len: c_int;

    if src_encoding < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid source encoding name \"%s\"", src_encoding_name)
        );
    }
    if dest_encoding < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "invalid destination encoding name \"%s\"",
                dest_encoding_name
            )
        );
    }

    /* make sure that source string is valid */
    len = VARSIZE_ANY_EXHDR(string) as c_int;
    src_str = VARDATA_ANY(string);
    let _ = pg_verify_mbstr(src_encoding, src_str, len, false);

    /* perform conversion */
    dest_str = pg_do_encoding_conversion(
        src_str as *mut c_char as *mut c_uchar,
        len,
        src_encoding,
        dest_encoding,
    ) as *mut c_char;

    /* return source string if no conversion happened */
    if core::ptr::eq(dest_str, src_str) {
        return PointerGetDatum(string);
    }

    /*
     * build bytea data type structure.
     */
    len = strlen(dest_str) as c_int;
    retval = palloc(len.wrapping_add(VARHDRSZ) as Size) as *mut bytea;
    SET_VARSIZE(retval, len.wrapping_add(VARHDRSZ) as Size);
    memcpy(
        VARDATA(retval) as *mut c_void,
        dest_str as *const c_void,
        len as usize,
    );
    pfree(dest_str as *mut c_void);

    /* free memory if allocated by the toaster */
    PG_FREE_IF_COPY(fcinfo, string, 0);

    PointerGetDatum(retval)
}

/*
 * get the length of the string considered as text in the specified
 * encoding. Raises an error if the data is not valid in that
 * encoding.
 *
 * INT4 length (BYTEA string, NAME src_encoding_name)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn length_in_encoding(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(length_in_encoding);
    let string: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let src_encoding_name: *mut c_char = NameStr(PG_GETARG_NAME(fcinfo, 1));
    let src_encoding: c_int = pg_char_to_encoding(src_encoding_name);
    let src_str: *const c_char;
    let len: c_int;
    let retval: c_int;

    if src_encoding < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid encoding name \"%s\"", src_encoding_name)
        );
    }

    len = VARSIZE_ANY_EXHDR(string) as c_int;
    src_str = VARDATA_ANY(string);

    retval = pg_verify_mbstr_len(src_encoding, src_str, len, false);

    Int32GetDatum(retval)
}

/*
 * Get maximum multibyte character length in the specified encoding.
 *
 * Note encoding is specified numerically, not by name as above.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_encoding_max_length_sql(fcinfo: FunctionCallInfo) -> Datum {
    let encoding: c_int = PG_GETARG_INT32(fcinfo, 0);

    if PG_VALID_ENCODING(encoding) {
        return Int32GetDatum((*pg_wchar_table_at(encoding)).maxmblen);
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

/*
 * Convert client encoding to server encoding.
 *
 * See the notes about string conversion functions at the top of this file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_client_to_server(s: *const c_char, len: c_int) -> *mut c_char {
    pg_any_to_server(s, len, (*ClientEncoding).encoding as c_int)
}

/*
 * Convert any encoding to server encoding.
 *
 * See the notes about string conversion functions at the top of this file.
 *
 * Unlike the other string conversion functions, this will apply validation
 * even if encoding == DatabaseEncoding->encoding.  This is because this is
 * used to process data coming in from outside the database, and we never
 * want to just assume validity.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_any_to_server(
    s: *const c_char,
    len: c_int,
    encoding: c_int,
) -> *mut c_char {
    pg_func!(pg_any_to_server);
    if len <= 0 {
        return s as *mut c_char; /* empty string is always valid */
    }

    /* int compared with the enum's unsigned int: converted to unsigned */
    if encoding as pg_enc == (*DatabaseEncoding).encoding || encoding == PG_SQL_ASCII as c_int {
        /*
         * No conversion is needed, but we must still validate the data.
         */
        let _ = pg_verify_mbstr((*DatabaseEncoding).encoding as c_int, s, len, false);
        return s as *mut c_char;
    }

    if (*DatabaseEncoding).encoding == PG_SQL_ASCII {
        /*
         * No conversion is possible, but we must still validate the data,
         * because the client-side code might have done string escaping using
         * the selected client_encoding.  If the client encoding is ASCII-safe
         * then we just do a straight validation under that encoding.  For an
         * ASCII-unsafe encoding we have a problem: we dare not pass such data
         * to the parser but we have no way to convert it.  We compromise by
         * rejecting the data if it contains any non-ASCII characters.
         */
        if PG_VALID_BE_ENCODING(encoding) {
            let _ = pg_verify_mbstr(encoding, s, len, false);
        } else {
            let mut i: c_int;

            i = 0;
            while i < len {
                if *s.offset(i as isize) == b'\0' as c_char
                    || IS_HIGHBIT_SET(*s.offset(i as isize)) != 0
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_CHARACTER_NOT_IN_REPERTOIRE),
                        errmsg!(
                            "invalid byte value for encoding \"%s\": 0x%02x",
                            (*pg_enc2name_tbl_at(PG_SQL_ASCII as c_int)).name,
                            *s.offset(i as isize) as c_uchar as c_uint
                        )
                    );
                }
                i += 1;
            }
        }
        return s as *mut c_char;
    }

    /* Fast path if we can use cached conversion function */
    if encoding as pg_enc == (*ClientEncoding).encoding {
        return perform_default_encoding_conversion(s, len, true);
    }

    /* General case ... will not work outside transactions */
    pg_do_encoding_conversion(
        s as *mut c_char as *mut c_uchar,
        len,
        encoding,
        (*DatabaseEncoding).encoding as c_int,
    ) as *mut c_char
}

/*
 * Convert server encoding to client encoding.
 *
 * See the notes about string conversion functions at the top of this file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_server_to_client(s: *const c_char, len: c_int) -> *mut c_char {
    pg_server_to_any(s, len, (*ClientEncoding).encoding as c_int)
}

/*
 * Convert server encoding to any encoding.
 *
 * See the notes about string conversion functions at the top of this file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_server_to_any(
    s: *const c_char,
    len: c_int,
    encoding: c_int,
) -> *mut c_char {
    if len <= 0 {
        return s as *mut c_char; /* empty string is always valid */
    }

    /* int compared with the enum's unsigned int: converted to unsigned */
    if encoding as pg_enc == (*DatabaseEncoding).encoding || encoding == PG_SQL_ASCII as c_int {
        return s as *mut c_char; /* assume data is valid */
    }

    if (*DatabaseEncoding).encoding == PG_SQL_ASCII {
        /* No conversion is possible, but we must validate the result */
        let _ = pg_verify_mbstr(encoding, s, len, false);
        return s as *mut c_char;
    }

    /* Fast path if we can use cached conversion function */
    if encoding as pg_enc == (*ClientEncoding).encoding {
        return perform_default_encoding_conversion(s, len, false);
    }

    /* General case ... will not work outside transactions */
    pg_do_encoding_conversion(
        s as *mut c_char as *mut c_uchar,
        len,
        (*DatabaseEncoding).encoding as c_int,
        encoding,
    ) as *mut c_char
}

/*
 *	Perform default encoding conversion using cached FmgrInfo. Since
 *	this function does not access database at all, it is safe to call
 *	outside transactions.  If the conversion has not been set up by
 *	SetClientEncoding(), no conversion is performed.
 */
unsafe fn perform_default_encoding_conversion(
    src: *const c_char,
    len: c_int,
    is_client_to_server: bool,
) -> *mut c_char {
    pg_func!(perform_default_encoding_conversion);
    let mut result: *mut c_char;
    let src_encoding: c_int;
    let dest_encoding: c_int;
    let flinfo: *mut FmgrInfo;

    if is_client_to_server {
        src_encoding = (*ClientEncoding).encoding as c_int;
        dest_encoding = (*DatabaseEncoding).encoding as c_int;
        flinfo = ToServerConvProc;
    } else {
        src_encoding = (*DatabaseEncoding).encoding as c_int;
        dest_encoding = (*ClientEncoding).encoding as c_int;
        flinfo = ToClientConvProc;
    }

    if flinfo.is_null() {
        return src as *mut c_char;
    }

    /*
     * Allocate space for conversion result, being wary of integer overflow.
     * See comments in pg_do_encoding_conversion.
     */
    if len as Size >= (MaxAllocHugeSize / MAX_CONVERSION_GROWTH as Size) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("out of memory"),
            errdetail!(
                "String of %d bytes is too long for encoding conversion.",
                len
            )
        );
    }

    result = MemoryContextAllocHuge(
        CurrentMemoryContext,
        (len as Size)
            .wrapping_mul(MAX_CONVERSION_GROWTH as Size)
            .wrapping_add(1),
    ) as *mut c_char;

    FunctionCall6(
        flinfo,
        Int32GetDatum(src_encoding),
        Int32GetDatum(dest_encoding),
        CStringGetDatum(src),
        CStringGetDatum(result),
        Int32GetDatum(len),
        BoolGetDatum(false),
    );

    /*
     * Release extra space if there might be a lot --- see comments in
     * pg_do_encoding_conversion.
     */
    if len > 1000000 {
        let resultlen: Size = strlen(result);

        if resultlen >= MaxAllocSize {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("out of memory"),
                errdetail!(
                    "String of %d bytes is too long for encoding conversion.",
                    len
                )
            );
        }

        result = repalloc(result as *mut c_void, resultlen + 1) as *mut c_char;
    }

    result
}

/*
 * Convert a single Unicode code point into a string in the server encoding.
 *
 * The code point given by "c" is converted and stored at *s, which must
 * have at least MAX_UNICODE_EQUIVALENT_STRING+1 bytes available.
 * The output will have a trailing '\0'.  Throws error if the conversion
 * cannot be performed.
 *
 * Note that this relies on having previously looked up any required
 * conversion function.  That's partly for speed but mostly because the parser
 * may call this outside any transaction, or in an aborted transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_unicode_to_server(c: char32_t, s: *mut c_uchar) {
    pg_func!(pg_unicode_to_server);
    /* uninitialized in the C */
    let mut c_as_utf8: [c_uchar; MAX_MULTIBYTE_CHAR_LEN as usize + 1] =
        [0; MAX_MULTIBYTE_CHAR_LEN as usize + 1];
    let c_as_utf8_len: c_int;
    let server_encoding: c_int;

    /*
     * Complain if invalid Unicode code point.  The choice of errcode here is
     * debatable, but really our caller should have checked this anyway.
     */
    if !is_valid_unicode_codepoint(c) {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("invalid Unicode code point")
        );
    }

    /* Otherwise, if it's in ASCII range, conversion is trivial */
    if c <= 0x7F {
        *s.add(0) = c as c_uchar;
        *s.add(1) = b'\0';
        return;
    }

    /* If the server encoding is UTF-8, we just need to reformat the code */
    server_encoding = GetDatabaseEncoding();
    if server_encoding == PG_UTF8 as c_int {
        unicode_to_utf8(c, s);
        *s.offset(pg_utf_mblen(s) as isize) = b'\0';
        return;
    }

    /* For all other cases, we must have a conversion function available */
    if Utf8ToServerConvProc.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "conversion between %s and %s is not supported",
                (*pg_enc2name_tbl_at(PG_UTF8 as c_int)).name,
                GetDatabaseEncodingName()
            )
        );
    }

    /* Construct UTF-8 source string */
    unicode_to_utf8(c, c_as_utf8.as_mut_ptr());
    c_as_utf8_len = pg_utf_mblen(c_as_utf8.as_ptr());
    *c_as_utf8.as_mut_ptr().offset(c_as_utf8_len as isize) = b'\0';

    /* Convert, or throw error if we can't */
    FunctionCall6(
        Utf8ToServerConvProc,
        Int32GetDatum(PG_UTF8 as int32),
        Int32GetDatum(server_encoding),
        CStringGetDatum(c_as_utf8.as_ptr() as *const c_char),
        CStringGetDatum(s as *const c_char),
        Int32GetDatum(c_as_utf8_len),
        BoolGetDatum(false),
    );
}

/*
 * Convert a single Unicode code point into a string in the server encoding.
 *
 * Same as pg_unicode_to_server(), except that we don't throw errors,
 * but simply return false on conversion failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_unicode_to_server_noerror(c: char32_t, s: *mut c_uchar) -> bool {
    /* uninitialized in the C */
    let mut c_as_utf8: [c_uchar; MAX_MULTIBYTE_CHAR_LEN as usize + 1] =
        [0; MAX_MULTIBYTE_CHAR_LEN as usize + 1];
    let c_as_utf8_len: c_int;
    let converted_len: c_int;
    let server_encoding: c_int;

    /* Fail if invalid Unicode code point */
    if !is_valid_unicode_codepoint(c) {
        return false;
    }

    /* Otherwise, if it's in ASCII range, conversion is trivial */
    if c <= 0x7F {
        *s.add(0) = c as c_uchar;
        *s.add(1) = b'\0';
        return true;
    }

    /* If the server encoding is UTF-8, we just need to reformat the code */
    server_encoding = GetDatabaseEncoding();
    if server_encoding == PG_UTF8 as c_int {
        unicode_to_utf8(c, s);
        *s.offset(pg_utf_mblen(s) as isize) = b'\0';
        return true;
    }

    /* For all other cases, we must have a conversion function available */
    if Utf8ToServerConvProc.is_null() {
        return false;
    }

    /* Construct UTF-8 source string */
    unicode_to_utf8(c, c_as_utf8.as_mut_ptr());
    c_as_utf8_len = pg_utf_mblen(c_as_utf8.as_ptr());
    *c_as_utf8.as_mut_ptr().offset(c_as_utf8_len as isize) = b'\0';

    /* Convert, but without throwing error if we can't */
    converted_len = DatumGetInt32(FunctionCall6(
        Utf8ToServerConvProc,
        Int32GetDatum(PG_UTF8 as int32),
        Int32GetDatum(server_encoding),
        CStringGetDatum(c_as_utf8.as_ptr() as *const c_char),
        CStringGetDatum(s as *const c_char),
        Int32GetDatum(c_as_utf8_len),
        BoolGetDatum(true),
    ));

    /* Conversion was successful iff it consumed the whole input */
    converted_len == c_as_utf8_len
}

/* convert a multibyte string to a wchar */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mb2wchar(from: *const c_char, to: *mut pg_wchar) -> c_int {
    (*pg_wchar_table_at((*DatabaseEncoding).encoding as c_int))
        .mb2wchar_with_len
        .unwrap_unchecked()(from as *const c_uchar, to, strlen(from) as c_int)
}

/* convert a multibyte string to a wchar with a limited length */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mb2wchar_with_len(
    from: *const c_char,
    to: *mut pg_wchar,
    len: c_int,
) -> c_int {
    (*pg_wchar_table_at((*DatabaseEncoding).encoding as c_int))
        .mb2wchar_with_len
        .unwrap_unchecked()(from as *const c_uchar, to, len)
}

/* same, with any encoding */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_encoding_mb2wchar_with_len(
    encoding: c_int,
    from: *const c_char,
    to: *mut pg_wchar,
    len: c_int,
) -> c_int {
    (*pg_wchar_table_at(encoding))
        .mb2wchar_with_len
        .unwrap_unchecked()(from as *const c_uchar, to, len)
}

/* convert a wchar string to a multibyte */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_wchar2mb(from: *const pg_wchar, to: *mut c_char) -> c_int {
    (*pg_wchar_table_at((*DatabaseEncoding).encoding as c_int))
        .wchar2mb_with_len
        .unwrap_unchecked()(from, to as *mut c_uchar, pg_wchar_strlen(from) as c_int)
}

/* convert a wchar string to a multibyte with a limited length */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_wchar2mb_with_len(
    from: *const pg_wchar,
    to: *mut c_char,
    len: c_int,
) -> c_int {
    (*pg_wchar_table_at((*DatabaseEncoding).encoding as c_int))
        .wchar2mb_with_len
        .unwrap_unchecked()(from, to as *mut c_uchar, len)
}

/* same, with any encoding */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_encoding_wchar2mb_with_len(
    encoding: c_int,
    from: *const pg_wchar,
    to: *mut c_char,
    len: c_int,
) -> c_int {
    (*pg_wchar_table_at(encoding))
        .wchar2mb_with_len
        .unwrap_unchecked()(from, to as *mut c_uchar, len)
}

/*
 * Returns the byte length of a multibyte character sequence in a
 * null-terminated string.  Raises an illegal byte sequence error if the
 * sequence would hit a null terminator.
 *
 * The caller is expected to have checked for a terminator at *mbstr == 0
 * before calling, but some callers want 1 in that case, so this function
 * continues that tradition.
 *
 * This must only be used for strings that have a null-terminator to enable
 * bounds detection.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mblen_cstr(mbstr: *const c_char) -> c_int {
    let length: c_int = (*pg_wchar_table_at((*DatabaseEncoding).encoding as c_int))
        .mblen
        .unwrap_unchecked()(mbstr as *const c_uchar);

    /*
     * The .mblen functions return 1 when given a pointer to a terminator.
     * Some callers depend on that, so we tolerate it for now.  Well-behaved
     * callers check the leading byte for a terminator *before* calling.
     */
    let mut i: c_int = 1;
    while i < length {
        if unlikely(*mbstr.offset(i as isize) == 0) {
            report_invalid_encoding_db(mbstr, length, i);
        }
        i += 1;
    }

    /*
     * String should be NUL-terminated, but checking that would make typical
     * callers O(N^2), tripling Valgrind check-world time.  Unless
     * VALGRIND_EXPENSIVE, check 1 byte after each actual character.  (If we
     * found a character, not a terminator, the next byte must be a terminator
     * or the start of the next character.)  If the caller iterates the whole
     * string, the last call will diagnose a missing terminator.
     */
    if *mbstr != b'\0' as c_char {
        /* #ifdef VALGRIND_EXPENSIVE */
        #[cfg(VALGRIND_EXPENSIVE)]
        VALGRIND_CHECK_MEM_IS_DEFINED(mbstr, strlen(mbstr));
        /* #else */
        #[cfg(not(VALGRIND_EXPENSIVE))]
        VALGRIND_CHECK_MEM_IS_DEFINED(mbstr.wrapping_offset(length as isize), 1);
        /* #endif */
    }

    length
}

/*
 * Returns the byte length of a multibyte character sequence bounded by a range
 * [mbstr, end) of at least one byte in size.  Raises an illegal byte sequence
 * error if the sequence would exceed the range.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mblen_range(mbstr: *const c_char, end: *const c_char) -> c_int {
    let length: c_int = (*pg_wchar_table_at((*DatabaseEncoding).encoding as c_int))
        .mblen
        .unwrap_unchecked()(mbstr as *const c_uchar);

    Assert!(end > mbstr);

    if unlikely(mbstr.wrapping_offset(length as isize) > end) {
        /* the ptrdiff_t difference is converted to int, the parameter's type */
        report_invalid_encoding_db(mbstr, length, end.offset_from(mbstr) as c_int);
    }

    /* #ifdef VALGRIND_EXPENSIVE */
    #[cfg(VALGRIND_EXPENSIVE)]
    VALGRIND_CHECK_MEM_IS_DEFINED(mbstr, end.offset_from(mbstr) as Size);
    /* #else */
    #[cfg(not(VALGRIND_EXPENSIVE))]
    VALGRIND_CHECK_MEM_IS_DEFINED(mbstr, length as Size);
    /* #endif */

    length
}

/*
 * Returns the byte length of a multibyte character sequence bounded by a range
 * extending for 'limit' bytes, which must be at least one.  Raises an illegal
 * byte sequence error if the sequence would exceed the range.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mblen_with_len(mbstr: *const c_char, limit: c_int) -> c_int {
    let length: c_int = (*pg_wchar_table_at((*DatabaseEncoding).encoding as c_int))
        .mblen
        .unwrap_unchecked()(mbstr as *const c_uchar);

    Assert!(limit >= 1);

    if unlikely(length > limit) {
        report_invalid_encoding_db(mbstr, length, limit);
    }

    /* #ifdef VALGRIND_EXPENSIVE */
    #[cfg(VALGRIND_EXPENSIVE)]
    VALGRIND_CHECK_MEM_IS_DEFINED(mbstr, limit as Size);
    /* #else */
    #[cfg(not(VALGRIND_EXPENSIVE))]
    VALGRIND_CHECK_MEM_IS_DEFINED(mbstr, length as Size);
    /* #endif */

    length
}

/*
 * Returns the length of a multibyte character sequence, without any
 * validation of bounds.
 *
 * PLEASE NOTE:  This function can only be used safely if the caller has
 * already verified the input string, since otherwise there is a risk of
 * overrunning the buffer if the string is invalid.  A prior call to a
 * pg_mbstrlen* function suffices.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mblen_unbounded(mbstr: *const c_char) -> c_int {
    let length: c_int = (*pg_wchar_table_at((*DatabaseEncoding).encoding as c_int))
        .mblen
        .unwrap_unchecked()(mbstr as *const c_uchar);

    VALGRIND_CHECK_MEM_IS_DEFINED(mbstr, length as Size);

    length
}

/*
 * Historical name for pg_mblen_unbounded().  Should not be used and will be
 * removed in a later version.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mblen(mbstr: *const c_char) -> c_int {
    pg_mblen_unbounded(mbstr)
}

/* returns the display length of a multibyte character */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_dsplen(mbstr: *const c_char) -> c_int {
    (*pg_wchar_table_at((*DatabaseEncoding).encoding as c_int))
        .dsplen
        .unwrap_unchecked()(mbstr as *const c_uchar)
}

/* returns the length (counted in wchars) of a multibyte string */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mbstrlen(mut mbstr: *const c_char) -> c_int {
    let mut len: c_int = 0;

    /* optimization for single byte encoding */
    if pg_database_encoding_max_length() == 1 {
        return strlen(mbstr) as c_int;
    }

    while *mbstr != 0 {
        /*
         * PERF: 19.0 calls pg_mblen_cstr() for every character.  For a byte
         * below 0x80 (and not NUL, tested above) every encoding's mblen
         * gives 1 (pg_wchar.rs, pg_ascii_nonzero_prefix_len), so
         * pg_mblen_cstr() returns 1 without looking further: step over such
         * bytes directly.  The string's length is not known, so this goes a
         * byte at a time and never reads past the terminator.
         */
        if (*mbstr as u8) < 0x80 {
            mbstr = mbstr.add(1);
            len += 1;
            continue;
        }
        mbstr = mbstr.offset(pg_mblen_cstr(mbstr) as isize);
        len += 1;
    }
    len
}

/*
 * returns the length (counted in wchars) of a multibyte string
 * (stops at the first of "limit" or a NUL)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mbstrlen_with_len(mut mbstr: *const c_char, mut limit: c_int) -> c_int {
    let mut len: c_int = 0;

    /* optimization for single byte encoding */
    if pg_database_encoding_max_length() == 1 {
        return limit;
    }

    while limit > 0 && *mbstr != 0 {
        /*
         * PERF: 19.0 calls pg_mblen_with_len() for every character.  A run
         * of bytes in 0x01..0x7F is a run of one-byte characters in every
         * encoding (pg_wchar.rs, pg_ascii_nonzero_prefix_len), each of
         * which the loop would count with no error (1 <= limit); the run
         * stops before a NUL, where the loop stops too.  So count the whole
         * run at once, then go on with the loop as it was.
         */
        if (*mbstr as u8) < 0x80 {
            let n: c_int = pg_ascii_nonzero_prefix_len(mbstr, limit as usize) as c_int;

            limit -= n;
            mbstr = mbstr.offset(n as isize);
            len += n;
            continue;
        }

        let l: c_int = pg_mblen_with_len(mbstr, limit);

        limit -= l;
        mbstr = mbstr.offset(l as isize);
        len += 1;
    }
    len
}

/*
 * returns the byte length of a multibyte string
 * (not necessarily NULL terminated)
 * that is no longer than limit.
 * this function does not break multibyte character boundary.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mbcliplen(mbstr: *const c_char, len: c_int, limit: c_int) -> c_int {
    pg_encoding_mbcliplen((*DatabaseEncoding).encoding as c_int, mbstr, len, limit)
}

/*
 * pg_mbcliplen with specified encoding; string must be valid in encoding
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_encoding_mbcliplen(
    encoding: c_int,
    mut mbstr: *const c_char,
    mut len: c_int,
    limit: c_int,
) -> c_int {
    let mblen_fn: mblen_converter;
    let mut clen: c_int = 0;
    let mut l: c_int;

    /* optimization for single byte encoding */
    if pg_encoding_max_length(encoding) == 1 {
        return cliplen(mbstr, len, limit);
    }

    mblen_fn = (*pg_wchar_table_at(encoding)).mblen;

    while len > 0 && *mbstr != 0 {
        /*
         * PERF: 19.0 calls mblen_fn for every character.  A run of n bytes
         * in 0x01..0x7F is n one-byte characters in every encoding
         * (pg_wchar.rs, pg_ascii_nonzero_prefix_len).  Taking them one at a
         * time, the loop below adds 1 to clen per byte and stops once clen
         * would pass limit or reaches it, i.e. it takes min(n, limit - clen)
         * bytes (none when limit <= clen) and breaks unless it took all n
         * with clen still below limit.  That is done here in one step.
         */
        if (*mbstr as u8) < 0x80 {
            let n: c_int = pg_ascii_nonzero_prefix_len(mbstr, len as usize) as c_int;
            let room: i64 = limit as i64 - clen as i64;

            if room <= n as i64 {
                if room > 0 {
                    clen += room as c_int;
                }
                break;
            }
            clen += n;
            len -= n;
            mbstr = mbstr.offset(n as isize);
            continue;
        }

        l = mblen_fn.unwrap_unchecked()(mbstr as *const c_uchar);
        if clen.wrapping_add(l) > limit {
            break;
        }
        clen = clen.wrapping_add(l);
        if clen == limit {
            break;
        }
        len = len.wrapping_sub(l);
        mbstr = mbstr.offset(l as isize);
    }
    clen
}

/*
 * Similar to pg_mbcliplen except the limit parameter specifies the
 * character length, not the byte length.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mbcharcliplen(
    mut mbstr: *const c_char,
    mut len: c_int,
    limit: c_int,
) -> c_int {
    let mut clen: c_int = 0;
    let mut nch: c_int = 0;
    let mut l: c_int;

    /* optimization for single byte encoding */
    if pg_database_encoding_max_length() == 1 {
        return cliplen(mbstr, len, limit);
    }

    while len > 0 && *mbstr != 0 {
        /*
         * PERF: 19.0 calls pg_mblen_with_len() for every character.  A run
         * of n bytes in 0x01..0x7F is n one-byte characters in every
         * encoding (pg_wchar.rs, pg_ascii_nonzero_prefix_len), none of
         * which can raise an error.  One at a time, the loop below would
         * take them while nch stays within limit: all n if nch + n <=
         * limit, else limit - nch of them (none if that is negative) and
         * then break.  That is done here in one step.
         */
        if (*mbstr as u8) < 0x80 {
            let n: c_int = pg_ascii_nonzero_prefix_len(mbstr, len as usize) as c_int;
            let room: i64 = limit as i64 - nch as i64;

            if (n as i64) > room {
                if room > 0 {
                    clen += room as c_int;
                }
                break;
            }
            nch += n;
            clen += n;
            len -= n;
            mbstr = mbstr.offset(n as isize);
            continue;
        }

        l = pg_mblen_with_len(mbstr, len);
        nch += 1;
        if nch > limit {
            break;
        }
        clen += l;
        len -= l;
        mbstr = mbstr.offset(l as isize);
    }
    clen
}

/* mbcliplen for any single-byte encoding */
unsafe fn cliplen(str: *const c_char, mut len: c_int, limit: c_int) -> c_int {
    let mut l: c_int = 0;

    len = Min(len, limit);
    while l < len && *str.offset(l as isize) != 0 {
        l += 1;
    }
    l
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetDatabaseEncoding(encoding: c_int) {
    pg_func!(SetDatabaseEncoding);
    if !PG_VALID_BE_ENCODING(encoding) {
        elog!(ERROR, "invalid database encoding: %d", encoding);
    }

    DatabaseEncoding = pg_enc2name_tbl_at(encoding);
    /* the int is converted to the enum's unsigned int for the comparison */
    Assert!((*DatabaseEncoding).encoding == encoding as pg_enc);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetMessageEncoding(encoding: c_int) {
    /* Some calls happen before we can elog()! */
    Assert!(PG_VALID_ENCODING(encoding));

    MessageEncoding = pg_enc2name_tbl_at(encoding);
    /* the int is converted to the enum's unsigned int for the comparison */
    Assert!((*MessageEncoding).encoding == encoding as pg_enc);
}

/* #ifdef ENABLE_NLS */
/*
 * Make one bind_textdomain_codeset() call, translating a pg_enc to a gettext
 * codeset.  Can fail for gettext-internal causes like out-of-memory.
 */
#[cfg(ENABLE_NLS)]
unsafe fn raw_pg_bind_textdomain_codeset(domainname: *const c_char, encoding: c_int) -> bool {
    pg_func!(raw_pg_bind_textdomain_codeset);
    let elog_ok: bool = !CurrentMemoryContext.is_null();

    if !PG_VALID_ENCODING(encoding)
        || (*(&raw const pg_enc2gettext_tbl)
            .cast::<*const c_char>()
            .offset(encoding as isize))
        .is_null()
    {
        return false;
    }

    if !bind_textdomain_codeset(
        domainname,
        *(&raw const pg_enc2gettext_tbl)
            .cast::<*const c_char>()
            .offset(encoding as isize),
    )
    .is_null()
    {
        return true;
    }

    if elog_ok {
        elog!(LOG, "bind_textdomain_codeset failed");
    } else {
        write_stderr(c"bind_textdomain_codeset failed".as_ptr());
    }

    false
}

/*
 * Bind a gettext message domain to the codeset corresponding to the database
 * encoding.  For SQL_ASCII, instead bind to the codeset implied by LC_CTYPE.
 * Return the MessageEncoding implied by the new settings.
 *
 * On most platforms, gettext defaults to the codeset implied by LC_CTYPE.
 * When that matches the database encoding, we don't need to do anything.  In
 * CREATE DATABASE, we enforce or trust that the locale's codeset matches the
 * database encoding, except for the C locale.  (On Windows, we also permit a
 * discrepancy under the UTF8 encoding.)  For the C locale, explicitly bind
 * gettext to the right codeset.
 *
 * On Windows, gettext defaults to the Windows ANSI code page.  This is a
 * convenient departure for software that passes the strings to Windows ANSI
 * APIs, but we don't do that.  Compel gettext to use database encoding or,
 * failing that, the LC_CTYPE encoding as it would on other platforms.
 *
 * This function is called before elog() and palloc() are usable.
 */
#[cfg(ENABLE_NLS)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_bind_textdomain_codeset(domainname: *const c_char) -> c_int {
    let elog_ok: bool = !CurrentMemoryContext.is_null();
    let encoding: c_int = GetDatabaseEncoding();
    let mut new_msgenc: c_int;

    /*
     * #ifndef WIN32 the if below is the body of
     * if (pg_strcasecmp(ctype, "C") == 0 || pg_strcasecmp(ctype, "POSIX") == 0);
     * on Windows it stands alone.
     */
    #[cfg(not(windows))]
    let ctype: *const c_char = setlocale(LC_CTYPE as c_int, core::ptr::null());
    #[cfg(not(windows))]
    let ctype_is_c: bool =
        pg_strcasecmp(ctype, c"C".as_ptr()) == 0 || pg_strcasecmp(ctype, c"POSIX".as_ptr()) == 0;
    #[cfg(windows)]
    let ctype_is_c: bool = true;

    if ctype_is_c {
        if encoding != PG_SQL_ASCII as c_int && raw_pg_bind_textdomain_codeset(domainname, encoding)
        {
            return encoding;
        }
    }

    new_msgenc = pg_get_encoding_from_locale(core::ptr::null(), elog_ok);
    if new_msgenc < 0 {
        new_msgenc = PG_SQL_ASCII as c_int;
    }

    /* #ifdef WIN32 */
    #[cfg(windows)]
    if !raw_pg_bind_textdomain_codeset(domainname, new_msgenc) {
        /* On failure, the old message encoding remains valid. */
        return GetMessageEncoding();
    }
    /* #endif */

    new_msgenc
}
/* #endif (ENABLE_NLS) */

/*
 * The database encoding, also called the server encoding, represents the
 * encoding of data stored in text-like data types.  Affected types include
 * cstring, text, varchar, name, xml, and json.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetDatabaseEncoding() -> c_int {
    (*DatabaseEncoding).encoding as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetDatabaseEncodingName() -> *const c_char {
    (*DatabaseEncoding).name
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getdatabaseencoding(_fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall1(namein, CStringGetDatum((*DatabaseEncoding).name))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_client_encoding(_fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall1(namein, CStringGetDatum((*ClientEncoding).name))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn PG_char_to_encoding(fcinfo: FunctionCallInfo) -> Datum {
    let s: Name = PG_GETARG_NAME(fcinfo, 0);

    Int32GetDatum(pg_char_to_encoding(NameStr(s)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn PG_encoding_to_char(fcinfo: FunctionCallInfo) -> Datum {
    let encoding: int32 = PG_GETARG_INT32(fcinfo, 0);
    let encoding_name: *const c_char = pg_encoding_to_char(encoding);

    DirectFunctionCall1(namein, CStringGetDatum(encoding_name))
}

/*
 * gettext() returns messages in this encoding.  This often matches the
 * database encoding, but it differs for SQL_ASCII databases, for processes
 * not attached to a database.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetMessageEncoding() -> c_int {
    (*MessageEncoding).encoding as c_int
}

/*
 * Generic character incrementer function.
 *
 * Not knowing anything about the properties of the encoding in use, we just
 * keep incrementing the last byte until we get a validly-encoded result,
 * or we run out of values to try.  We don't bother to try incrementing
 * higher-order bytes, so there's no growth in runtime for wider characters.
 * (If we did try to do that, we'd need to consider the likelihood that 255
 * is not a valid final byte in the encoding.)
 *
 * The C ABI: the function is handed out as an mbcharacter_incrementer.
 */
unsafe extern "C" fn pg_generic_charinc(charptr: *mut c_uchar, len: c_int) -> bool {
    let lastbyte: *mut c_uchar = charptr.wrapping_offset(len as isize).wrapping_offset(-1);
    let mbverify: mbchar_verifier;

    /* We can just invoke the character verifier directly. */
    mbverify = (*pg_wchar_table_at(GetDatabaseEncoding())).mbverifychar;

    while (*lastbyte as c_int) < (255 as c_uchar) as c_int {
        *lastbyte += 1;
        if mbverify.unwrap_unchecked()(charptr, len) == len {
            return true;
        }
    }

    false
}

/*
 * UTF-8 character incrementer function.
 *
 * For a one-byte character less than 0x7F, we just increment the byte.
 *
 * For a multibyte character, every byte but the first must fall between 0x80
 * and 0xBF; and the first byte must be between 0xC0 and 0xF4.  We increment
 * the last byte that's not already at its maximum value.  If we can't find a
 * byte that's less than the maximum allowable value, we simply fail.  We also
 * need some special-case logic to skip regions used for surrogate pair
 * handling, as those should not occur in valid UTF-8.
 *
 * Note that we don't reset lower-order bytes back to their minimums, since
 * we can't afford to make an exhaustive search (see make_greater_string).
 *
 * The C ABI: the function is handed out as an mbcharacter_incrementer.
 */
unsafe extern "C" fn pg_utf8_increment(charptr: *mut c_uchar, length: c_int) -> bool {
    let mut a: c_uchar;
    let limit: c_uchar;

    /*
     * The C is a switch in which case 4 falls through to case 3, case 3 to
     * case 2 and case 2 to case 1; each case leaves the switch with "break"
     * once it has incremented a byte.  Here the default case comes first,
     * and each case runs when length is that value or a larger one that has
     * fallen through to it; break 'switch is the C's break.
     */
    match length {
        1..=4 => {}
        _ => {
            /* reject lengths 5 and 6 for now */
            return false;
        }
    }
    'switch: {
        /* case 4: */
        if length >= 4 {
            a = *charptr.add(3);
            if (a as c_int) < 0xBF {
                *charptr.add(3) += 1;
                break 'switch;
            }
            /* pg_fallthrough */
        }
        /* case 3: */
        if length >= 3 {
            a = *charptr.add(2);
            if (a as c_int) < 0xBF {
                *charptr.add(2) += 1;
                break 'switch;
            }
            /* pg_fallthrough */
        }
        /* case 2: */
        if length >= 2 {
            a = *charptr.add(1);
            match *charptr {
                0xED => {
                    limit = 0x9F;
                }
                0xF4 => {
                    limit = 0x8F;
                }
                _ => {
                    limit = 0xBF;
                }
            }
            if (a as c_int) < (limit as c_int) {
                *charptr.add(1) += 1;
                break 'switch;
            }
            /* pg_fallthrough */
        }
        /* case 1: */
        a = *charptr;
        if a == 0x7F || a == 0xDF || a == 0xEF || a == 0xF4 {
            return false;
        }
        /* an unsigned char; 0xFF wraps to 0, as in C */
        *charptr.add(0) = (*charptr.add(0)).wrapping_add(1);
    }

    true
}

/*
 * EUC-JP character incrementer function.
 *
 * If the sequence starts with SS2 (0x8e), it must be a two-byte sequence
 * representing JIS X 0201 characters with the second byte ranging between
 * 0xa1 and 0xdf.  We just increment the last byte if it's less than 0xdf,
 * and otherwise rewrite the whole sequence to 0xa1 0xa1.
 *
 * If the sequence starts with SS3 (0x8f), it must be a three-byte sequence
 * in which the last two bytes range between 0xa1 and 0xfe.  The last byte
 * is incremented if possible, otherwise the second-to-last byte.
 *
 * If the sequence starts with a value other than the above and its MSB
 * is set, it must be a two-byte sequence representing JIS X 0208 characters
 * with both bytes ranging between 0xa1 and 0xfe.  The last byte is
 * incremented if possible, otherwise the second-to-last byte.
 *
 * Otherwise, the sequence is a single-byte ASCII character. It is
 * incremented up to 0x7f.
 *
 * The C ABI: the function is handed out as an mbcharacter_incrementer.
 */
unsafe extern "C" fn pg_eucjp_increment(charptr: *mut c_uchar, length: c_int) -> bool {
    let c1: c_uchar;
    let mut c2: c_uchar;
    let mut i: c_int;

    c1 = *charptr;

    /* the unsigned char is promoted to int for the switch */
    match c1 as c_int {
        SS2 => {
            /* JIS X 0201 */
            if length != 2 {
                return false;
            }

            c2 = *charptr.add(1);

            if c2 >= 0xdf {
                /* charptr[0] = charptr[1] = 0xa1; */
                *charptr.add(1) = 0xa1;
                *charptr.add(0) = 0xa1;
            } else if c2 < 0xa1 {
                *charptr.add(1) = 0xa1;
            } else {
                *charptr.add(1) += 1;
            }
        }

        SS3 => {
            /* JIS X 0212 */
            if length != 3 {
                return false;
            }

            i = 2;
            while i > 0 {
                c2 = *charptr.offset(i as isize);
                if c2 < 0xa1 {
                    *charptr.offset(i as isize) = 0xa1;
                    return true;
                } else if c2 < 0xfe {
                    *charptr.offset(i as isize) += 1;
                    return true;
                }
                i -= 1;
            }

            /* Out of 3-byte code region */
            return false;
        }

        _ => {
            if IS_HIGHBIT_SET(c1 as c_char) != 0 {
                /* JIS X 0208? */
                if length != 2 {
                    return false;
                }

                i = 1;
                while i >= 0 {
                    c2 = *charptr.offset(i as isize);
                    if c2 < 0xa1 {
                        *charptr.offset(i as isize) = 0xa1;
                        return true;
                    } else if c2 < 0xfe {
                        *charptr.offset(i as isize) += 1;
                        return true;
                    }
                    i -= 1;
                }

                /* Out of 2 byte code region */
                return false;
            } else {
                /* ASCII, single byte */
                if c1 > 0x7e {
                    return false;
                }
                *charptr += 1;
            }
        }
    }

    true
}

/*
 * get the character incrementer for the encoding for the current database
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_database_encoding_character_incrementer() -> mbcharacter_incrementer {
    /*
     * Eventually it might be best to add a field to pg_wchar_table[], but for
     * now we just use a switch.
     *
     * The int is matched against the enumerators as the enum's unsigned
     * int, which compares the same values equal.
     */
    match GetDatabaseEncoding() as pg_enc {
        PG_UTF8 => {
            return Some(pg_utf8_increment);
        }

        PG_EUC_JP => {
            return Some(pg_eucjp_increment);
        }

        _ => {
            return Some(pg_generic_charinc);
        }
    }
}

/*
 * fetch maximum length of the encoding for the current database
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_database_encoding_max_length() -> c_int {
    (*pg_wchar_table_at(GetDatabaseEncoding())).maxmblen
}

/*
 * Verify mbstr to make sure that it is validly encoded in the current
 * database encoding.  Otherwise same as pg_verify_mbstr().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_verifymbstr(mbstr: *const c_char, len: c_int, noError: bool) -> bool {
    pg_verify_mbstr(GetDatabaseEncoding(), mbstr, len, noError)
}

/*
 * Verify mbstr to make sure that it is validly encoded in the specified
 * encoding.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_verify_mbstr(
    encoding: c_int,
    mbstr: *const c_char,
    len: c_int,
    noError: bool,
) -> bool {
    let oklen: c_int;

    Assert!(PG_VALID_ENCODING(encoding));

    oklen = (*pg_wchar_table_at(encoding))
        .mbverifystr
        .unwrap_unchecked()(mbstr as *const c_uchar, len);
    if oklen != len {
        if noError {
            return false;
        }
        report_invalid_encoding(
            encoding,
            mbstr.offset(oklen as isize),
            len.wrapping_sub(oklen),
        );
    }
    true
}

/*
 * Verify mbstr to make sure that it is validly encoded in the specified
 * encoding.
 *
 * mbstr is not necessarily zero terminated; length of mbstr is
 * specified by len.
 *
 * If OK, return length of string in the encoding.
 * If a problem is found, return -1 when noError is
 * true; when noError is false, ereport() a descriptive message.
 *
 * Note: We cannot use the faster encoding-specific mbverifystr() function
 * here, because we need to count the number of characters in the string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_verify_mbstr_len(
    encoding: c_int,
    mut mbstr: *const c_char,
    mut len: c_int,
    noError: bool,
) -> c_int {
    let mbverifychar: mbchar_verifier;
    let mut mb_len: c_int;

    Assert!(PG_VALID_ENCODING(encoding));

    /*
     * In single-byte encodings, we need only reject nulls (\0).
     */
    if pg_encoding_max_length(encoding) <= 1 {
        /* the int length is converted to size_t, memchr's parameter */
        let nullpos: *const c_char =
            memchr(mbstr as *const c_void, 0, len as usize) as *const c_char;

        if nullpos.is_null() {
            return len;
        }
        if noError {
            return -1;
        }
        report_invalid_encoding(encoding, nullpos, 1);
    }

    /* fetch function pointer just once */
    mbverifychar = (*pg_wchar_table_at(encoding)).mbverifychar;

    mb_len = 0;

    while len > 0 {
        let l: c_int;

        /* fast path for ASCII-subset characters */
        if IS_HIGHBIT_SET(*mbstr) == 0 {
            if *mbstr != b'\0' as c_char {
                mb_len += 1;
                mbstr = mbstr.add(1);
                len -= 1;
                continue;
            }
            if noError {
                return -1;
            }
            report_invalid_encoding(encoding, mbstr, len);
        }

        l = mbverifychar.unwrap_unchecked()(mbstr as *const c_uchar, len);

        if l < 0 {
            if noError {
                return -1;
            }
            report_invalid_encoding(encoding, mbstr, len);
        }

        mbstr = mbstr.offset(l as isize);
        len -= l;
        mb_len += 1;
    }
    mb_len
}

/*
 * check_encoding_conversion_args: check arguments of a conversion function
 *
 * "expected" arguments can be either an encoding ID or -1 to indicate that
 * the caller will check whether it accepts the ID.
 *
 * Note: the errors here are not really user-facing, so elog instead of
 * ereport seems sufficient.  Also, we trust that the "expected" encoding
 * arguments are valid encoding IDs, but we don't trust the actuals.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_encoding_conversion_args(
    src_encoding: c_int,
    dest_encoding: c_int,
    len: c_int,
    expected_src_encoding: c_int,
    expected_dest_encoding: c_int,
) {
    pg_func!(check_encoding_conversion_args);
    if !PG_VALID_ENCODING(src_encoding) {
        elog!(ERROR, "invalid source encoding ID: %d", src_encoding);
    }
    if src_encoding != expected_src_encoding && expected_src_encoding >= 0 {
        elog!(
            ERROR,
            "expected source encoding \"%s\", but got \"%s\"",
            (*pg_enc2name_tbl_at(expected_src_encoding)).name,
            (*pg_enc2name_tbl_at(src_encoding)).name
        );
    }
    if !PG_VALID_ENCODING(dest_encoding) {
        elog!(ERROR, "invalid destination encoding ID: %d", dest_encoding);
    }
    if dest_encoding != expected_dest_encoding && expected_dest_encoding >= 0 {
        elog!(
            ERROR,
            "expected destination encoding \"%s\", but got \"%s\"",
            (*pg_enc2name_tbl_at(expected_dest_encoding)).name,
            (*pg_enc2name_tbl_at(dest_encoding)).name
        );
    }
    if len < 0 {
        elog!(ERROR, "encoding conversion length must not be negative");
    }
}

/*
 * report_invalid_encoding: complain about invalid multibyte character
 *
 * note: len is remaining length of string, not length of character;
 * len must be greater than zero (or we'd neglect initializing "buf").
 *
 * pg_noreturn in the header; the bindings declare it returning void, so the
 * definition does too, and never returns.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn report_invalid_encoding(
    encoding: c_int,
    mbstr: *const c_char,
    len: c_int,
) {
    let l: c_int = pg_encoding_mblen_or_incomplete(encoding, mbstr, len as usize);

    report_invalid_encoding_int(encoding, mbstr, l, len);
}

unsafe fn report_invalid_encoding_int(
    encoding: c_int,
    mbstr: *const c_char,
    mblen: c_int,
    len: c_int,
) -> ! {
    pg_func!(report_invalid_encoding_int);
    /* uninitialized in the C */
    let mut buf: [c_char; 8 * 5 + 1] = [0; 8 * 5 + 1];
    let mut p: *mut c_char = buf.as_mut_ptr();
    let mut j: c_int;
    let mut jlimit: c_int;

    jlimit = Min(mblen, len);
    jlimit = Min(jlimit, 8); /* prevent buffer overrun */

    j = 0;
    while j < jlimit {
        p = p
            .offset(sprintf!(p, "0x%02x", *mbstr.offset(j as isize) as c_uchar as c_uint) as isize);
        if j < jlimit - 1 {
            p = p.offset(sprintf!(p, " ") as isize);
        }
        j += 1;
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_CHARACTER_NOT_IN_REPERTOIRE),
        errmsg!(
            "invalid byte sequence for encoding \"%s\": %s",
            (*pg_enc2name_tbl_at(encoding)).name,
            buf.as_ptr()
        )
    );
}

unsafe fn report_invalid_encoding_db(mbstr: *const c_char, mblen: c_int, len: c_int) -> ! {
    report_invalid_encoding_int(GetDatabaseEncoding(), mbstr, mblen, len);
}

/*
 * report_untranslatable_char: complain about untranslatable character
 *
 * note: len is remaining length of string, not length of character;
 * len must be greater than zero (or we'd neglect initializing "buf").
 *
 * pg_noreturn in the header; see report_invalid_encoding.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn report_untranslatable_char(
    src_encoding: c_int,
    dest_encoding: c_int,
    mbstr: *const c_char,
    len: c_int,
) {
    pg_func!(report_untranslatable_char);
    let l: c_int;
    /* uninitialized in the C */
    let mut buf: [c_char; 8 * 5 + 1] = [0; 8 * 5 + 1];
    let mut p: *mut c_char = buf.as_mut_ptr();
    let mut j: c_int;
    let mut jlimit: c_int;

    /*
     * We probably could use plain pg_encoding_mblen(), because
     * gb18030_to_utf8() verifies before it converts.  All conversions should.
     * For src_encoding!=GB18030, len>0 meets pg_encoding_mblen() needs.  Even
     * so, be defensive, since a buggy conversion might pass invalid data.
     * This is not a performance-critical path.
     */
    l = pg_encoding_mblen_or_incomplete(src_encoding, mbstr, len as usize);
    jlimit = Min(l, len);
    jlimit = Min(jlimit, 8); /* prevent buffer overrun */

    j = 0;
    while j < jlimit {
        p = p
            .offset(sprintf!(p, "0x%02x", *mbstr.offset(j as isize) as c_uchar as c_uint) as isize);
        if j < jlimit - 1 {
            p = p.offset(sprintf!(p, " ") as isize);
        }
        j += 1;
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_UNTRANSLATABLE_CHARACTER),
        errmsg!(
            "character with byte sequence %s in encoding \"%s\" has no equivalent in encoding \"%s\"",
            buf.as_ptr(),
            (*pg_enc2name_tbl_at(src_encoding)).name,
            (*pg_enc2name_tbl_at(dest_encoding)).name
        )
    );
}

/* #ifdef WIN32 */
/*
 * Convert from MessageEncoding to a palloc'ed, null-terminated utf16
 * string. The character length is also passed to utf16len if not
 * null. Returns NULL iff failed. Before MessageEncoding initialization, "str"
 * should be ASCII-only; this will function as though MessageEncoding is UTF8.
 */
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgwin32_message_to_UTF16(
    str: *const c_char,
    mut len: c_int,
    utf16len: *mut c_int,
) -> *mut WCHAR {
    let msgenc: c_int = GetMessageEncoding();
    let utf16: *mut WCHAR;
    let dstlen: c_int;
    let codepage: UINT;

    if msgenc == PG_SQL_ASCII as c_int {
        /* No conversion is possible, and SQL_ASCII is never utf16. */
        return null_mut();
    }

    codepage = (*pg_enc2name_tbl_at(msgenc)).codepage;

    /*
     * Use MultiByteToWideChar directly if there is a corresponding codepage,
     * or double conversion through UTF8 if not.  Double conversion is needed,
     * for example, in an ENCODING=LATIN8, LC_CTYPE=C database.
     */
    if codepage != 0 {
        utf16 = palloc_array::<WCHAR>(len.wrapping_add(1) as Size);
        dstlen = MultiByteToWideChar(codepage, 0, str, len, utf16, len);
        *utf16.offset(dstlen as isize) = 0 as WCHAR;
    } else {
        let utf8: *mut c_char;

        /*
         * XXX pg_do_encoding_conversion() requires a transaction.  In the
         * absence of one, hope for the input to be valid UTF8.
         */
        if IsTransactionState() {
            utf8 = pg_do_encoding_conversion(
                str as *mut c_char as *mut c_uchar,
                len,
                msgenc,
                PG_UTF8 as c_int,
            ) as *mut c_char;
            if utf8 as *const c_char != str {
                len = strlen(utf8) as c_int;
            }
        } else {
            utf8 = str as *mut c_char;
        }

        utf16 = palloc_array::<WCHAR>(len.wrapping_add(1) as Size);
        dstlen = MultiByteToWideChar(CP_UTF8, 0, utf8, len, utf16, len);
        *utf16.offset(dstlen as isize) = 0 as WCHAR;

        if utf8 as *const c_char != str {
            pfree(utf8 as *mut c_void);
        }
    }

    if dstlen == 0 && len > 0 {
        pfree(utf16 as *mut c_void);
        return null_mut(); /* error */
    }

    if !utf16len.is_null() {
        *utf16len = dstlen;
    }
    utf16
}
/* #endif (WIN32) */

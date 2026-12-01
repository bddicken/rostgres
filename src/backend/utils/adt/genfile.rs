/*-------------------------------------------------------------------------
 *
 * genfile.rs
 *		Functions for direct access to files
 *
 *
 * Copyright (c) 2004-2026, PostgreSQL Global Development Group
 *
 * Author: Andreas Pflug <pgadmin@pse-consulting.de>
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/genfile.rs
 *
 * Ported from genfile.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{ENOENT, S_ISDIR, S_ISREG, errno, memset, st_atime, st_ctime, st_mtime, strcmp};
use pg_sys::*;

pg_check_decl!(pg_read_file_off_len(_));
pg_check_decl!(pg_read_file_off_len_missing(_));
pg_check_decl!(pg_read_file_all(_));
pg_check_decl!(pg_read_file_all_missing(_));
pg_check_decl!(pg_read_binary_file_off_len(_));
pg_check_decl!(pg_read_binary_file_off_len_missing(_));
pg_check_decl!(pg_read_binary_file_all(_));
pg_check_decl!(pg_read_binary_file_all_missing(_));
pg_check_decl!(pg_stat_file(_));
pg_check_decl!(pg_stat_file_1arg(_));
pg_check_decl!(pg_ls_dir(_));
pg_check_decl!(pg_ls_dir_1arg(_));
pg_check_decl!(pg_ls_logdir(_));
pg_check_decl!(pg_ls_waldir(_));
pg_check_decl!(pg_ls_tmpdir_noargs(_));
pg_check_decl!(pg_ls_tmpdir_1arg(_));
pg_check_decl!(pg_ls_archive_statusdir(_));
pg_check_decl!(pg_ls_summariesdir(_));
pg_check_decl!(pg_ls_logicalsnapdir(_));
pg_check_decl!(pg_ls_logicalmapdir(_));
pg_check_decl!(pg_ls_replslotdir(_));

/*
 * XLOGDIR "/archive_status" and XLOGDIR "/summaries": the C pastes the two
 * string literals together.  A CStr constant cannot be concatenated in Rust,
 * so the pasted strings are written out here, and checked against XLOGDIR
 * when the crate is compiled.
 */
const XLOGDIR_ARCHIVE_STATUS: &CStr = c"pg_wal/archive_status";
const XLOGDIR_SUMMARIES: &CStr = c"pg_wal/summaries";

/* Whether whole is the concatenation of a and b. */
const fn is_pasted(whole: &CStr, a: &CStr, b: &CStr) -> bool {
    let w = whole.to_bytes();
    let a = a.to_bytes();
    let b = b.to_bytes();
    let mut i = 0;

    if w.len() != a.len() + b.len() {
        return false;
    }
    while i < a.len() {
        if w[i] != a[i] {
            return false;
        }
        i += 1;
    }
    i = 0;
    while i < b.len() {
        if w[a.len() + i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

const _: () = assert!(is_pasted(
    XLOGDIR_ARCHIVE_STATUS,
    XLOGDIR,
    c"/archive_status"
));
const _: () = assert!(is_pasted(XLOGDIR_SUMMARIES, XLOGDIR, c"/summaries"));

/*
 * Convert a "text" filename argument to C string, and check it's allowable.
 *
 * Filename may be absolute or relative to the DataDir, but we only allow
 * absolute paths that match DataDir or Log_directory.
 *
 * This does a privilege check against the 'pg_read_server_files' role, so
 * this function is really only appropriate for callers who are only checking
 * 'read' access.  Do not use this function if you are looking for a check
 * for 'write' or 'program' access without updating it to access the type
 * of check as an argument and checking the appropriate role membership.
 */
unsafe fn convert_and_check_filename(arg: *mut text) -> *mut c_char {
    pg_func!(convert_and_check_filename);
    let filename: *mut c_char;

    filename = text_to_cstring(arg);
    canonicalize_path(filename); /* filename can change length here */

    /*
     * Roles with privileges of the 'pg_read_server_files' role are allowed to
     * access any files on the server as the PG user, so no need to do any
     * further checks here.
     */
    /* the int constant is converted to Oid, the parameter's type */
    if has_privs_of_role(GetUserId(), ROLE_PG_READ_SERVER_FILES as Oid) {
        return filename;
    }

    /*
     * User isn't a member of the pg_read_server_files role, so check if it's
     * allowable
     */
    if is_absolute_path(filename) != 0 {
        /*
         * Allow absolute paths if within DataDir or Log_directory, even
         * though Log_directory might be outside DataDir.
         */
        if !path_is_prefix_of_path(DataDir, filename)
            && (is_absolute_path(Log_directory) == 0
                || !path_is_prefix_of_path(Log_directory, filename))
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("absolute path not allowed")
            );
        }
    } else if !path_is_relative_and_below_cwd(filename) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("path must be in or below the data directory")
        );
    }

    filename
}

/*
 * Read a section of a file, returning it as bytea
 *
 * Caller is responsible for all permissions checking.
 *
 * We read the whole of the file when bytes_to_read is negative.
 *
 * fread() takes and returns size_t, which the bindings give as usize or as
 * c_ulong depending on the platform's header; the `as _` conversions of its
 * arguments are the C's conversions to size_t, and its results are
 * converted to Size, the same type.
 */
unsafe fn read_binary_file(
    filename: *const c_char,
    seek_offset: int64,
    bytes_to_read: int64,
    missing_ok: bool,
) -> *mut bytea {
    pg_func!(read_binary_file);
    let buf: *mut bytea;
    let mut nbytes: usize = 0;
    let file: *mut FILE;

    /* clamp request size to what we can actually deliver */
    /* the int32 VARHDRSZ is converted to size_t for the subtraction */
    if bytes_to_read > (MaxAllocSize - VARHDRSZ as Size) as int64 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("requested length too large")
        );
    }

    /* if ((file = AllocateFile(filename, PG_BINARY_R)) == NULL) */
    file = AllocateFile(filename, PG_BINARY_R.as_ptr());
    if file.is_null() {
        if missing_ok && *errno() == ENOENT {
            return null_mut();
        } else {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not open file \"%s\" for reading: %m", filename)
            );
        }
    }

    if fseeko(
        file,
        seek_offset as off_t,
        if seek_offset >= 0 { SEEK_SET } else { SEEK_END },
    ) != 0
    {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not seek in file \"%s\": %m", filename)
        );
    }

    if bytes_to_read >= 0 {
        /* If passed explicit read size just do it */
        /* the int32 VARHDRSZ is converted to Size for the sum */
        buf = palloc((bytes_to_read as Size).wrapping_add(VARHDRSZ as Size)) as *mut bytea;

        nbytes = fread(VARDATA(buf) as *mut c_void, 1, bytes_to_read as _, file) as Size;
    } else {
        /* Negative read size, read rest of file */
        let mut sbuf = MaybeUninit::<StringInfoData>::uninit();

        initStringInfo(sbuf.as_mut_ptr());
        /* Leave room in the buffer for the varlena length word */
        (*sbuf.as_mut_ptr()).len += VARHDRSZ;
        Assert!((*sbuf.as_ptr()).len < (*sbuf.as_ptr()).maxlen);

        while !(feof(file) != 0 || ferror(file) != 0) {
            let rbytes: Size;

            /* Minimum amount to read at a time */
            /* #define MIN_READ_SIZE 4096 */
            const MIN_READ_SIZE: c_int = 4096;

            /*
             * If not at end of file, and sbuf.len is equal to MaxAllocSize -
             * 1, then either the file is too large, or there is nothing left
             * to read. Attempt to read one more byte to see if the end of
             * file has been reached. If not, the file is too large; we'd
             * rather give the error message for that ourselves.
             */
            /* sbuf.len is converted to size_t for the comparison */
            if (*sbuf.as_ptr()).len as Size == MaxAllocSize - 1 {
                /* uninitialized in the C; fread() fills it */
                let mut rbuf: [c_char; 1] = [0; 1];

                if fread(rbuf.as_mut_ptr() as *mut c_void, 1, 1, file) != 0 || feof(file) == 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                        errmsg!("file length too large")
                    );
                } else {
                    break;
                }
            }

            /* OK, ensure that we can read at least MIN_READ_SIZE */
            enlargeStringInfo(sbuf.as_mut_ptr(), MIN_READ_SIZE);

            /*
             * stringinfo.c likes to allocate in powers of 2, so it's likely
             * that much more space is available than we asked for.  Use all
             * of it, rather than making more fread calls than necessary.
             */
            rbytes = fread(
                (*sbuf.as_ptr()).data.offset((*sbuf.as_ptr()).len as isize) as *mut c_void,
                1,
                ((*sbuf.as_ptr()).maxlen - (*sbuf.as_ptr()).len - 1) as _,
                file,
            ) as Size;
            /* sbuf.len += rbytes; computed in size_t, stored back as int */
            (*sbuf.as_mut_ptr()).len = ((*sbuf.as_ptr()).len as Size).wrapping_add(rbytes) as c_int;
            nbytes = nbytes.wrapping_add(rbytes);
        }

        /* Now we can commandeer the stringinfo's buffer as the result */
        buf = (*sbuf.as_ptr()).data as *mut bytea;
    }

    if ferror(file) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not read file \"%s\": %m", filename)
        );
    }

    /* the int32 VARHDRSZ is converted to size_t for the sum */
    SET_VARSIZE(buf, nbytes.wrapping_add(VARHDRSZ as Size));

    FreeFile(file);

    buf
}

/*
 * Similar to read_binary_file, but we verify that the contents are valid
 * in the database encoding.
 */
unsafe fn read_text_file(
    filename: *const c_char,
    seek_offset: int64,
    bytes_to_read: int64,
    missing_ok: bool,
) -> *mut text {
    let buf: *mut bytea;

    buf = read_binary_file(filename, seek_offset, bytes_to_read, missing_ok);

    if !buf.is_null() {
        /* Make sure the input is valid */
        /*
         * VARSIZE() is a Size, so the subtraction is done in size_t, and the
         * result converted to the int parameter.
         */
        pg_verifymbstr(
            VARDATA(buf),
            VARSIZE(buf).wrapping_sub(VARHDRSZ as Size) as c_int,
            false,
        );

        /* OK, we can cast it to text safely */
        buf as *mut text
    } else {
        null_mut()
    }
}

/*
 * Read a section of a file, returning it as text
 *
 * No superuser check done here- instead privileges are handled by the
 * GRANT system.
 *
 * If read_to_eof is true, bytes_to_read must be -1, otherwise negative values
 * are not allowed for bytes_to_read.
 */
unsafe fn pg_read_file_common(
    filename_t: *mut text,
    seek_offset: int64,
    bytes_to_read: int64,
    read_to_eof: bool,
    missing_ok: bool,
) -> *mut text {
    pg_func!(pg_read_file_common);
    if read_to_eof {
        Assert!(bytes_to_read == -1);
    } else if bytes_to_read < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("requested length cannot be negative")
        );
    }

    read_text_file(
        convert_and_check_filename(filename_t),
        seek_offset,
        bytes_to_read,
        missing_ok,
    )
}

/*
 * Read a section of a file, returning it as bytea
 *
 * Parameters are interpreted the same as pg_read_file_common().
 */
unsafe fn pg_read_binary_file_common(
    filename_t: *mut text,
    seek_offset: int64,
    bytes_to_read: int64,
    read_to_eof: bool,
    missing_ok: bool,
) -> *mut bytea {
    pg_func!(pg_read_binary_file_common);
    if read_to_eof {
        Assert!(bytes_to_read == -1);
    } else if bytes_to_read < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("requested length cannot be negative")
        );
    }

    read_binary_file(
        convert_and_check_filename(filename_t),
        seek_offset,
        bytes_to_read,
        missing_ok,
    )
}

/*
 * Wrapper functions for the variants of SQL functions pg_read_file() and
 * pg_read_binary_file().
 *
 * These are necessary to pass the sanity check in opr_sanity, which checks
 * that all built-in functions that share the implementing C function take
 * the same number of arguments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_read_file_off_len(fcinfo: FunctionCallInfo) -> Datum {
    let filename_t: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let seek_offset: int64 = PG_GETARG_INT64(fcinfo, 1);
    let bytes_to_read: int64 = PG_GETARG_INT64(fcinfo, 2);
    let ret: *mut text;

    ret = pg_read_file_common(filename_t, seek_offset, bytes_to_read, false, false);
    if ret.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    PointerGetDatum(ret)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_read_file_off_len_missing(fcinfo: FunctionCallInfo) -> Datum {
    let filename_t: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let seek_offset: int64 = PG_GETARG_INT64(fcinfo, 1);
    let bytes_to_read: int64 = PG_GETARG_INT64(fcinfo, 2);
    let missing_ok: bool = PG_GETARG_BOOL(fcinfo, 3);
    let ret: *mut text;

    ret = pg_read_file_common(filename_t, seek_offset, bytes_to_read, false, missing_ok);

    if ret.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    PointerGetDatum(ret)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_read_file_all(fcinfo: FunctionCallInfo) -> Datum {
    let filename_t: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let ret: *mut text;

    ret = pg_read_file_common(filename_t, 0, -1, true, false);

    if ret.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    PointerGetDatum(ret)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_read_file_all_missing(fcinfo: FunctionCallInfo) -> Datum {
    let filename_t: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let missing_ok: bool = PG_GETARG_BOOL(fcinfo, 1);
    let ret: *mut text;

    ret = pg_read_file_common(filename_t, 0, -1, true, missing_ok);

    if ret.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    PointerGetDatum(ret)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_read_binary_file_off_len(fcinfo: FunctionCallInfo) -> Datum {
    let filename_t: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let seek_offset: int64 = PG_GETARG_INT64(fcinfo, 1);
    let bytes_to_read: int64 = PG_GETARG_INT64(fcinfo, 2);
    let ret: *mut text;

    /* the bytea * result is assigned to a text *, as in the C */
    ret = pg_read_binary_file_common(filename_t, seek_offset, bytes_to_read, false, false)
        as *mut text;
    if ret.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    PointerGetDatum(ret)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_read_binary_file_off_len_missing(fcinfo: FunctionCallInfo) -> Datum {
    let filename_t: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let seek_offset: int64 = PG_GETARG_INT64(fcinfo, 1);
    let bytes_to_read: int64 = PG_GETARG_INT64(fcinfo, 2);
    let missing_ok: bool = PG_GETARG_BOOL(fcinfo, 3);
    let ret: *mut text;

    /* the bytea * result is assigned to a text *, as in the C */
    ret = pg_read_binary_file_common(filename_t, seek_offset, bytes_to_read, false, missing_ok)
        as *mut text;
    if ret.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    PointerGetDatum(ret)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_read_binary_file_all(fcinfo: FunctionCallInfo) -> Datum {
    let filename_t: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let ret: *mut text;

    /* the bytea * result is assigned to a text *, as in the C */
    ret = pg_read_binary_file_common(filename_t, 0, -1, true, false) as *mut text;

    if ret.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    PointerGetDatum(ret)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_read_binary_file_all_missing(fcinfo: FunctionCallInfo) -> Datum {
    let filename_t: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let missing_ok: bool = PG_GETARG_BOOL(fcinfo, 1);
    let ret: *mut text;

    /* the bytea * result is assigned to a text *, as in the C */
    ret = pg_read_binary_file_common(filename_t, 0, -1, true, missing_ok) as *mut text;

    if ret.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    PointerGetDatum(ret)
}

/*
 * stat a file
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_file(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_stat_file);
    let filename_t: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let filename: *mut c_char;
    let mut fst = MaybeUninit::<stat>::uninit();
    /* uninitialized in the C; every element is set below */
    let mut values: [Datum; 6] = [0; 6];
    let mut isnull: [bool; 6] = [false; 6];
    let tuple: HeapTuple;
    let tupdesc: TupleDesc;
    let mut missing_ok: bool = false;

    /* check the optional argument */
    /* PG_NARGS() is a short, promoted to int for the comparison */
    if PG_NARGS(fcinfo) as c_int == 2 {
        missing_ok = PG_GETARG_BOOL(fcinfo, 1);
    }

    filename = convert_and_check_filename(filename_t);

    if stat(filename, fst.as_mut_ptr()) < 0 {
        if missing_ok && *errno() == ENOENT {
            PG_RETURN_NULL!(fcinfo);
        } else {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not stat file \"%s\": %m", filename)
            );
        }
    }

    /*
     * This record type had better match the output parameters declared for me
     * in pg_proc.h.
     */
    /* each int type OID is converted to Oid, the parameter's type */
    tupdesc = CreateTemplateTupleDesc(6);
    TupleDescInitEntry(
        tupdesc,
        1 as AttrNumber,
        c"size".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        2 as AttrNumber,
        c"access".as_ptr(),
        TIMESTAMPTZOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        3 as AttrNumber,
        c"modification".as_ptr(),
        TIMESTAMPTZOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        4 as AttrNumber,
        c"change".as_ptr(),
        TIMESTAMPTZOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        5 as AttrNumber,
        c"creation".as_ptr(),
        TIMESTAMPTZOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        6 as AttrNumber,
        c"isdir".as_ptr(),
        BOOLOID as Oid,
        -1,
        0,
    );
    TupleDescFinalize(tupdesc);
    BlessTupleDesc(tupdesc);

    memset(
        isnull.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&isnull),
    );

    /* off_t and time_t are converted to int64 and pg_time_t */
    values[0] = Int64GetDatum((*fst.as_ptr()).st_size as int64);
    values[1] = TimestampTzGetDatum(time_t_to_timestamptz(st_atime(fst.as_ptr()) as pg_time_t));
    values[2] = TimestampTzGetDatum(time_t_to_timestamptz(st_mtime(fst.as_ptr()) as pg_time_t));
    /* Unix has file status change time, while Win32 has creation time */
    /* #if !defined(WIN32) && !defined(__CYGWIN__) */
    #[cfg(not(any(windows, target_os = "cygwin")))]
    {
        values[3] = TimestampTzGetDatum(time_t_to_timestamptz(st_ctime(fst.as_ptr()) as pg_time_t));
        isnull[4] = true;
    }
    /* #else */
    #[cfg(any(windows, target_os = "cygwin"))]
    {
        isnull[3] = true;
        values[4] = TimestampTzGetDatum(time_t_to_timestamptz(st_ctime(fst.as_ptr()) as pg_time_t));
    }
    /* #endif */
    /* the int from S_ISDIR is converted to bool, BoolGetDatum's parameter */
    values[5] = BoolGetDatum(S_ISDIR((*fst.as_ptr()).st_mode) != 0);

    tuple = heap_form_tuple(tupdesc, values.as_ptr(), isnull.as_ptr());

    pfree(filename as *mut c_void);

    HeapTupleGetDatum(tuple)
}

/*
 * stat a file (1 argument version)
 *
 * note: this wrapper is necessary to pass the sanity check in opr_sanity,
 * which checks that all built-in functions that share the implementing C
 * function take the same number of arguments
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_file_1arg(fcinfo: FunctionCallInfo) -> Datum {
    pg_stat_file(fcinfo)
}

/*
 * List a directory (returns the filenames only)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ls_dir(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let location: *mut c_char;
    let mut missing_ok: bool = false;
    let mut include_dot_dirs: bool = false;
    let dirdesc: *mut DIR;
    let mut de: *mut dirent;

    location = convert_and_check_filename(PG_GETARG_TEXT_PP(fcinfo, 0));

    /* check the optional arguments */
    /* PG_NARGS() is a short, promoted to int for the comparison */
    if PG_NARGS(fcinfo) as c_int == 3 {
        if !PG_ARGISNULL(fcinfo, 1) {
            missing_ok = PG_GETARG_BOOL(fcinfo, 1);
        }
        if !PG_ARGISNULL(fcinfo, 2) {
            include_dot_dirs = PG_GETARG_BOOL(fcinfo, 2);
        }
    }

    /* the int flag is converted to uint32, the parameter's type */
    InitMaterializedSRF(fcinfo, MAT_SRF_USE_EXPECTED_DESC as uint32);

    dirdesc = AllocateDir(location);
    if dirdesc.is_null() {
        /* Return empty tuplestore if appropriate */
        if missing_ok && *errno() == ENOENT {
            return 0 as Datum;
        }
        /* Otherwise, we can let ReadDir() throw the error */
    }

    /* while ((de = ReadDir(dirdesc, location)) != NULL) */
    loop {
        /* uninitialized in the C; set before use */
        let mut values: [Datum; 1] = [0; 1];
        let mut nulls: [bool; 1] = [false; 1];

        de = ReadDir(dirdesc, location);
        if de.is_null() {
            break;
        }

        if !include_dot_dirs
            && (strcmp((&raw const (*de).d_name).cast::<c_char>(), c".".as_ptr()) == 0
                || strcmp((&raw const (*de).d_name).cast::<c_char>(), c"..".as_ptr()) == 0)
        {
            continue;
        }

        values[0] = CStringGetTextDatum((&raw const (*de).d_name).cast::<c_char>());
        nulls[0] = false;

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
    }

    FreeDir(dirdesc);
    0 as Datum
}

/*
 * List a directory (1 argument version)
 *
 * note: this wrapper is necessary to pass the sanity check in opr_sanity,
 * which checks that all built-in functions that share the implementing C
 * function take the same number of arguments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ls_dir_1arg(fcinfo: FunctionCallInfo) -> Datum {
    pg_ls_dir(fcinfo)
}

/*
 * Generic function to return a directory listing of files.
 *
 * If the directory isn't there, silently return an empty set if missing_ok.
 * Other unreadable-directory cases throw an error.
 */
unsafe fn pg_ls_dir_files(fcinfo: FunctionCallInfo, dir: *const c_char, missing_ok: bool) -> Datum {
    pg_func!(pg_ls_dir_files);
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let dirdesc: *mut DIR;
    let mut de: *mut dirent;

    InitMaterializedSRF(fcinfo, 0);

    /*
     * Now walk the directory.  Note that we must do this within a single SRF
     * call, not leave the directory open across multiple calls, since we
     * can't count on the SRF being run to completion.
     */
    dirdesc = AllocateDir(dir);
    if dirdesc.is_null() {
        /* Return empty tuplestore if appropriate */
        if missing_ok && *errno() == ENOENT {
            return 0 as Datum;
        }
        /* Otherwise, we can let ReadDir() throw the error */
    }

    /* while ((de = ReadDir(dirdesc, dir)) != NULL) */
    loop {
        /* values, nulls and path are uninitialized in the C; set before use */
        let mut values: [Datum; 3] = [0; 3];
        let mut nulls: [bool; 3] = [false; 3];
        let mut path: [c_char; (MAXPGPATH * 2) as usize] = [0; (MAXPGPATH * 2) as usize];
        let mut attrib = MaybeUninit::<stat>::uninit();

        de = ReadDir(dirdesc, dir);
        if de.is_null() {
            break;
        }

        /* Skip hidden files */
        if (*de).d_name[0] == b'.' as c_char {
            continue;
        }

        /* Get the file info */
        snprintf!(
            path.as_mut_ptr(),
            size_of_val(&path),
            "%s/%s",
            dir,
            (&raw const (*de).d_name).cast::<c_char>()
        );
        if stat(path.as_ptr(), attrib.as_mut_ptr()) < 0 {
            /* Ignore concurrently-deleted files, else complain */
            if *errno() == ENOENT {
                continue;
            }
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not stat file \"%s\": %m", path.as_ptr())
            );
        }

        /* Ignore anything but regular files */
        if S_ISREG((*attrib.as_ptr()).st_mode) == 0 {
            continue;
        }

        values[0] = CStringGetTextDatum((&raw const (*de).d_name).cast::<c_char>());
        /* off_t and time_t are converted to int64 and pg_time_t */
        values[1] = Int64GetDatum((*attrib.as_ptr()).st_size as int64);
        values[2] =
            TimestampTzGetDatum(time_t_to_timestamptz(st_mtime(attrib.as_ptr()) as pg_time_t));
        memset(nulls.as_mut_ptr() as *mut c_void, 0, size_of_val(&nulls));

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
    }

    FreeDir(dirdesc);
    0 as Datum
}

/* Function to return the list of files in the log directory */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ls_logdir(fcinfo: FunctionCallInfo) -> Datum {
    pg_ls_dir_files(fcinfo, Log_directory, false)
}

/* Function to return the list of files in the WAL directory */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ls_waldir(fcinfo: FunctionCallInfo) -> Datum {
    pg_ls_dir_files(fcinfo, XLOGDIR.as_ptr(), false)
}

/*
 * Generic function to return the list of files in pgsql_tmp
 */
unsafe fn pg_ls_tmpdir(fcinfo: FunctionCallInfo, tblspc: Oid) -> Datum {
    pg_func!(pg_ls_tmpdir);
    /* uninitialized in the C; TempTablespacePath() fills it */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    if !SearchSysCacheExists1(TABLESPACEOID, ObjectIdGetDatum(tblspc)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("tablespace with OID %u does not exist", tblspc)
        );
    }

    TempTablespacePath(path.as_mut_ptr(), tblspc);
    pg_ls_dir_files(fcinfo, path.as_ptr(), true)
}

/*
 * Function to return the list of temporary files in the pg_default tablespace's
 * pgsql_tmp directory
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ls_tmpdir_noargs(fcinfo: FunctionCallInfo) -> Datum {
    /* the int constant is converted to Oid, the parameter's type */
    pg_ls_tmpdir(fcinfo, DEFAULTTABLESPACE_OID as Oid)
}

/*
 * Function to return the list of temporary files in the specified tablespace's
 * pgsql_tmp directory
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ls_tmpdir_1arg(fcinfo: FunctionCallInfo) -> Datum {
    pg_ls_tmpdir(fcinfo, PG_GETARG_OID(fcinfo, 0))
}

/*
 * Function to return the list of files in the WAL archive status directory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ls_archive_statusdir(fcinfo: FunctionCallInfo) -> Datum {
    /* XLOGDIR "/archive_status" */
    pg_ls_dir_files(fcinfo, XLOGDIR_ARCHIVE_STATUS.as_ptr(), true)
}

/*
 * Function to return the list of files in the WAL summaries directory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ls_summariesdir(fcinfo: FunctionCallInfo) -> Datum {
    /* XLOGDIR "/summaries" */
    pg_ls_dir_files(fcinfo, XLOGDIR_SUMMARIES.as_ptr(), true)
}

/*
 * Function to return the list of files in the PG_LOGICAL_SNAPSHOTS_DIR
 * directory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ls_logicalsnapdir(fcinfo: FunctionCallInfo) -> Datum {
    pg_ls_dir_files(fcinfo, PG_LOGICAL_SNAPSHOTS_DIR.as_ptr(), false)
}

/*
 * Function to return the list of files in the PG_LOGICAL_MAPPINGS_DIR
 * directory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ls_logicalmapdir(fcinfo: FunctionCallInfo) -> Datum {
    pg_ls_dir_files(fcinfo, PG_LOGICAL_MAPPINGS_DIR.as_ptr(), false)
}

/*
 * Function to return the list of files in the PG_REPLSLOT_DIR/<slot_name>
 * directory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ls_replslotdir(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_ls_replslotdir);
    let slotname_t: *mut text;
    /* uninitialized in the C; snprintf() fills it */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let slotname: *mut c_char;

    slotname_t = PG_GETARG_TEXT_PP(fcinfo, 0);

    slotname = text_to_cstring(slotname_t);

    if SearchNamedReplicationSlot(slotname, true).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("replication slot \"%s\" does not exist", slotname)
        );
    }

    snprintf!(
        path.as_mut_ptr(),
        size_of_val(&path),
        "%s/%s",
        PG_REPLSLOT_DIR,
        slotname
    );

    pg_ls_dir_files(fcinfo, path.as_ptr(), false)
}

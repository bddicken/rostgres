/*-------------------------------------------------------------------------
 *
 * ts_utils.rs
 *		various support functions
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/tsearch/ts_utils.rs
 *
 * Ported from ts_utils.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{bsearch, isspace, strlen, strspn};
use pg_sys::*;

pg_check_decl!(get_tsearch_config_filename(_, _));
pg_check_decl!(readstoplist(_, _, _));
pg_check_decl!(searchstoplist(_, _));

/*
 * Given the base name and extension of a tsearch config file, return
 * its full path name.  The base name is assumed to be user-supplied,
 * and is checked to prevent pathname attacks.  The extension is assumed
 * to be safe.
 *
 * The result is a palloc'd string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_tsearch_config_filename(
    basename: *const c_char,
    extension: *const c_char,
) -> *mut c_char {
    pg_func!(get_tsearch_config_filename);
    /* uninitialized in the C; filled in by get_share_path() */
    let mut sharepath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let result: *mut c_char;

    /*
     * We limit the basename to contain a-z, 0-9, and underscores.  This may
     * be overly restrictive, but we don't want to allow access to anything
     * outside the tsearch_data directory, so for instance '/' *must* be
     * rejected, and on some platforms '\' and ':' are risky as well. Allowing
     * uppercase might result in incompatible behavior between case-sensitive
     * and case-insensitive filesystems, and non-ASCII characters create other
     * interesting risks, so on the whole a tight policy seems best.
     */
    if strspn(basename, c"abcdefghijklmnopqrstuvwxyz0123456789_".as_ptr()) != strlen(basename) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "invalid text search configuration file name \"%s\"",
                basename
            )
        );
    }

    get_share_path(
        (&raw const my_exec_path).cast::<c_char>(),
        (&raw mut sharepath).cast::<c_char>(),
    );
    result = palloc(MAXPGPATH as Size) as *mut c_char;
    snprintf!(
        result,
        MAXPGPATH as usize,
        "%s/tsearch_data/%s.%s",
        (&raw const sharepath).cast::<c_char>(),
        basename,
        extension
    );

    result
}

/*
 * Reads a stop-word file. Each word is run through 'wordop'
 * function, if given.  wordop may either modify the input in-place,
 * or palloc a new version.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn readstoplist(
    fname: *const c_char,
    s: *mut StopList,
    wordop: Option<unsafe extern "C" fn(*const c_char, usize, Oid) -> *mut c_char>,
) {
    pg_func!(readstoplist);
    let mut stop: *mut *mut c_char = null_mut();

    (*s).len = 0;
    if !fname.is_null() && *fname != 0 {
        let filename: *mut c_char = get_tsearch_config_filename(fname, c"stop".as_ptr());
        let mut trst = MaybeUninit::<tsearch_readline_state>::uninit();
        let mut line: *mut c_char;
        let mut reallen: c_int = 0;

        if !tsearch_readline_begin(trst.as_mut_ptr(), filename) {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("could not open stop-word file \"%s\": %m", filename)
            );
        }

        loop {
            line = tsearch_readline(trst.as_mut_ptr());
            if line.is_null() {
                break;
            }
            let mut pbuf: *mut c_char = line;

            /* Trim trailing space */
            while *pbuf != 0 && isspace(*pbuf as c_uchar as c_int) == 0 {
                pbuf = pbuf.offset(pg_mblen_cstr(pbuf) as isize);
            }
            *pbuf = b'\0' as c_char;

            /* Skip empty lines */
            if *line == b'\0' as c_char {
                pfree(line as *mut c_void);
                continue;
            }

            if (*s).len >= reallen {
                if reallen == 0 {
                    reallen = 64;
                    /* reallen is converted to Size by palloc_array() */
                    stop = palloc_array::<*mut c_char>(reallen as Size);
                } else {
                    reallen = reallen.wrapping_mul(2);
                    /* reallen is converted to Size by repalloc_array() */
                    stop = repalloc_array::<*mut c_char>(stop, reallen as Size);
                }
            }

            if let Some(wordop) = wordop {
                *stop.offset((*s).len as isize) =
                    wordop(line, strlen(line), DEFAULT_COLLATION_OID as Oid);
                if *stop.offset((*s).len as isize) != line {
                    pfree(line as *mut c_void);
                }
            } else {
                *stop.offset((*s).len as isize) = line;
            }

            (*s).len += 1;
        }

        tsearch_readline_end(trst.as_mut_ptr());
        pfree(filename as *mut c_void);
    }

    (*s).stop = stop;

    /* Sort to allow binary searching */
    if !(*s).stop.is_null() && (*s).len > 0 {
        /* the int count is converted to size_t */
        qsort(
            (*s).stop,
            (*s).len as usize,
            size_of::<*mut c_char>(),
            pg_qsort_strcmp,
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn searchstoplist(s: *mut StopList, key: *mut c_char) -> bool {
    /* the int count is converted to size_t */
    !(*s).stop.is_null()
        && (*s).len > 0
        && !bsearch(
            (&raw const key) as *const c_void,
            (*s).stop as *const c_void,
            (*s).len as usize,
            size_of::<*mut c_char>(),
            Some(pg_qsort_strcmp),
        )
        .is_null()
}

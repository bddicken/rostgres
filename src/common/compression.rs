/*-------------------------------------------------------------------------
 *
 * compression.rs
 *
 * Shared code for compression methods and specifications.
 *
 * A compression specification specifies the parameters that should be used
 * when performing compression with a specific algorithm. The simplest
 * possible compression specification is an integer, which sets the
 * compression level.
 *
 * Otherwise, a compression specification is a comma-separated list of items,
 * each having the form keyword or keyword=value.
 *
 * Currently, the supported keywords are "level", "long", and "workers".
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *		  src/common/compression.rs
 *
 * Ported from compression.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strcmp, strlen, strtol};
use pg_sys::*;

pg_check_decl!(parse_tar_compress_algorithm(_, _));
pg_check_decl!(parse_compress_algorithm(_, _));
pg_check_decl!(get_compress_algorithm_name(_));
pg_check_decl!(parse_compress_specification(_, _, _));
pg_check_decl!(validate_compress_specification(_));

/*
 * Look up a compression algorithm by archive file extension. Sets *algorithm
 * and returns the length of the non-extension portion of the filename, or -1
 * if the filename does not end with a recognized tar extension.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_tar_compress_algorithm(
    fname: *const c_char,
    algorithm: *mut pg_compress_algorithm,
) -> c_int {
    let fname_len: c_int = strlen(fname) as c_int;

    if fname_len >= 4 && strcmp(fname.offset((fname_len - 4) as isize), c".tar".as_ptr()) == 0 {
        *algorithm = PG_COMPRESSION_NONE;
        return fname_len - 4;
    } else if fname_len >= 4
        && strcmp(fname.offset((fname_len - 4) as isize), c".tgz".as_ptr()) == 0
    {
        *algorithm = PG_COMPRESSION_GZIP;
        return fname_len - 4;
    } else if fname_len >= 7
        && strcmp(fname.offset((fname_len - 7) as isize), c".tar.gz".as_ptr()) == 0
    {
        *algorithm = PG_COMPRESSION_GZIP;
        return fname_len - 7;
    } else if fname_len >= 8
        && strcmp(fname.offset((fname_len - 8) as isize), c".tar.lz4".as_ptr()) == 0
    {
        *algorithm = PG_COMPRESSION_LZ4;
        return fname_len - 8;
    } else if fname_len >= 8
        && strcmp(fname.offset((fname_len - 8) as isize), c".tar.zst".as_ptr()) == 0
    {
        *algorithm = PG_COMPRESSION_ZSTD;
        return fname_len - 8;
    }

    -1
}

/*
 * Look up a compression algorithm by name. Returns true and sets *algorithm
 * if the name is recognized. Otherwise returns false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_compress_algorithm(
    name: *mut c_char,
    algorithm: *mut pg_compress_algorithm,
) -> bool {
    if strcmp(name, c"none".as_ptr()) == 0 {
        *algorithm = PG_COMPRESSION_NONE;
    } else if strcmp(name, c"gzip".as_ptr()) == 0 {
        *algorithm = PG_COMPRESSION_GZIP;
    } else if strcmp(name, c"lz4".as_ptr()) == 0 {
        *algorithm = PG_COMPRESSION_LZ4;
    } else if strcmp(name, c"zstd".as_ptr()) == 0 {
        *algorithm = PG_COMPRESSION_ZSTD;
    } else {
        return false;
    }
    true
}

/*
 * Get the human-readable name corresponding to a particular compression
 * algorithm.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_compress_algorithm_name(
    algorithm: pg_compress_algorithm,
) -> *const c_char {
    pg_func!(get_compress_algorithm_name);
    match algorithm {
        PG_COMPRESSION_NONE => return c"none".as_ptr(),
        PG_COMPRESSION_GZIP => return c"gzip".as_ptr(),
        PG_COMPRESSION_LZ4 => return c"lz4".as_ptr(),
        PG_COMPRESSION_ZSTD => return c"zstd".as_ptr(),
        /* no default, to provoke compiler warnings if values are added */
        _ => {}
    }
    Assert!(false);
    c"???".as_ptr() /* placate compiler */
}

/*
 * Parse a compression specification for a specified algorithm.
 *
 * See the file header comments for a brief description of what a compression
 * specification is expected to look like.
 *
 * On return, all fields of the result object will be initialized.
 * In particular, result->parse_error will be NULL if no errors occurred
 * during parsing, and will otherwise contain an appropriate error message.
 * The caller may free this error message string using pfree, if desired.
 * Note, however, even if there's no parse error, the string might not make
 * sense: e.g. for gzip, level=12 is not sensible, but it does parse OK.
 *
 * The compression level is assigned by default if not directly specified
 * by the specification.
 *
 * Use validate_compress_specification() to find out whether a compression
 * specification is semantically sensible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_compress_specification(
    algorithm: pg_compress_algorithm,
    mut specification: *mut c_char,
    result: *mut pg_compress_specification,
) {
    let bare_level: c_int;
    let mut bare_level_endp: *mut c_char = null_mut();

    /* Initial setup of result object. */
    (*result).algorithm = algorithm;
    (*result).options = 0;
    (*result).parse_error = null_mut();

    /*
     * Assign a default level depending on the compression method.  This may
     * be enforced later.
     */
    match (*result).algorithm {
        PG_COMPRESSION_NONE => {
            (*result).level = 0;
        }
        PG_COMPRESSION_LZ4 => {
            #[cfg(USE_LZ4)]
            {
                (*result).level = 0; /* fast compression mode */
            }
            #[cfg(not(USE_LZ4))]
            {
                (*result).parse_error =
                    psprintf!(_("this build does not support compression with %s"), c"LZ4");
            }
        }
        PG_COMPRESSION_ZSTD => {
            #[cfg(USE_ZSTD)]
            {
                (*result).level = ZSTD_CLEVEL_DEFAULT as c_int;
            }
            #[cfg(not(USE_ZSTD))]
            {
                (*result).parse_error = psprintf!(
                    _("this build does not support compression with %s"),
                    c"ZSTD"
                );
            }
        }
        PG_COMPRESSION_GZIP => {
            #[cfg(HAVE_LIBZ)]
            {
                (*result).level = Z_DEFAULT_COMPRESSION as c_int;
            }
            #[cfg(not(HAVE_LIBZ))]
            {
                (*result).parse_error = psprintf!(
                    _("this build does not support compression with %s"),
                    c"gzip"
                );
            }
        }
        _ => {}
    }

    /* If there is no specification, we're done already. */
    if specification.is_null() {
        return;
    }

    /* As a special case, the specification can be a bare integer. */
    bare_level = strtol(specification, &raw mut bare_level_endp, 10) as c_int;
    if specification != bare_level_endp && *bare_level_endp == b'\0' as c_char {
        (*result).level = bare_level;
        return;
    }

    /* Look for comma-separated keyword or keyword=value entries. */
    loop {
        let kwstart: *mut c_char;
        let mut kwend: *mut c_char;
        let vstart: *mut c_char;
        let mut vend: *mut c_char;
        let kwlen: c_int;
        let vlen: c_int;
        let has_value: bool;
        let keyword: *mut c_char;
        let value: *mut c_char;

        /* Figure start, end, and length of next keyword and any value. */
        kwstart = specification;
        kwend = specification;
        while *kwend != b'\0' as c_char && *kwend != b',' as c_char && *kwend != b'=' as c_char {
            kwend = kwend.add(1);
        }
        kwlen = kwend.offset_from(kwstart) as c_int;
        if *kwend != b'=' as c_char {
            vstart = null_mut();
            vend = null_mut();
            vlen = 0;
            has_value = false;
        } else {
            vstart = kwend.add(1);
            vend = kwend.add(1);
            while *vend != b'\0' as c_char && *vend != b',' as c_char {
                vend = vend.add(1);
            }
            vlen = vend.offset_from(vstart) as c_int;
            has_value = true;
        }

        /* Reject empty keyword. */
        if kwlen == 0 {
            (*result).parse_error = pstrdup(gettext(
                c"found empty string where a compression option was expected".as_ptr(),
            ));
            break;
        }

        /* Extract keyword and value as separate C strings. */
        keyword = palloc(kwlen.wrapping_add(1) as Size).cast::<c_char>();
        memcpy(
            keyword.cast::<c_void>(),
            kwstart.cast::<c_void>(),
            kwlen as usize,
        );
        *keyword.offset(kwlen as isize) = b'\0' as c_char;
        if !has_value {
            value = null_mut();
        } else {
            value = palloc(vlen.wrapping_add(1) as Size).cast::<c_char>();
            memcpy(
                value.cast::<c_void>(),
                vstart.cast::<c_void>(),
                vlen as usize,
            );
            *value.offset(vlen as isize) = b'\0' as c_char;
        }

        /* Handle whatever keyword we found. */
        if strcmp(keyword, c"level".as_ptr()) == 0 {
            (*result).level = expect_integer_value(keyword, value, result);

            /*
             * No need to set a flag in "options", there is a default level
             * set at least thanks to the logic above.
             */
        } else if strcmp(keyword, c"workers".as_ptr()) == 0 {
            (*result).workers = expect_integer_value(keyword, value, result);
            (*result).options |= PG_COMPRESSION_OPTION_WORKERS as c_uint;
        } else if strcmp(keyword, c"long".as_ptr()) == 0 {
            (*result).long_distance = expect_boolean_value(keyword, value, result);
            (*result).options |= PG_COMPRESSION_OPTION_LONG_DISTANCE as c_uint;
        } else {
            (*result).parse_error =
                psprintf!(_("unrecognized compression option: \"%s\""), keyword);
        }

        /* Release memory, just to be tidy. */
        pfree(keyword.cast::<c_void>());
        if !value.is_null() {
            pfree(value.cast::<c_void>());
        }

        /*
         * If we got an error or have reached the end of the string, stop.
         *
         * If there is no value, then the end of the keyword might have been
         * the end of the string. If there is a value, then the end of the
         * keyword cannot have been the end of the string, but the end of the
         * value might have been.
         */
        if !(*result).parse_error.is_null()
            || (if vend.is_null() {
                *kwend == b'\0' as c_char
            } else {
                *vend == b'\0' as c_char
            })
        {
            break;
        }

        /* Advance to next entry and loop around. */
        specification = if vend.is_null() {
            kwend.add(1)
        } else {
            vend.add(1)
        };
    }
}

/*
 * Parse 'value' as an integer and return the result.
 *
 * If parsing fails, set result->parse_error to an appropriate message
 * and return -1.
 */
unsafe fn expect_integer_value(
    keyword: *mut c_char,
    value: *mut c_char,
    result: *mut pg_compress_specification,
) -> c_int {
    let ivalue: c_int;
    let mut ivalue_endp: *mut c_char = null_mut();

    if value.is_null() {
        (*result).parse_error = psprintf!(_("compression option \"%s\" requires a value"), keyword);
        return -1;
    }

    ivalue = strtol(value, &raw mut ivalue_endp, 10) as c_int;
    if ivalue_endp == value || *ivalue_endp != b'\0' as c_char {
        (*result).parse_error = psprintf!(
            _("value for compression option \"%s\" must be an integer"),
            keyword
        );
        return -1;
    }
    ivalue
}

/*
 * Parse 'value' as a boolean and return the result.
 *
 * If parsing fails, set result->parse_error to an appropriate message
 * and return -1.  The caller must check result->parse_error to determine if
 * the call was successful.
 *
 * Valid values are: yes, no, on, off, 1, 0.
 *
 * Inspired by ParseVariableBool().
 */
unsafe fn expect_boolean_value(
    keyword: *mut c_char,
    value: *mut c_char,
    result: *mut pg_compress_specification,
) -> bool {
    if value.is_null() {
        return true;
    }

    if pg_strcasecmp(value, c"yes".as_ptr()) == 0 {
        return true;
    }
    if pg_strcasecmp(value, c"on".as_ptr()) == 0 {
        return true;
    }
    if pg_strcasecmp(value, c"1".as_ptr()) == 0 {
        return true;
    }

    if pg_strcasecmp(value, c"no".as_ptr()) == 0 {
        return false;
    }
    if pg_strcasecmp(value, c"off".as_ptr()) == 0 {
        return false;
    }
    if pg_strcasecmp(value, c"0".as_ptr()) == 0 {
        return false;
    }

    (*result).parse_error = psprintf!(
        _("value for compression option \"%s\" must be a Boolean value"),
        keyword
    );
    false
}

/*
 * Returns NULL if the compression specification string was syntactically
 * valid and semantically sensible.  Otherwise, returns an error message.
 *
 * Does not test whether this build of PostgreSQL supports the requested
 * compression method.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn validate_compress_specification(
    spec: *mut pg_compress_specification,
) -> *mut c_char {
    #[allow(unused_mut)]
    let mut min_level: c_int = 1;
    let mut max_level: c_int = 1;
    let mut default_level: c_int = 0;

    /* If it didn't even parse OK, it's definitely no good. */
    if !(*spec).parse_error.is_null() {
        return (*spec).parse_error;
    }

    /*
     * Check that the algorithm expects a compression level and it is within
     * the legal range for the algorithm.
     */
    match (*spec).algorithm {
        PG_COMPRESSION_GZIP => {
            max_level = 9;
            #[cfg(HAVE_LIBZ)]
            {
                default_level = Z_DEFAULT_COMPRESSION as c_int;
            }
        }
        PG_COMPRESSION_LZ4 => {
            max_level = 12;
            default_level = 0; /* fast mode */
        }
        PG_COMPRESSION_ZSTD => {
            #[cfg(USE_ZSTD)]
            {
                max_level = ZSTD_maxCLevel();
                min_level = ZSTD_minCLevel();
                default_level = ZSTD_CLEVEL_DEFAULT as c_int;
            }
        }
        PG_COMPRESSION_NONE => {
            if (*spec).level != 0 {
                return psprintf!(
                    _("compression algorithm \"%s\" does not accept a compression level"),
                    get_compress_algorithm_name((*spec).algorithm)
                );
            }
        }
        _ => {}
    }

    if ((*spec).level < min_level || (*spec).level > max_level) && (*spec).level != default_level {
        return psprintf!(
            _(
                "compression algorithm \"%s\" expects a compression level between %d and %d (default at %d)"
            ),
            get_compress_algorithm_name((*spec).algorithm),
            min_level,
            max_level,
            default_level
        );
    }

    /*
     * Of the compression algorithms that we currently support, only zstd
     * allows parallel workers.
     */
    if ((*spec).options & PG_COMPRESSION_OPTION_WORKERS as c_uint) != 0
        && ((*spec).algorithm != PG_COMPRESSION_ZSTD)
    {
        return psprintf!(
            _("compression algorithm \"%s\" does not accept a worker count"),
            get_compress_algorithm_name((*spec).algorithm)
        );
    }

    /*
     * Of the compression algorithms that we currently support, only zstd
     * supports long-distance mode.
     */
    if ((*spec).options & PG_COMPRESSION_OPTION_LONG_DISTANCE as c_uint) != 0
        && ((*spec).algorithm != PG_COMPRESSION_ZSTD)
    {
        return psprintf!(
            _("compression algorithm \"%s\" does not support long-distance mode"),
            get_compress_algorithm_name((*spec).algorithm)
        );
    }

    null_mut()
}

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

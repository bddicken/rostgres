/*
 * Copyright (c) 1983, 1995, 1996 Eric P. Allman
 * Copyright (c) 1988, 1993
 *	The Regents of the University of California.  All rights reserved.
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *	  notice, this list of conditions and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *	  notice, this list of conditions and the following disclaimer in the
 *	  documentation and/or other materials provided with the distribution.
 * 3. Neither the name of the University nor the names of its contributors
 *	  may be used to endorse or promote products derived from this software
 *	  without specific prior written permission.
 *
 * THIS SOFTWARE IS PROVIDED BY THE REGENTS AND CONTRIBUTORS ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED.  IN NO EVENT SHALL THE REGENTS OR CONTRIBUTORS BE LIABLE
 * FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 *
 * src/port/snprintf.rs
 *
 * Ported from snprintf.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * Port notes.
 *
 * The four `v` functions take the C's va_list as core::ffi::VaList (their
 * declarations in pg_sys are written by hand, include/port.rs, as RULES
 * section 4 says), and the four C-variadic ones hand a copy of their
 * unread list on to them, as RULES section 3 says.  A `v` function keeps
 * the list it was given in a ManuallyDrop and never ends it: in the C the
 * caller's va_end does.  dopr() and find_arguments() take the list by
 * `&mut`; the C passes it by value, which on x86-64 advances the caller's
 * list too and on arm64 does not, and nothing reads it again after
 * find_arguments() either way (see find_arguments()).
 *
 * "snprintf" in fmtptr() and fmtfloat() is the C library's own (the C
 * #undefs port.h's macro), pg_sys::libc::snprintf; "strerror_r" in dopr()
 * is port.h's, pg_strerror_r.  Arithmetic on widths, precisions and counts
 * that come from the format or the arguments wraps, as the C does under
 * -fwrapv.
 */

use core::ffi::{
    VaList, c_char, c_int, c_long, c_longlong, c_uchar, c_uint, c_ulong, c_ulonglong, c_void,
};
use core::mem::ManuallyDrop;

use pg_sys::libc::{
    errno, isinf, isnan, memcmp, memmove, memset, snprintf, stdout, strchr, strcpy, strlen,
    strnlen, strrchr,
};
use pg_sys::*;

pg_check_decl!(pg_snprintf(_, _, _, ...));
pg_check_decl!(pg_sprintf(_, _, ...));
pg_check_decl!(pg_fprintf(_, _, ...));
pg_check_decl!(pg_printf(_, ...));
pg_check_decl!(pg_strfromd(_, _, _, _));
/*
 * pg_check_decl!(pg_vsnprintf(_, _, _, _)) and the other three, written
 * out as elog.rs does for vwrite_stderr: the macro's inferred pointer type
 * cannot hold the lifetime of VaList<'_>, so the type is spelled, for every
 * lifetime, and both functions must coerce to it.
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [for<'a> unsafe extern "C" fn(
            *mut c_char,
            usize,
            *const c_char,
            VaList<'a>,
        ) -> c_int; 2] = [pg_sys::pg_vsnprintf, pg_vsnprintf];
        let _: [for<'a> unsafe extern "C" fn(*mut c_char, *const c_char, VaList<'a>) -> c_int; 2] =
            [pg_sys::pg_vsprintf, pg_vsprintf];
        let _: [for<'a> unsafe extern "C" fn(*mut FILE, *const c_char, VaList<'a>) -> c_int; 2] =
            [pg_sys::pg_vfprintf, pg_vfprintf];
        let _: [for<'a> unsafe extern "C" fn(*const c_char, VaList<'a>) -> c_int; 2] =
            [pg_sys::pg_vprintf, pg_vprintf];
    }
};

/*
 * We used to use the platform's NL_ARGMAX here, but that's a bad idea,
 * first because the point of this module is to remove platform dependencies
 * not perpetuate them, and second because some platforms use ridiculously
 * large values, leading to excessive stack consumption in dopr().
 */
const PG_NL_ARGMAX: c_int = 31;

/*
 *	SNPRINTF, VSNPRINTF and friends
 *
 * These versions have been grabbed off the net.  They have been
 * cleaned up to compile properly and support for most of the C99
 * specification has been added.  Remaining unimplemented features are:
 *
 * 1. No locale support: the radix character is always '.' and the '
 * (single quote) format flag is ignored.
 *
 * 2. No support for the "%n" format specification.
 *
 * 3. No support for wide characters ("lc" and "ls" formats).
 *
 * 4. No support for "long double" ("Lf" and related formats).
 *
 * 5. Space and '#' flags are not implemented.
 *
 * In addition, we support some extensions over C99:
 *
 * 1. Argument order control through "%n$" and "*n$", as required by POSIX.
 *
 * 2. "%m" expands to the value of strerror(errno), where errno is the
 * value that variable had at the start of the call.  This is a glibc
 * extension, but a very useful one.
 *
 *
 * Historically the result values of sprintf/snprintf varied across platforms.
 * This implementation now follows the C99 standard:
 *
 * 1. -1 is returned if an error is detected in the format string, or if
 * a write to the target stream fails (as reported by fwrite).  Note that
 * overrunning snprintf's target buffer is *not* an error.
 *
 * 2. For successful writes to streams, the actual number of bytes written
 * to the stream is returned.
 *
 * 3. For successful sprintf/snprintf, the number of bytes that would have
 * been written to an infinite-size buffer (excluding the trailing '\0')
 * is returned.  snprintf will truncate its output to fit in the buffer
 * (ensuring a trailing '\0' unless count == 0), but this is not reflected
 * in the function result.
 *
 * snprintf buffer overrun can be detected by checking for function result
 * greater than or equal to the supplied count.
 */

/**************************************************************
 * Original:
 * Patrick Powell Tue Apr 11 09:48:21 PDT 1995
 * A bombproof version of doprnt (dopr) included.
 * Sigh.  This sort of thing is always nasty do deal with.  Note that
 * the version here does not include floating point. (now it does ... tgl)
 **************************************************************/

/* Prevent recursion */
/*
 * #undef vsnprintf, snprintf, vsprintf, sprintf, vfprintf, fprintf, vprintf
 * and printf: the C library's snprintf is pg_sys::libc::snprintf, called by
 * that name below.
 */

/*
 * Info about where the formatted output is going.
 *
 * dopr and subroutines will not write at/past bufend, but snprintf
 * reserves one byte, ensuring it may place the trailing '\0' there.
 *
 * In snprintf, we use nchars to count the number of bytes dropped on the
 * floor due to buffer overrun.  The correct result of snprintf is thus
 * (bufptr - bufstart) + nchars.  (This isn't as inconsistent as it might
 * seem: nchars is the number of emitted bytes that are not in the buffer now,
 * either because we sent them to the stream or because we couldn't fit them
 * into the buffer to begin with.)
 */
#[repr(C)]
struct PrintfTarget {
    bufptr: *mut c_char,   /* next buffer output position */
    bufstart: *mut c_char, /* first buffer element */
    bufend: *mut c_char,   /* last+1 buffer element, or NULL */
    /* bufend == NULL is for sprintf, where we assume buf is big enough */
    stream: *mut FILE, /* eventual output destination, or NULL */
    nchars: c_int,     /* # chars sent to stream, or dropped */
    failed: bool,      /* call is a failure; errno is set */
}

/*
 * Info about the type and value of a formatting parameter.  Note that we
 * don't currently support "long double", "wint_t", or "wchar_t *" data,
 * nor the '%n' formatting code; else we'd need more types.  Also, at this
 * level we need not worry about signed vs unsigned values.
 */
#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
#[allow(clippy::upper_case_acronyms)]
enum PrintfArgType {
    ATYPE_NONE = 0,
    ATYPE_INT,
    ATYPE_LONG,
    ATYPE_LONGLONG,
    ATYPE_DOUBLE,
    ATYPE_CHARPTR,
}
use PrintfArgType::*;

#[repr(C)]
#[derive(Clone, Copy)]
union PrintfArgValue {
    i: c_int,
    l: c_long,
    ll: c_longlong,
    d: f64,
    cptr: *mut c_char,
}

/*
 * Externally visible entry points.
 *
 * All of these are just wrappers around dopr().  Note it's essential that
 * they not change the value of "errno" before reaching dopr().
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_vsnprintf(
    mut str: *mut c_char,
    mut count: usize,
    fmt: *const c_char,
    args: VaList<'_>,
) -> c_int {
    /* the caller's va_end ends the list */
    let mut args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let mut target: PrintfTarget = core::mem::zeroed(); /* uninitialized in the C */
    let mut onebyte: [c_char; 1] = [0; 1]; /* uninitialized in the C */

    /*
     * C99 allows the case str == NULL when count == 0.  Rather than
     * special-casing this situation further down, we substitute a one-byte
     * local buffer.  Callers cannot tell, since the function result doesn't
     * depend on count.
     */
    if count == 0 {
        str = onebyte.as_mut_ptr();
        count = 1;
    }
    target.bufptr = str;
    target.bufstart = target.bufptr;
    target.bufend = str.add(count).sub(1);
    target.stream = core::ptr::null_mut();
    target.nchars = 0;
    target.failed = false;
    dopr(&raw mut target, fmt, &mut args);
    *(target.bufptr) = b'\0' as c_char;
    if target.failed {
        -1
    } else {
        (target.bufptr.offset_from(target.bufstart) + target.nchars as isize) as c_int
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_snprintf(
    str: *mut c_char,
    count: usize,
    fmt: *const c_char,
    args: ...
) -> c_int {
    let mut args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let len: c_int;

    /* va_start(args, fmt): a clone of the unread list */
    len = pg_vsnprintf(str, count, fmt, (*args).clone());
    /* va_end(args) */
    ManuallyDrop::drop(&mut args);
    len
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_vsprintf(
    str: *mut c_char,
    fmt: *const c_char,
    args: VaList<'_>,
) -> c_int {
    /* the caller's va_end ends the list */
    let mut args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let mut target: PrintfTarget = core::mem::zeroed(); /* uninitialized in the C */

    target.bufptr = str;
    target.bufstart = target.bufptr;
    target.bufend = core::ptr::null_mut();
    target.stream = core::ptr::null_mut();
    target.nchars = 0; /* not really used in this case */
    target.failed = false;
    dopr(&raw mut target, fmt, &mut args);
    *(target.bufptr) = b'\0' as c_char;
    if target.failed {
        -1
    } else {
        (target.bufptr.offset_from(target.bufstart) + target.nchars as isize) as c_int
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_sprintf(str: *mut c_char, fmt: *const c_char, args: ...) -> c_int {
    let mut args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let len: c_int;

    /* va_start(args, fmt): a clone of the unread list */
    len = pg_vsprintf(str, fmt, (*args).clone());
    /* va_end(args) */
    ManuallyDrop::drop(&mut args);
    len
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_vfprintf(
    stream: *mut FILE,
    fmt: *const c_char,
    args: VaList<'_>,
) -> c_int {
    /* the caller's va_end ends the list */
    let mut args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let mut target: PrintfTarget = core::mem::zeroed(); /* uninitialized in the C */
    let mut buffer: [c_char; 1024] = [0; 1024]; /* size is arbitrary; uninitialized in the C */

    if stream.is_null() {
        *errno() = EINVAL;
        return -1;
    }
    target.bufptr = buffer.as_mut_ptr();
    target.bufstart = target.bufptr;
    target.bufend = buffer.as_mut_ptr().add(size_of::<[c_char; 1024]>()); /* use the whole buffer */
    target.stream = stream;
    target.nchars = 0;
    target.failed = false;
    dopr(&raw mut target, fmt, &mut args);
    /* dump any remaining buffer contents */
    flushbuffer(&raw mut target);
    if target.failed { -1 } else { target.nchars }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_fprintf(stream: *mut FILE, fmt: *const c_char, args: ...) -> c_int {
    let mut args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let len: c_int;

    /* va_start(args, fmt): a clone of the unread list */
    len = pg_vfprintf(stream, fmt, (*args).clone());
    /* va_end(args) */
    ManuallyDrop::drop(&mut args);
    len
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_vprintf(fmt: *const c_char, args: VaList<'_>) -> c_int {
    /* the list is passed on unread, as the C passes its va_list */
    pg_vfprintf(stdout, fmt, args)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_printf(fmt: *const c_char, args: ...) -> c_int {
    let mut args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let len: c_int;

    /* va_start(args, fmt): a clone of the unread list */
    len = pg_vfprintf(stdout, fmt, (*args).clone());
    /* va_end(args) */
    ManuallyDrop::drop(&mut args);
    len
}

/*
 * Attempt to write the entire buffer to target->stream; discard the entire
 * buffer in any case.  Call this only when target->stream is defined.
 */
unsafe fn flushbuffer(target: *mut PrintfTarget) {
    let nc: usize = (*target).bufptr.offset_from((*target).bufstart) as usize;

    /*
     * Don't write anything if we already failed; this is to ensure we
     * preserve the original failure's errno.
     */
    if !(*target).failed && nc > 0 {
        let written: usize;

        written = fwrite(
            (*target).bufstart as *const c_void,
            1,
            nc as _,
            (*target).stream,
        ) as usize;
        /* int += size_t: computed in size_t, stored back as int */
        (*target).nchars = ((*target).nchars as usize).wrapping_add(written) as c_int;
        if written != nc {
            (*target).failed = true;
        }
    }
    (*target).bufptr = (*target).bufstart;
}

/*
 * If strchrnul exists (it's a glibc-ism, but since adopted by some other
 * platforms), it's a good bit faster than the equivalent manual loop.
 * Use it if possible, and if it doesn't exist, use this replacement.
 *
 * Note: glibc declares this as returning "char *", but that would require
 * casting away const internally, so we don't follow that detail.
 *
 * Note: macOS has this too as of Sequoia 15.4, but it's hidden behind
 * a deployment-target check that causes compile errors if the deployment
 * target isn't high enough.  So !HAVE_DECL_STRCHRNUL may mean "yes it's
 * declared, but it doesn't compile".  To avoid failing in that scenario,
 * use a macro to avoid matching <string.h>'s name.
 */
/* #if !HAVE_DECL_STRCHRNUL: the cfg is set where pg_config.h gives 1 */
#[cfg(not(HAVE_DECL_STRCHRNUL))]
use self::pg_strchrnul as strchrnul; /* #define strchrnul pg_strchrnul */

#[cfg(not(HAVE_DECL_STRCHRNUL))]
#[inline(always)]
unsafe fn pg_strchrnul(mut s: *const c_char, c: c_int) -> *const c_char {
    while *s != b'\0' as c_char && *s as c_int != c {
        s = s.add(1);
    }
    s
}
/* #endif: !HAVE_DECL_STRCHRNUL */

/* #if SIZEOF_INTMAX_T == SIZEOF_LONG ... #else #error: for 'j' */
const _: () = assert!(
    SIZEOF_INTMAX_T == SIZEOF_LONG || SIZEOF_INTMAX_T == SIZEOF_LONG_LONG,
    "cannot find integer type of the same size as intmax_t"
);
/* #if SIZEOF_SIZE_T == SIZEOF_LONG ... #else #error: for 'z' */
const _: () = assert!(
    SIZEOF_SIZE_T == SIZEOF_LONG || SIZEOF_SIZE_T == SIZEOF_LONG_LONG,
    "cannot find integer type of the same size as size_t"
);

/*
 * dopr(): the guts of *printf for all cases.
 */
/* the 'c' case sets precision as the C does, and nothing reads it */
#[allow(unused_assignments)]
unsafe fn dopr(target: *mut PrintfTarget, mut format: *const c_char, args: &mut VaList<'_>) {
    let save_errno: c_int = *errno();
    let mut first_pct: *const c_char = core::ptr::null();
    let mut ch: c_int;
    let mut have_dollar: bool;
    let mut have_star: bool;
    let mut afterstar: bool;
    let mut accum: c_int;
    let mut longlongflag: c_int;
    let mut longflag: c_int;
    let mut pointflag: c_int;
    let mut leftjust: c_int;
    let mut fieldwidth: c_int;
    let mut precision: c_int;
    let mut zpad: c_int;
    let mut forcesign: c_int;
    let mut fmtpos: c_int;
    /* cvalue, numvalue and fvalue: declared in the arms that assign them */
    let mut strvalue: *const c_char;
    /* uninitialized in the C; find_arguments() fills what is read */
    let mut argvalues: [PrintfArgValue; (PG_NL_ARGMAX + 1) as usize] = core::mem::zeroed();
    let argv: *mut PrintfArgValue = argvalues.as_mut_ptr();

    /*
     * Initially, we suppose the format string does not use %n$.  The first
     * time we come to a conversion spec that has that, we'll call
     * find_arguments() to check for consistent use of %n$ and fill the
     * argvalues array with the argument values in the correct order.
     */
    have_dollar = false;

    'bad_format: {
        while *format != b'\0' as c_char {
            /* Locate next conversion specifier */
            if *format != b'%' as c_char {
                /* Scan to next '%' or end of string */
                let next_pct: *const c_char = strchrnul(format.add(1), b'%' as c_int);

                /* Dump literal data we just scanned over */
                dostr(format, next_pct.offset_from(format) as c_int, target);
                if (*target).failed {
                    break;
                }

                if *next_pct == b'\0' as c_char {
                    break;
                }
                format = next_pct;
            }

            /*
             * Remember start of first conversion spec; if we find %n$, then it's
             * sufficient for find_arguments() to start here, without rescanning
             * earlier literal text.
             */
            if first_pct.is_null() {
                first_pct = format;
            }

            /* Process conversion spec starting at *format */
            format = format.add(1);

            /* Fast path for conversion spec that is exactly %s */
            if *format == b's' as c_char {
                format = format.add(1);
                strvalue = args.next_arg::<*mut c_char>();
                if strvalue.is_null() {
                    strvalue = c"(null)".as_ptr();
                }
                dostr(strvalue, strlen(strvalue) as c_int, target);
                if (*target).failed {
                    break;
                }
                continue;
            }

            fieldwidth = 0;
            precision = 0;
            zpad = 0;
            leftjust = 0;
            forcesign = 0;
            longflag = 0;
            longlongflag = 0;
            pointflag = 0;
            fmtpos = 0;
            accum = 0;
            have_star = false;
            afterstar = false;
            /* nextch2: each `continue` of this loop is the C's goto nextch2 */
            loop {
                ch = *format as c_int;
                format = format.add(1);
                /* every case label is ASCII, so the low byte decides */
                match ch as u8 {
                    b'-' => {
                        leftjust = 1;
                        continue;
                    }
                    b'+' => {
                        forcesign = 1;
                        continue;
                    }
                    b'0'..=b'9' => {
                        if ch == b'0' as c_int {
                            /* set zero padding if no nonzero digits yet */
                            if accum == 0 && pointflag == 0 {
                                zpad = b'0' as c_int;
                            }
                            /* pg_fallthrough; */
                        }
                        accum = accum.wrapping_mul(10).wrapping_add(ch - b'0' as c_int);
                        continue;
                    }
                    b'.' => {
                        if have_star {
                            have_star = false;
                        } else {
                            fieldwidth = accum;
                        }
                        pointflag = 1;
                        accum = 0;
                        continue;
                    }
                    b'*' => {
                        if have_dollar {
                            /*
                             * We'll process value after reading n$.  Note it's OK to
                             * assume have_dollar is set correctly, because in a valid
                             * format string the initial % must have had n$ if * does.
                             */
                            afterstar = true;
                        } else {
                            /* fetch and process value now */
                            let starval: c_int = args.next_arg::<c_int>();

                            if pointflag != 0 {
                                precision = starval;
                                if precision < 0 {
                                    precision = 0;
                                    pointflag = 0;
                                }
                            } else {
                                fieldwidth = starval;
                                if fieldwidth < 0 {
                                    leftjust = 1;
                                    fieldwidth = fieldwidth.wrapping_neg();
                                }
                            }
                        }
                        have_star = true;
                        accum = 0;
                        continue;
                    }
                    b'$' => {
                        /* First dollar sign? */
                        if !have_dollar {
                            /* Yup, so examine all conversion specs in format */
                            if !find_arguments(first_pct, args, argv) {
                                break 'bad_format;
                            }
                            have_dollar = true;
                        }
                        if afterstar {
                            /* fetch and process star value */
                            let starval: c_int = (*argv.offset(accum as isize)).i;

                            if pointflag != 0 {
                                precision = starval;
                                if precision < 0 {
                                    precision = 0;
                                    pointflag = 0;
                                }
                            } else {
                                fieldwidth = starval;
                                if fieldwidth < 0 {
                                    leftjust = 1;
                                    fieldwidth = fieldwidth.wrapping_neg();
                                }
                            }
                            afterstar = false;
                        } else {
                            fmtpos = accum;
                        }
                        accum = 0;
                        continue;
                    }
                    b'l' => {
                        if longflag != 0 {
                            longlongflag = 1;
                        } else {
                            longflag = 1;
                        }
                        continue;
                    }
                    b'j' => {
                        /* #if SIZEOF_INTMAX_T == SIZEOF_LONG ... #elif ... SIZEOF_LONG_LONG */
                        if SIZEOF_INTMAX_T == SIZEOF_LONG {
                            longflag = 1;
                        } else if SIZEOF_INTMAX_T == SIZEOF_LONG_LONG {
                            longlongflag = 1;
                        }
                        continue;
                    }
                    b'z' => {
                        /* #if SIZEOF_SIZE_T == SIZEOF_LONG ... #elif ... SIZEOF_LONG_LONG */
                        if SIZEOF_SIZE_T == SIZEOF_LONG {
                            longflag = 1;
                        } else if SIZEOF_SIZE_T == SIZEOF_LONG_LONG {
                            longlongflag = 1;
                        }
                        continue;
                    }
                    b'h' | b'\'' => {
                        /* ignore these */
                        continue;
                    }
                    b'd' | b'i' => {
                        if !have_star {
                            if pointflag != 0 {
                                precision = accum;
                            } else {
                                fieldwidth = accum;
                            }
                        }
                        let numvalue: c_longlong = if have_dollar {
                            if longlongflag != 0 {
                                (*argv.offset(fmtpos as isize)).ll
                            } else if longflag != 0 {
                                (*argv.offset(fmtpos as isize)).l as c_longlong
                            } else {
                                (*argv.offset(fmtpos as isize)).i as c_longlong
                            }
                        } else if longlongflag != 0 {
                            args.next_arg::<c_longlong>()
                        } else if longflag != 0 {
                            args.next_arg::<c_long>() as c_longlong
                        } else {
                            args.next_arg::<c_int>() as c_longlong
                        };
                        fmtint(
                            numvalue,
                            ch as c_char,
                            forcesign,
                            leftjust,
                            fieldwidth,
                            zpad,
                            precision,
                            pointflag,
                            target,
                        );
                    }
                    b'o' | b'u' | b'x' | b'X' => {
                        if !have_star {
                            if pointflag != 0 {
                                precision = accum;
                            } else {
                                fieldwidth = accum;
                            }
                        }
                        let numvalue: c_longlong = if have_dollar {
                            if longlongflag != 0 {
                                (*argv.offset(fmtpos as isize)).ll as c_ulonglong as c_longlong
                            } else if longflag != 0 {
                                (*argv.offset(fmtpos as isize)).l as c_ulong as c_longlong
                            } else {
                                (*argv.offset(fmtpos as isize)).i as c_uint as c_longlong
                            }
                        } else if longlongflag != 0 {
                            args.next_arg::<c_longlong>() as c_ulonglong as c_longlong
                        } else if longflag != 0 {
                            args.next_arg::<c_long>() as c_ulong as c_longlong
                        } else {
                            args.next_arg::<c_int>() as c_uint as c_longlong
                        };
                        fmtint(
                            numvalue,
                            ch as c_char,
                            forcesign,
                            leftjust,
                            fieldwidth,
                            zpad,
                            precision,
                            pointflag,
                            target,
                        );
                    }
                    b'c' => {
                        if !have_star {
                            if pointflag != 0 {
                                precision = accum;
                            } else {
                                fieldwidth = accum;
                            }
                        }
                        let cvalue: c_int = if have_dollar {
                            (*argv.offset(fmtpos as isize)).i as c_uchar as c_int
                        } else {
                            args.next_arg::<c_int>() as c_uchar as c_int
                        };
                        fmtchar(cvalue, leftjust, fieldwidth, target);
                    }
                    b's' => {
                        if !have_star {
                            if pointflag != 0 {
                                precision = accum;
                            } else {
                                fieldwidth = accum;
                            }
                        }
                        if have_dollar {
                            strvalue = (*argv.offset(fmtpos as isize)).cptr;
                        } else {
                            strvalue = args.next_arg::<*mut c_char>();
                        }
                        /* If string is NULL, silently substitute "(null)" */
                        if strvalue.is_null() {
                            strvalue = c"(null)".as_ptr();
                        }
                        fmtstr(strvalue, leftjust, fieldwidth, precision, pointflag, target);
                    }
                    b'p' => {
                        /* fieldwidth/leftjust are ignored ... */
                        if have_dollar {
                            strvalue = (*argv.offset(fmtpos as isize)).cptr;
                        } else {
                            strvalue = args.next_arg::<*mut c_char>();
                        }
                        fmtptr(strvalue as *const c_void, target);
                    }
                    b'e' | b'E' | b'f' | b'g' | b'G' => {
                        if !have_star {
                            if pointflag != 0 {
                                precision = accum;
                            } else {
                                fieldwidth = accum;
                            }
                        }
                        let fvalue: f64 = if have_dollar {
                            (*argv.offset(fmtpos as isize)).d
                        } else {
                            args.next_arg::<f64>()
                        };
                        fmtfloat(
                            fvalue,
                            ch as c_char,
                            forcesign,
                            leftjust,
                            fieldwidth,
                            zpad,
                            precision,
                            pointflag,
                            target,
                        );
                    }
                    b'm' => {
                        /* uninitialized in the C */
                        let mut errbuf: [c_char; PG_STRERROR_R_BUFLEN as usize] =
                            [0; PG_STRERROR_R_BUFLEN as usize];
                        /* strerror_r is port.h's pg_strerror_r */
                        let errm: *const c_char = pg_strerror_r(
                            save_errno,
                            errbuf.as_mut_ptr(),
                            size_of::<[c_char; PG_STRERROR_R_BUFLEN as usize]>(),
                        );

                        dostr(errm, strlen(errm) as c_int, target);
                    }
                    b'%' => {
                        dopr_outch(b'%' as c_int, target);
                    }
                    _ => {
                        /*
                         * Anything else --- in particular, '\0' indicating end of
                         * format string --- is bogus.
                         */
                        break 'bad_format;
                    }
                }
                break;
            }

            /* Check for failure after each conversion spec */
            if (*target).failed {
                break;
            }
        }

        return;
    }

    /* bad_format: */
    *errno() = EINVAL;
    (*target).failed = true;
}

/*
 * find_arguments(): sort out the arguments for a format spec with %n$
 *
 * If format is valid, return true and fill argvalues[i] with the value
 * for the conversion spec that has %i$ or *i$.  Else return false.
 */
unsafe fn find_arguments(
    mut format: *const c_char,
    args: &mut VaList<'_>,
    argvalues: *mut PrintfArgValue,
) -> bool {
    let mut ch: c_int;
    let mut afterstar: bool;
    let mut accum: c_int;
    let mut longlongflag: c_int;
    let mut longflag: c_int;
    let mut fmtpos: c_int;
    let mut i: c_int;
    let mut last_dollar: c_int = 0; /* Init to "no dollar arguments known" */
    let mut argtypes: [PrintfArgType; (PG_NL_ARGMAX + 1) as usize] =
        [ATYPE_NONE; (PG_NL_ARGMAX + 1) as usize];
    let at: *mut PrintfArgType = argtypes.as_mut_ptr();

    /*
     * This loop must accept the same format strings as the one in dopr().
     * However, we don't need to analyze them to the same level of detail.
     *
     * Since we're only called if there's a dollar-type spec somewhere, we can
     * fail immediately if we find a non-dollar spec.  Per the C99 standard,
     * all argument references in the format string must be one or the other.
     */
    while *format != b'\0' as c_char {
        /* Locate next conversion specifier */
        if *format != b'%' as c_char {
            /* Unlike dopr, we can just quit if there's no more specifiers */
            format = strchr(format.add(1), b'%' as c_int);
            if format.is_null() {
                break;
            }
        }

        /* Process conversion spec starting at *format */
        format = format.add(1);
        longflag = 0;
        longlongflag = 0;
        fmtpos = 0;
        accum = 0;
        afterstar = false;
        /* nextch1: each `continue` of this loop is the C's goto nextch1 */
        loop {
            ch = *format as c_int;
            format = format.add(1);
            /* every case label is ASCII, so the low byte decides */
            match ch as u8 {
                b'-' | b'+' => {
                    continue;
                }
                b'0'..=b'9' => {
                    accum = accum.wrapping_mul(10).wrapping_add(ch - b'0' as c_int);
                    continue;
                }
                b'.' => {
                    accum = 0;
                    continue;
                }
                b'*' => {
                    if afterstar {
                        return false; /* previous star missing dollar */
                    }
                    afterstar = true;
                    accum = 0;
                    continue;
                }
                b'$' => {
                    if accum <= 0 || accum > PG_NL_ARGMAX {
                        return false;
                    }
                    if afterstar {
                        if *at.offset(accum as isize) != ATYPE_NONE
                            && *at.offset(accum as isize) != ATYPE_INT
                        {
                            return false;
                        }
                        *at.offset(accum as isize) = ATYPE_INT;
                        last_dollar = Max(last_dollar, accum);
                        afterstar = false;
                    } else {
                        fmtpos = accum;
                    }
                    accum = 0;
                    continue;
                }
                b'l' => {
                    if longflag != 0 {
                        longlongflag = 1;
                    } else {
                        longflag = 1;
                    }
                    continue;
                }
                b'j' => {
                    /* #if SIZEOF_INTMAX_T == SIZEOF_LONG ... #elif ... SIZEOF_LONG_LONG */
                    if SIZEOF_INTMAX_T == SIZEOF_LONG {
                        longflag = 1;
                    } else if SIZEOF_INTMAX_T == SIZEOF_LONG_LONG {
                        longlongflag = 1;
                    }
                    continue;
                }
                b'z' => {
                    /* #if SIZEOF_SIZE_T == SIZEOF_LONG ... #elif ... SIZEOF_LONG_LONG */
                    if SIZEOF_SIZE_T == SIZEOF_LONG {
                        longflag = 1;
                    } else if SIZEOF_SIZE_T == SIZEOF_LONG_LONG {
                        longlongflag = 1;
                    }
                    continue;
                }
                b'h' | b'\'' => {
                    /* ignore these */
                    continue;
                }
                b'd' | b'i' | b'o' | b'u' | b'x' | b'X' => {
                    if fmtpos != 0 {
                        let atype: PrintfArgType;

                        if longlongflag != 0 {
                            atype = ATYPE_LONGLONG;
                        } else if longflag != 0 {
                            atype = ATYPE_LONG;
                        } else {
                            atype = ATYPE_INT;
                        }
                        if *at.offset(fmtpos as isize) != ATYPE_NONE
                            && *at.offset(fmtpos as isize) != atype
                        {
                            return false;
                        }
                        *at.offset(fmtpos as isize) = atype;
                        last_dollar = Max(last_dollar, fmtpos);
                    } else {
                        return false; /* non-dollar conversion spec */
                    }
                }
                b'c' => {
                    if fmtpos != 0 {
                        if *at.offset(fmtpos as isize) != ATYPE_NONE
                            && *at.offset(fmtpos as isize) != ATYPE_INT
                        {
                            return false;
                        }
                        *at.offset(fmtpos as isize) = ATYPE_INT;
                        last_dollar = Max(last_dollar, fmtpos);
                    } else {
                        return false; /* non-dollar conversion spec */
                    }
                }
                b's' | b'p' => {
                    if fmtpos != 0 {
                        if *at.offset(fmtpos as isize) != ATYPE_NONE
                            && *at.offset(fmtpos as isize) != ATYPE_CHARPTR
                        {
                            return false;
                        }
                        *at.offset(fmtpos as isize) = ATYPE_CHARPTR;
                        last_dollar = Max(last_dollar, fmtpos);
                    } else {
                        return false; /* non-dollar conversion spec */
                    }
                }
                b'e' | b'E' | b'f' | b'g' | b'G' => {
                    if fmtpos != 0 {
                        if *at.offset(fmtpos as isize) != ATYPE_NONE
                            && *at.offset(fmtpos as isize) != ATYPE_DOUBLE
                        {
                            return false;
                        }
                        *at.offset(fmtpos as isize) = ATYPE_DOUBLE;
                        last_dollar = Max(last_dollar, fmtpos);
                    } else {
                        return false; /* non-dollar conversion spec */
                    }
                }
                b'm' | b'%' => {}
                _ => {
                    return false; /* bogus format string */
                }
            }
            break;
        }

        /*
         * If we finish the spec with afterstar still set, there's a
         * non-dollar star in there.
         */
        if afterstar {
            return false; /* non-dollar conversion spec */
        }
    }

    /*
     * Format appears valid so far, so collect the arguments in physical
     * order.  (Since we rejected any non-dollar specs that would have
     * collected arguments, we know that dopr() hasn't collected any yet.)
     */
    i = 1;
    while i <= last_dollar {
        match *at.offset(i as isize) {
            ATYPE_NONE => {
                return false;
            }
            ATYPE_INT => {
                (*argvalues.offset(i as isize)).i = args.next_arg::<c_int>();
            }
            ATYPE_LONG => {
                (*argvalues.offset(i as isize)).l = args.next_arg::<c_long>();
            }
            ATYPE_LONGLONG => {
                (*argvalues.offset(i as isize)).ll = args.next_arg::<c_longlong>();
            }
            ATYPE_DOUBLE => {
                (*argvalues.offset(i as isize)).d = args.next_arg::<f64>();
            }
            ATYPE_CHARPTR => {
                (*argvalues.offset(i as isize)).cptr = args.next_arg::<*mut c_char>();
            }
        }
        i += 1;
    }

    true
}

unsafe fn fmtstr(
    value: *const c_char,
    leftjust: c_int,
    minlen: c_int,
    maxwidth: c_int,
    pointflag: c_int,
    target: *mut PrintfTarget,
) {
    let mut padlen: c_int;
    let vallen: c_int; /* amount to pad */

    /*
     * If a maxwidth (precision) is specified, we must not fetch more bytes
     * than that.
     */
    if pointflag != 0 {
        vallen = strnlen(value, maxwidth as usize) as c_int;
    } else {
        vallen = strlen(value) as c_int;
    }

    padlen = compute_padlen(minlen, vallen, leftjust);

    if padlen > 0 {
        dopr_outchmulti(b' ' as c_int, padlen, target);
        padlen = 0;
    }

    dostr(value, vallen, target);

    trailing_pad(padlen, target);
}

unsafe fn fmtptr(value: *const c_void, target: *mut PrintfTarget) {
    let vallen: c_int;
    let mut convert: [c_char; 64] = [0; 64]; /* uninitialized in the C */

    /* we rely on regular C library's snprintf to do the basic conversion */
    vallen = snprintf(
        convert.as_mut_ptr(),
        size_of::<[c_char; 64]>(),
        c"%p".as_ptr(),
        value,
    );
    if vallen < 0 {
        (*target).failed = true;
    } else {
        dostr(convert.as_ptr(), vallen, target);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn fmtint(
    value: c_longlong,
    type_: c_char,
    forcesign: c_int,
    leftjust: c_int,
    minlen: c_int,
    zpad: c_int,
    precision: c_int,
    pointflag: c_int,
    target: *mut PrintfTarget,
) {
    let mut uvalue: c_ulonglong;
    let base: c_int;
    let dosign: c_int;
    let mut cvt: *const c_char = c"0123456789abcdef".as_ptr();
    let mut signvalue: c_int = 0;
    let mut convert: [c_char; 64] = [0; 64]; /* uninitialized in the C */
    let mut vallen: c_int = 0;
    let mut padlen: c_int; /* amount to pad */
    let zeropad: c_int; /* extra leading zeroes */

    match type_ as u8 {
        b'd' | b'i' => {
            base = 10;
            dosign = 1;
        }
        b'o' => {
            base = 8;
            dosign = 0;
        }
        b'u' => {
            base = 10;
            dosign = 0;
        }
        b'x' => {
            base = 16;
            dosign = 0;
        }
        b'X' => {
            cvt = c"0123456789ABCDEF".as_ptr();
            base = 16;
            dosign = 0;
        }
        _ => {
            return; /* keep compiler quiet */
        }
    }

    /* disable MSVC warning about applying unary minus to an unsigned value */
    /* Handle +/- */
    if dosign != 0 && adjust_sign((value < 0) as c_int, forcesign, &raw mut signvalue) != 0 {
        uvalue = (value as c_ulonglong).wrapping_neg();
    } else {
        uvalue = value as c_ulonglong;
    }

    /*
     * SUS: the result of converting 0 with an explicit precision of 0 is no
     * characters
     */
    if value == 0 && pointflag != 0 && precision == 0 {
        vallen = 0;
    } else {
        /*
         * Convert integer to string.  We special-case each of the possible
         * base values so as to avoid general-purpose divisions.  On most
         * machines, division by a fixed constant can be done much more
         * cheaply than a general divide.
         *
         * (vallen is at most 22, the octal digits of a 64-bit value, so the
         * index stays inside convert[].)
         */
        if base == 10 {
            loop {
                vallen += 1;
                convert[size_of::<[c_char; 64]>() - vallen as usize] =
                    *cvt.add((uvalue % 10) as usize);
                uvalue /= 10;
                if uvalue == 0 {
                    break;
                }
            }
        } else if base == 16 {
            loop {
                vallen += 1;
                convert[size_of::<[c_char; 64]>() - vallen as usize] =
                    *cvt.add((uvalue % 16) as usize);
                uvalue /= 16;
                if uvalue == 0 {
                    break;
                }
            }
        } else {
            /* base == 8 */
            loop {
                vallen += 1;
                convert[size_of::<[c_char; 64]>() - vallen as usize] =
                    *cvt.add((uvalue % 8) as usize);
                uvalue /= 8;
                if uvalue == 0 {
                    break;
                }
            }
        }
    }

    zeropad = Max(0, precision.wrapping_sub(vallen));

    padlen = compute_padlen(minlen, vallen.wrapping_add(zeropad), leftjust);

    leading_pad(zpad, signvalue, &raw mut padlen, target);

    if zeropad > 0 {
        dopr_outchmulti(b'0' as c_int, zeropad, target);
    }

    dostr(
        convert
            .as_ptr()
            .add(size_of::<[c_char; 64]>())
            .sub(vallen as usize),
        vallen,
        target,
    );

    trailing_pad(padlen, target);
}

unsafe fn fmtchar(value: c_int, leftjust: c_int, minlen: c_int, target: *mut PrintfTarget) {
    let mut padlen: c_int; /* amount to pad */

    padlen = compute_padlen(minlen, 1, leftjust);

    if padlen > 0 {
        dopr_outchmulti(b' ' as c_int, padlen, target);
        padlen = 0;
    }

    dopr_outch(value, target);

    trailing_pad(padlen, target);
}

#[allow(clippy::too_many_arguments)]
unsafe fn fmtfloat(
    mut value: f64,
    type_: c_char,
    forcesign: c_int,
    leftjust: c_int,
    minlen: c_int,
    zpad: c_int,
    mut precision: c_int,
    pointflag: c_int,
    target: *mut PrintfTarget,
) {
    let mut signvalue: c_int = 0;
    let prec: c_int;
    let vallen: c_int;
    let mut fmt: [c_char; 8] = [0; 8]; /* uninitialized in the C */
    let mut convert: [c_char; 1024] = [0; 1024]; /* uninitialized in the C */
    let mut zeropadlen: c_int = 0; /* amount to pad with zeroes */
    let mut padlen: c_int; /* amount to pad with spaces */

    'fail: {
        /*
         * We rely on the regular C library's snprintf to do the basic conversion,
         * then handle padding considerations here.
         *
         * The dynamic range of "double" is about 1E+-308 for IEEE math, and not
         * too wildly more than that with other hardware.  In "f" format, snprintf
         * could therefore generate at most 308 characters to the left of the
         * decimal point; while we need to allow the precision to get as high as
         * 308+17 to ensure that we don't truncate significant digits from very
         * small values.  To handle both these extremes, we use a buffer of 1024
         * bytes and limit requested precision to 350 digits; this should prevent
         * buffer overrun even with non-IEEE math.  If the original precision
         * request was more than 350, separately pad with zeroes.
         *
         * We handle infinities and NaNs specially to ensure platform-independent
         * output.
         */
        if precision < 0 {
            /* cover possible overflow of "accum" */
            precision = 0;
        }
        prec = Min(precision, 350);

        if isnan(value) != 0 {
            strcpy(convert.as_mut_ptr(), c"NaN".as_ptr());
            vallen = 3;
            /* no zero padding, regardless of precision spec */
        } else {
            /*
             * Handle sign (NaNs have no sign, so we don't do this in the case
             * above).  "value < 0.0" will not be true for IEEE minus zero, so we
             * detect that by looking for the case where value equals 0.0
             * according to == but not according to memcmp.
             */
            static dzero: f64 = 0.0;

            if adjust_sign(
                (value < 0.0
                    || (value == 0.0
                        && memcmp(
                            (&raw const value) as *const c_void,
                            (&raw const dzero) as *const c_void,
                            size_of::<f64>(),
                        ) != 0)) as c_int,
                forcesign,
                &raw mut signvalue,
            ) != 0
            {
                value = -value;
            }

            if isinf(value) != 0 {
                strcpy(convert.as_mut_ptr(), c"Infinity".as_ptr());
                vallen = 8;
                /* no zero padding, regardless of precision spec */
            } else if pointflag != 0 {
                zeropadlen = precision - prec;
                fmt[0] = b'%' as c_char;
                fmt[1] = b'.' as c_char;
                fmt[2] = b'*' as c_char;
                fmt[3] = type_;
                fmt[4] = b'\0' as c_char;
                /* the C library's snprintf: "%.*<type>" takes an int and a double */
                vallen = snprintf(
                    convert.as_mut_ptr(),
                    size_of::<[c_char; 1024]>(),
                    fmt.as_ptr(),
                    prec,
                    value,
                );
            } else {
                fmt[0] = b'%' as c_char;
                fmt[1] = type_;
                fmt[2] = b'\0' as c_char;
                /* the C library's snprintf: "%<type>" takes a double */
                vallen = snprintf(
                    convert.as_mut_ptr(),
                    size_of::<[c_char; 1024]>(),
                    fmt.as_ptr(),
                    value,
                );
            }
            if vallen < 0 {
                break 'fail;
            }
        }

        padlen = compute_padlen(minlen, vallen.wrapping_add(zeropadlen), leftjust);

        leading_pad(zpad, signvalue, &raw mut padlen, target);

        if zeropadlen > 0 {
            /* If 'e' or 'E' format, inject zeroes before the exponent */
            let mut epos: *mut c_char = strrchr(convert.as_ptr(), b'e' as c_int);

            if epos.is_null() {
                epos = strrchr(convert.as_ptr(), b'E' as c_int);
            }
            if !epos.is_null() {
                /* pad before exponent */
                dostr(
                    convert.as_ptr(),
                    epos.offset_from(convert.as_ptr()) as c_int,
                    target,
                );
                dopr_outchmulti(b'0' as c_int, zeropadlen, target);
                dostr(
                    epos,
                    vallen - epos.offset_from(convert.as_ptr()) as c_int,
                    target,
                );
            } else {
                /* no exponent, pad after the digits */
                dostr(convert.as_ptr(), vallen, target);
                dopr_outchmulti(b'0' as c_int, zeropadlen, target);
            }
        } else {
            /* no zero padding, just emit the number as-is */
            dostr(convert.as_ptr(), vallen, target);
        }

        trailing_pad(padlen, target);
        return;
    }

    /* fail: */
    (*target).failed = true;
}

/*
 * Nonstandard entry point to print a double value efficiently.
 *
 * This is approximately equivalent to strfromd(), but has an API more
 * adapted to what float8out() wants.  The behavior is like snprintf()
 * with a format of "%.ng", where n is the specified precision.
 * However, the target buffer must be nonempty (i.e. count > 0), and
 * the precision is silently bounded to a sane range.
 */
#[unsafe(no_mangle)]
#[allow(clippy::manual_clamp)] /* the C's if/else on precision */
pub unsafe extern "C" fn pg_strfromd(
    str: *mut c_char,
    count: usize,
    mut precision: c_int,
    mut value: f64,
) -> c_int {
    let mut target: PrintfTarget = core::mem::zeroed(); /* uninitialized in the C */
    let mut signvalue: c_int = 0;
    let vallen: c_int;
    let mut fmt: [c_char; 8] = [0; 8]; /* uninitialized in the C */
    let mut convert: [c_char; 64] = [0; 64]; /* uninitialized in the C */

    /* Set up the target like pg_snprintf, but require nonempty buffer */
    Assert!(count > 0);
    target.bufptr = str;
    target.bufstart = target.bufptr;
    target.bufend = str.add(count).sub(1);
    target.stream = core::ptr::null_mut();
    target.nchars = 0;
    target.failed = false;

    'fail: {
        /*
         * We bound precision to a reasonable range; the combination of this and
         * the knowledge that we're using "g" format without padding allows the
         * convert[] buffer to be reasonably small.
         */
        if precision < 1 {
            precision = 1;
        } else if precision > 32 {
            precision = 32;
        }

        /*
         * The rest is just an inlined version of the fmtfloat() logic above,
         * simplified using the knowledge that no padding is wanted.
         */
        if isnan(value) != 0 {
            strcpy(convert.as_mut_ptr(), c"NaN".as_ptr());
            vallen = 3;
        } else {
            static dzero: f64 = 0.0;

            if value < 0.0
                || (value == 0.0
                    && memcmp(
                        (&raw const value) as *const c_void,
                        (&raw const dzero) as *const c_void,
                        size_of::<f64>(),
                    ) != 0)
            {
                signvalue = b'-' as c_int;
                value = -value;
            }

            if isinf(value) != 0 {
                strcpy(convert.as_mut_ptr(), c"Infinity".as_ptr());
                vallen = 8;
            } else {
                fmt[0] = b'%' as c_char;
                fmt[1] = b'.' as c_char;
                fmt[2] = b'*' as c_char;
                fmt[3] = b'g' as c_char;
                fmt[4] = b'\0' as c_char;
                /* the C library's snprintf: "%.*g" takes an int and a double */
                vallen = snprintf(
                    convert.as_mut_ptr(),
                    size_of::<[c_char; 64]>(),
                    fmt.as_ptr(),
                    precision,
                    value,
                );
                if vallen < 0 {
                    target.failed = true;
                    break 'fail;
                }
            }
        }

        if signvalue != 0 {
            dopr_outch(signvalue, &raw mut target);
        }

        dostr(convert.as_ptr(), vallen, &raw mut target);
    }

    /* fail: */
    *(target.bufptr) = b'\0' as c_char;
    if target.failed {
        -1
    } else {
        (target.bufptr.offset_from(target.bufstart) + target.nchars as isize) as c_int
    }
}

unsafe fn dostr(mut str: *const c_char, mut slen: c_int, target: *mut PrintfTarget) {
    /* fast path for common case of slen == 1 */
    if slen == 1 {
        dopr_outch(*str as c_int, target);
        return;
    }

    while slen > 0 {
        let mut avail: c_int;

        if !(*target).bufend.is_null() {
            avail = (*target).bufend.offset_from((*target).bufptr) as c_int;
        } else {
            avail = slen;
        }
        if avail <= 0 {
            /* buffer full, can we dump to stream? */
            if (*target).stream.is_null() {
                (*target).nchars = (*target).nchars.wrapping_add(slen); /* no, lose the data */
                return;
            }
            flushbuffer(target);
            continue;
        }
        avail = Min(avail, slen);
        memmove(
            (*target).bufptr as *mut c_void,
            str as *const c_void,
            avail as usize,
        );
        (*target).bufptr = (*target).bufptr.offset(avail as isize);
        str = str.offset(avail as isize);
        slen -= avail;
    }
}

unsafe fn dopr_outch(c: c_int, target: *mut PrintfTarget) {
    if !(*target).bufend.is_null() && (*target).bufptr >= (*target).bufend {
        /* buffer full, can we dump to stream? */
        if (*target).stream.is_null() {
            (*target).nchars = (*target).nchars.wrapping_add(1); /* no, lose the data */
            return;
        }
        flushbuffer(target);
    }
    *(*target).bufptr = c as c_char;
    (*target).bufptr = (*target).bufptr.add(1);
}

unsafe fn dopr_outchmulti(c: c_int, mut slen: c_int, target: *mut PrintfTarget) {
    /* fast path for common case of slen == 1 */
    if slen == 1 {
        dopr_outch(c, target);
        return;
    }

    while slen > 0 {
        let mut avail: c_int;

        if !(*target).bufend.is_null() {
            avail = (*target).bufend.offset_from((*target).bufptr) as c_int;
        } else {
            avail = slen;
        }
        if avail <= 0 {
            /* buffer full, can we dump to stream? */
            if (*target).stream.is_null() {
                (*target).nchars = (*target).nchars.wrapping_add(slen); /* no, lose the data */
                return;
            }
            flushbuffer(target);
            continue;
        }
        avail = Min(avail, slen);
        memset((*target).bufptr as *mut c_void, c, avail as usize);
        (*target).bufptr = (*target).bufptr.offset(avail as isize);
        slen -= avail;
    }
}

unsafe fn adjust_sign(is_negative: c_int, forcesign: c_int, signvalue: *mut c_int) -> c_int {
    if is_negative != 0 {
        *signvalue = b'-' as c_int;
        return true as c_int;
    } else if forcesign != 0 {
        *signvalue = b'+' as c_int;
    }
    false as c_int
}

fn compute_padlen(minlen: c_int, vallen: c_int, leftjust: c_int) -> c_int {
    let mut padlen: c_int;

    padlen = minlen.wrapping_sub(vallen);
    if padlen < 0 {
        padlen = 0;
    }
    if leftjust != 0 {
        padlen = -padlen;
    }
    padlen
}

unsafe fn leading_pad(
    zpad: c_int,
    mut signvalue: c_int,
    padlen: *mut c_int,
    target: *mut PrintfTarget,
) {
    let maxpad: c_int;

    if *padlen > 0 && zpad != 0 {
        if signvalue != 0 {
            dopr_outch(signvalue, target);
            *padlen -= 1;
            signvalue = 0;
        }
        if *padlen > 0 {
            dopr_outchmulti(zpad, *padlen, target);
            *padlen = 0;
        }
    }
    maxpad = (signvalue != 0) as c_int;
    if *padlen > maxpad {
        dopr_outchmulti(b' ' as c_int, *padlen - maxpad, target);
        *padlen = maxpad;
    }
    if signvalue != 0 {
        dopr_outch(signvalue, target);
        if *padlen > 0 {
            *padlen -= 1;
        } else if *padlen < 0 {
            *padlen += 1;
        }
    }
}

unsafe fn trailing_pad(padlen: c_int, target: *mut PrintfTarget) {
    if padlen < 0 {
        dopr_outchmulti(b' ' as c_int, -padlen, target);
    }
}

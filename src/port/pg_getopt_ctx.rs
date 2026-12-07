/*-------------------------------------------------------------------------
 *
 * pg_getopt_ctx.rs
 *    Thread-safe implementation of getopt()
 *
 * Copyright (c) 1987, 1993, 1994
 *	The Regents of the University of California.  All rights reserved.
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
 *
 * IDENTIFICATION
 *    src/port/pg_getopt_ctx.rs
 *
 * Ported from pg_getopt_ctx.c.  The C file stays in the tree for the
 * frontend programs that compile it (port/DECISIONS.md, 3); the server
 * links this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::null_mut;

use pg_sys::libc::{stderr, strchr};
use pg_sys::*;

pg_check_decl!(pg_getopt_start(_, _, _, _));
pg_check_decl!(pg_getopt_next(_));

/* #define BADCH	(int)'?' */
const BADCH: c_int = b'?' as c_int;
/* #define BADARG	(int)':' */
const BADARG: c_int = b':' as c_int;

/*
 * #define EMSG	""
 *
 * A string literal stored into the char * member place, which is only
 * read through it.
 */
#[inline(always)]
fn EMSG() -> *mut c_char {
    c"".as_ptr() as *mut c_char
}

/*
 * Start parsing argc/argv argument vector.
 *
 * This is a re-entrant version of the standard library getopt(3) function.
 * To use, first call pg_getopt_start() to initialize the state, and then call
 * pg_getopt_next() until it returns -1.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_getopt_start(
    ctx: *mut pg_getopt_ctx,
    nargc: c_int,
    nargv: *const *mut c_char,
    ostr: *const c_char,
) {
    (*ctx).nargc = nargc;
    (*ctx).nargv = nargv;
    (*ctx).ostr = ostr;

    (*ctx).optind = 1;
    (*ctx).optarg = null_mut();
    (*ctx).opterr = 1; /* Caller may clear this after the call */
    (*ctx).optopt = 0;

    (*ctx).place = EMSG(); /* option letter processing */
}

/*
 * Parse next option in argc/argv argument vector
 */
/*
 * optind is bounded by nargc where it indexes nargv, and is incremented
 * once per argument consumed, so the plain increments cannot overflow.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_getopt_next(ctx: *mut pg_getopt_ctx) -> c_int {
    let mut oli: *const c_char; /* option letter list index */

    if *(*ctx).place == 0 {
        /* update scanning pointer */
        if (*ctx).optind >= (*ctx).nargc || {
            (*ctx).place = *(*ctx).nargv.offset((*ctx).optind as isize);
            *(*ctx).place != b'-' as c_char
        } {
            (*ctx).place = EMSG();
            return -1;
        }
        if *(*ctx).place.offset(1) != 0
            && {
                (*ctx).place = (*ctx).place.add(1);
                *(*ctx).place == b'-' as c_char
            }
            && *(*ctx).place.offset(1) == b'\0' as c_char
        {
            /* found "--" */
            (*ctx).optind += 1;
            (*ctx).place = EMSG();
            return -1;
        }
    } /* option letter okay? */
    if {
        (*ctx).optopt = *(*ctx).place as c_int;
        (*ctx).place = (*ctx).place.add(1);
        (*ctx).optopt == b':' as c_int
    } || {
        oli = strchr((*ctx).ostr, (*ctx).optopt);
        oli.is_null()
    } {
        /*
         * if the user didn't specify '-' as an option, assume it means -1.
         */
        if (*ctx).optopt == b'-' as c_int {
            (*ctx).place = EMSG();
            return -1;
        }
        if *(*ctx).place == 0 {
            (*ctx).optind += 1;
        }
        if (*ctx).opterr != 0 && *(*ctx).ostr != b':' as c_char {
            let _ = fprintf!(stderr, "illegal option -- %c\n", (*ctx).optopt);
        }
        return BADCH;
    }
    oli = oli.add(1);
    if *oli != b':' as c_char {
        /* don't need argument */
        (*ctx).optarg = null_mut();
        if *(*ctx).place == 0 {
            (*ctx).optind += 1;
        }
    } else {
        /* need an argument */
        if *(*ctx).place != 0 {
            /* no white space */
            (*ctx).optarg = (*ctx).place;
        } else if (*ctx).nargc <= {
            (*ctx).optind += 1;
            (*ctx).optind
        } {
            /* no arg */
            (*ctx).place = EMSG();
            if *(*ctx).ostr == b':' as c_char {
                return BADARG;
            }
            if (*ctx).opterr != 0 {
                let _ = fprintf!(stderr, "option requires an argument -- %c\n", (*ctx).optopt);
            }
            return BADCH;
        } else {
            /* white space */
            (*ctx).optarg = *(*ctx).nargv.offset((*ctx).optind as isize);
        }
        (*ctx).place = EMSG();
        (*ctx).optind += 1;
    }
    (*ctx).optopt /* dump back option letter */
}

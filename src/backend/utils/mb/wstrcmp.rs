/*
 * src/backend/utils/mb/wstrcmp.rs
 *
 * Ported from wstrcmp.c.
 *
 *-
 * Copyright (c) 1990, 1993
 *	The Regents of the University of California.  All rights reserved.
 *
 * This code is derived from software contributed to Berkeley by
 * Chris Torek.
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
 */
/* can be used in either frontend or backend */
/*
 * The C includes postgres_fe.h and mb/pg_wchar.h here; their declarations
 * come from pg_sys.  The file is compiled into the backend only.
 */

use core::ffi::{c_char, c_int, c_uchar};

use pg_sys::*;

pg_check_decl!(pg_char_and_wchar_strcmp(_, _));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_char_and_wchar_strcmp(
    mut s1: *const c_char,
    mut s2: *const pg_wchar,
) -> c_int {
    loop {
        /*
         * while ((pg_wchar) *s1 == *s2++): the char is converted to pg_wchar
         * from c_char, so it is sign-extended where char is signed and
         * zero-extended where it is unsigned, as in the C.
         */
        s2 = s2.offset(1);
        if *s1 as pg_wchar != *s2.offset(-1) {
            break;
        }
        /* if (*s1++ == 0) */
        s1 = s1.offset(1);
        if *s1.offset(-1) as c_int == 0 {
            return 0;
        }
    }
    /*
     * *(const unsigned char *) s1 - *(const pg_wchar *) (s2 - 1): the
     * unsigned char is promoted to int and converted to unsigned int; the
     * subtraction is in unsigned int, and the result is converted to int.
     */
    (*(s1 as *const c_uchar) as c_int as pg_wchar).wrapping_sub(*s2.offset(-1)) as c_int
}

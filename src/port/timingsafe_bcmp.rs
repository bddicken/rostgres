/*
 * src/port/timingsafe_bcmp.rs
 *
 *	$OpenBSD: timingsafe_bcmp.c,v 1.3 2015/08/31 02:53:57 guenther Exp $
 *
 * Ported from timingsafe_bcmp.c.  The C file stays in the tree for the
 * frontend programs that compile it (port/DECISIONS.md, 3); the server
 * links this port.
 *
 * Meson compiles the C only where the C library has no timingsafe_bcmp()
 * (!HAVE_TIMINGSAFE_BCMP: Linux here, not macOS); crate.rs declares this
 * module under the same cfg.  Both builds here have OpenSSL (USE_SSL), so
 * the server's build calls CRYPTO_memcmp(); the loop of the other arm was
 * compiled and disassembled in the side by side test, with its cfg forced.
 */

/*
 * Copyright (c) 2010 Damien Miller.  All rights reserved.
 *
 * Permission to use, copy, modify, and distribute this software for any
 * purpose with or without fee is hereby granted, provided that the above
 * copyright notice and this permission notice appear in all copies.
 *
 * THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
 * WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
 * MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
 * ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
 * WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
 * ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
 * OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
 */

#[cfg(not(USE_SSL))]
use core::ffi::c_uchar;
use core::ffi::{c_int, c_void};

use pg_sys::*;

pg_check_decl!(timingsafe_bcmp(_, _, _));

/*
 * #ifdef USE_SSL
 * #include <openssl/crypto.h>
 * #endif
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timingsafe_bcmp(b1: *const c_void, b2: *const c_void, n: usize) -> c_int {
    /* #ifdef USE_SSL */
    #[cfg(USE_SSL)]
    {
        CRYPTO_memcmp(b1, b2, n)
    }
    /* #else */
    #[cfg(not(USE_SSL))]
    {
        let mut n = n;
        let mut p1: *const c_uchar = b1 as *const c_uchar;
        let mut p2: *const c_uchar = b2 as *const c_uchar;
        let mut ret: c_int = 0;

        /* for (; n > 0; n--) ret |= *p1++ ^ *p2++; (unsigned chars, promoted to int) */
        while n > 0 {
            ret |= *p1 as c_int ^ *p2 as c_int;
            p1 = p1.add(1);
            p2 = p2.add(1);
            n -= 1;
        }
        (ret != 0) as c_int
    }
    /* #endif */
}

/*
 * Copyright (c) 2004 by Internet Systems Consortium, Inc. ("ISC")
 * Copyright (c) 1996,1999 by Internet Software Consortium.
 *
 * Permission to use, copy, modify, and distribute this software for any
 * purpose with or without fee is hereby granted, provided that the above
 * copyright notice and this permission notice appear in all copies.
 *
 * THE SOFTWARE IS PROVIDED "AS IS" AND ISC DISCLAIMS ALL WARRANTIES
 * WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
 * MERCHANTABILITY AND FITNESS.  IN NO EVENT SHALL ISC BE LIABLE FOR
 * ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
 * WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
 * ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT
 * OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
 *
 *	  src/port/inet_net_ntop.rs
 *
 * Ported from inet_net_ntop.c.  The C file stays in the tree for the
 * frontend programs that compile it (port/DECISIONS.md, 3); the server
 * links this port.
 */

/*
 * #if defined(LIBC_SCCS) && !defined(lint)
 * static const char rcsid[] = "Id: inet_net_ntop.c,v 1.1.2.2 2004/03/09 09:17:27 marka Exp $";
 * #endif
 *
 * (Nothing defines LIBC_SCCS.)
 */

/* #ifndef FRONTEND: postgres.h */
/* #else */
// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
/* #endif */

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::ptr::null_mut;

use pg_sys::libc::{EAFNOSUPPORT, EINVAL, EMSGSIZE, errno, memset, strcpy, strlen};
use pg_sys::*;

/* #ifndef FRONTEND: utils/inet.h (PGSQL_AF_INET, PGSQL_AF_INET6) */
/* #else */
// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
/* #endif */

pg_check_decl!(pg_inet_net_ntop(_, _, _, _, _));

/* #define NS_IN6ADDRSZ 16 */
const NS_IN6ADDRSZ: c_int = 16;
/* #define NS_INT16SZ 2 */
const NS_INT16SZ: c_int = 2;

/*
 * #ifdef SPRINTF_CHAR
 * #define SPRINTF(x) strlen(sprintf/ **\/x)
 * #else
 * #define SPRINTF(x) ((size_t)sprintf x)
 * #endif
 *
 * Nothing defines SPRINTF_CHAR; sprintf is port.h's pg_sprintf, the
 * sprintf! macro, whose int result each use converts to size_t.
 */

/*
 * char *
 * pg_inet_net_ntop(af, src, bits, dst, size)
 *	convert host/network address from network to presentation format.
 *	"src"'s size is determined from its "af".
 * return:
 *	pointer to dst, or NULL if an error occurred (check errno).
 * note:
 *	192.5.5.1/28 has a nonzero host part, which means it isn't a network
 *	as called for by pg_inet_net_pton() but it can be a host address with
 *	an included netmask.
 * author:
 *	Paul Vixie (ISC), October 1998
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_inet_net_ntop(
    af: c_int,
    src: *const c_void,
    bits: c_int,
    dst: *mut c_char,
    size: usize,
) -> *mut c_char {
    /*
     * We need to cover both the address family constants used by the PG inet
     * type (PGSQL_AF_INET and PGSQL_AF_INET6) and those used by the system
     * libraries (AF_INET and AF_INET6).  We can safely assume PGSQL_AF_INET
     * == AF_INET, but the INET6 constants are very likely to be different.
     */
    /*
     * "#if AF_INET6 != PGSQL_AF_INET6 / case AF_INET6: / #endif": the
     * constants differ on every platform (30 on macOS, 10 in glibc, against
     * 3), which the assertion checks; the case is then always there.
     */
    const _: () = assert!(AF_INET6 != PGSQL_AF_INET6);
    match af {
        PGSQL_AF_INET => inet_net_ntop_ipv4(src as *const c_uchar, bits, dst, size),
        PGSQL_AF_INET6 | AF_INET6 => inet_net_ntop_ipv6(src as *const c_uchar, bits, dst, size),
        _ => {
            *errno() = EAFNOSUPPORT;
            null_mut()
        }
    }
}

/*
 * static char *
 * inet_net_ntop_ipv4(src, bits, dst, size)
 *	convert IPv4 network address from network to presentation format.
 *	"src"'s size is determined from its "af".
 * return:
 *	pointer to dst, or NULL if an error occurred (check errno).
 * note:
 *	network byte order assumed.  this means 192.5.5.240/28 has
 *	0b11110000 in its fourth octet.
 * author:
 *	Paul Vixie (ISC), October 1998
 */
unsafe fn inet_net_ntop_ipv4(
    mut src: *const c_uchar,
    bits: c_int,
    mut dst: *mut c_char,
    mut size: usize,
) -> *mut c_char {
    let odst: *mut c_char = dst;
    let mut t: *mut c_char;
    let len: c_int = 4;
    let mut b: c_int;

    if bits < 0 || bits > 32 {
        *errno() = EINVAL;
        return null_mut();
    }

    'emsgsize: {
        /* Always format all four octets, regardless of mask length. */
        b = len;
        while b > 0 {
            if size <= b".255\0".len() {
                break 'emsgsize;
            }
            t = dst;
            if dst != odst {
                *dst = b'.' as c_char;
                dst = dst.add(1);
            }
            dst = dst.add(sprintf!(dst, "%u", *src as c_uint) as usize);
            src = src.add(1);
            size = size.wrapping_sub(dst.offset_from(t) as usize);
            b -= 1;
        }

        /* don't print masklen if 32 bits */
        if bits != 32 {
            if size <= b"/32\0".len() {
                break 'emsgsize;
            }
            dst = dst.add(sprintf!(dst, "/%u", bits as c_uint) as usize);
        }

        let _ = dst;
        return odst;
    }

    /* emsgsize: */
    *errno() = EMSGSIZE;
    null_mut()
}

unsafe fn decoct(
    mut src: *const c_uchar,
    bytes: c_int,
    mut dst: *mut c_char,
    mut size: usize,
) -> c_int {
    let odst: *mut c_char = dst;
    let mut t: *mut c_char;
    let mut b: c_int;

    b = 1;
    while b <= bytes {
        if size <= b"255.\0".len() {
            return 0;
        }
        t = dst;
        dst = dst.add(sprintf!(dst, "%u", *src as c_uint) as usize);
        src = src.add(1);
        if b != bytes {
            *dst = b'.' as c_char;
            dst = dst.add(1);
            *dst = b'\0' as c_char;
        }
        size = size.wrapping_sub(dst.offset_from(t) as usize);
        b += 1;
    }
    /* the ptrdiff_t is converted to the int result */
    dst.offset_from(odst) as c_int
}

/* struct { int base, len; } best, cur; */
#[derive(Clone, Copy)]
struct run {
    base: c_int,
    len: c_int,
}

/* sizeof "ffff:ffff:ffff:ffff:ffff:ffff:255.255.255.255/128" */
const TMP_SIZE: usize = b"ffff:ffff:ffff:ffff:ffff:ffff:255.255.255.255/128\0".len();

unsafe fn inet_net_ntop_ipv6(
    src: *const c_uchar,
    bits: c_int,
    dst: *mut c_char,
    size: usize,
) -> *mut c_char {
    /*
     * Note that int32_t and int16_t need only be "at least" large enough to
     * contain a value of the specified size.  On some systems, like Crays,
     * there is no such thing as an integer variable with 16 bits. Keep this
     * in mind if you think this function should have been coded to use
     * pointer overlays.  All the world's not a VAX.
     */
    let mut tmp: [c_char; TMP_SIZE] = [0; TMP_SIZE]; /* uninitialized in the C */
    let mut tp: *mut c_char;
    let mut best: run = run { base: 0, len: 0 }; /* uninitialized in the C */
    let mut cur: run = run { base: 0, len: 0 }; /* uninitialized in the C */
    let mut words: [c_uint; (NS_IN6ADDRSZ / NS_INT16SZ) as usize] =
        [0; (NS_IN6ADDRSZ / NS_INT16SZ) as usize]; /* uninitialized in the C */
    let mut i: c_int;

    if (bits < -1) || (bits > 128) {
        *errno() = EINVAL;
        return null_mut();
    }

    /*
     * Preprocess: Copy the input (bytewise) array into a wordwise array. Find
     * the longest run of 0x00's in src[] for :: shorthanding.
     */
    memset(
        words.as_mut_ptr() as *mut c_void,
        b'\0' as c_int,
        size_of_val(&words),
    );
    i = 0;
    while i < NS_IN6ADDRSZ {
        /* the byte is promoted to int and shifted there, then or-ed in */
        words[(i / 2) as usize] |=
            ((*src.offset(i as isize) as c_int) << ((1 - (i % 2)) << 3)) as c_uint;
        i += 1;
    }
    best.base = -1;
    cur.base = -1;
    best.len = 0;
    cur.len = 0;
    i = 0;
    while i < (NS_IN6ADDRSZ / NS_INT16SZ) {
        if words[i as usize] == 0 {
            if cur.base == -1 {
                cur.base = i;
                cur.len = 1;
            } else {
                cur.len += 1;
            }
        } else {
            if cur.base != -1 {
                if best.base == -1 || cur.len > best.len {
                    best = cur;
                }
                cur.base = -1;
            }
        }
        i += 1;
    }
    if cur.base != -1 {
        if best.base == -1 || cur.len > best.len {
            best = cur;
        }
    }
    if best.base != -1 && best.len < 2 {
        best.base = -1;
    }

    /*
     * Format the result.
     */
    tp = tmp.as_mut_ptr();
    i = 0;
    while i < (NS_IN6ADDRSZ / NS_INT16SZ) {
        /* Are we inside the best run of 0x00's? */
        if best.base != -1 && i >= best.base && i < (best.base + best.len) {
            if i == best.base {
                *tp = b':' as c_char;
                tp = tp.add(1);
            }
            i += 1;
            continue;
        }
        /* Are we following an initial run of 0x00s or any real hex? */
        if i != 0 {
            *tp = b':' as c_char;
            tp = tp.add(1);
        }
        /* Is this address an encapsulated IPv4? */
        if i == 6
            && best.base == 0
            && (best.len == 6
                || (best.len == 7 && words[7] != 0x0001)
                || (best.len == 5 && words[5] == 0xffff))
        {
            let n: c_int;

            n = decoct(
                src.add(12),
                4,
                tp,
                size_of_val(&tmp).wrapping_sub(tp.offset_from(tmp.as_ptr()) as usize),
            );
            if n == 0 {
                *errno() = EMSGSIZE;
                return null_mut();
            }
            tp = tp.add(strlen(tp));
            break;
        }
        tp = tp.add(sprintf!(tp, "%x", words[i as usize]) as usize);
        i += 1;
    }

    /* Was it a trailing run of 0x00's? */
    if best.base != -1 && (best.base + best.len) == (NS_IN6ADDRSZ / NS_INT16SZ) {
        *tp = b':' as c_char;
        tp = tp.add(1);
    }
    *tp = b'\0' as c_char;

    if bits != -1 && bits != 128 {
        tp = tp.add(sprintf!(tp, "/%u", bits as c_uint) as usize);
    }

    /*
     * Check for overflow, copy, and we're done.
     */
    if tp.offset_from(tmp.as_ptr()) as usize > size {
        *errno() = EMSGSIZE;
        return null_mut();
    }
    strcpy(dst, tmp.as_ptr());
    dst
}

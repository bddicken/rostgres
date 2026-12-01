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
 *	  src/backend/utils/adt/inet_cidr_ntop.rs
 *
 * Ported from inet_cidr_ntop.c.
 */

/*
 * #if defined(LIBC_SCCS) && !defined(lint)
 * static const char rcsid[] = "Id: inet_net_ntop.c,v 1.1.2.2 2004/03/09 09:17:27 marka Exp $";
 * #endif
 *
 * No Postgres build defines LIBC_SCCS, and nothing reads the string.
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::size_of_val;
use core::ptr::null_mut;

use pg_sys::libc::{
    EAFNOSUPPORT, EINVAL, EMSGSIZE, errno, memcpy, memset, strcpy, strlen, u_char, u_int,
};
use pg_sys::*;

pg_check_decl!(pg_inet_cidr_ntop(_, _, _, _, _));

/*
 * #ifdef SPRINTF_CHAR
 * #define SPRINTF(x) strlen(sprintf x)
 * #else
 * #define SPRINTF(x) ((size_t)sprintf x)
 * #endif
 *
 * SPRINTF_CHAR is for a C library whose sprintf() returns its buffer.
 * Postgres's sprintf is pg_sprintf, which returns an int, so only the second
 * definition can be compiled.  It is a macro here because it takes a format
 * string, which sprintf! checks against the arguments.
 */
macro_rules! SPRINTF {
    ($($x:tt)+) => {
        (sprintf!($($x)+) as usize)
    };
}

/*
 * char *
 * pg_inet_cidr_ntop(af, src, bits, dst, size)
 *	convert network number from network to presentation format.
 *	generates CIDR style result always.
 * return:
 *	pointer to dst, or NULL if an error occurred (check errno).
 * author:
 *	Paul Vixie (ISC), July 1996
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_inet_cidr_ntop(
    af: c_int,
    src: *const c_void,
    bits: c_int,
    dst: *mut c_char,
    size: usize,
) -> *mut c_char {
    match af {
        PGSQL_AF_INET => inet_cidr_ntop_ipv4(src as *const u_char, bits, dst, size),
        PGSQL_AF_INET6 => inet_cidr_ntop_ipv6(src as *const u_char, bits, dst, size),
        _ => {
            *errno() = EAFNOSUPPORT;
            null_mut()
        }
    }
}

/*
 * static char *
 * inet_cidr_ntop_ipv4(src, bits, dst, size)
 *	convert IPv4 network number from network to presentation format.
 *	generates CIDR style result always.
 * return:
 *	pointer to dst, or NULL if an error occurred (check errno).
 * note:
 *	network byte order assumed.  this means 192.5.5.240/28 has
 *	0b11110000 in its fourth octet.
 * author:
 *	Paul Vixie (ISC), July 1996
 */
unsafe fn inet_cidr_ntop_ipv4(
    mut src: *const u_char,
    bits: c_int,
    mut dst: *mut c_char,
    mut size: usize,
) -> *mut c_char {
    let odst: *mut c_char = dst;
    let mut t: *mut c_char;
    let m: u_int;
    let mut b: c_int;

    if bits < 0 || bits > 32 {
        *errno() = EINVAL;
        return null_mut();
    }

    /*
     * The C jumps forward to the label "emsgsize" from four places.  The
     * block below runs from here to the label; leaving it with "break" is
     * the goto.
     */
    'emsgsize: {
        if bits == 0 {
            /* sizeof "0" */
            if size < size_of_val(b"0\0") {
                break 'emsgsize;
            }
            *dst = b'0' as c_char;
            dst = dst.add(1);
            size = size.wrapping_sub(1);
            *dst = b'\0' as c_char;
        }

        /* Format whole octets. */
        b = bits / 8;
        while b > 0 {
            /* sizeof "255." */
            if size <= size_of_val(b"255.\0") {
                break 'emsgsize;
            }
            t = dst;
            /* *src is promoted to int, which is what the C passes for %u */
            dst = dst.add(SPRINTF!(dst, "%u", *src as c_int as c_uint));
            src = src.add(1);
            if b > 1 {
                *dst = b'.' as c_char;
                dst = dst.add(1);
                *dst = b'\0' as c_char;
            }
            size = size.wrapping_sub(dst.offset_from(t) as usize);
            b -= 1;
        }

        /* Format partial octet. */
        b = bits % 8;
        if b > 0 {
            /* sizeof ".255" */
            if size <= size_of_val(b".255\0") {
                break 'emsgsize;
            }
            t = dst;
            if dst != odst {
                *dst = b'.' as c_char;
                dst = dst.add(1);
            }
            /* computed in int and converted to u_int by the assignment */
            m = ((((1 as c_int) << b) - 1) << (8 - b)) as u_int;
            /* *src is promoted to int and converted to u_int for the & */
            dst = dst.add(SPRINTF!(dst, "%u", *src as c_int as u_int & m));
            size = size.wrapping_sub(dst.offset_from(t) as usize);
        }

        /* Format CIDR /width. */
        /* sizeof "/32" */
        if size <= size_of_val(b"/32\0") {
            break 'emsgsize;
        }
        #[allow(unused_assignments)] /* the C advances dst and never reads it again */
        {
            dst = dst.add(SPRINTF!(dst, "/%u", bits as c_uint));
        }
        return odst;
    }

    /* emsgsize: */
    *errno() = EMSGSIZE;
    null_mut()
}

/*
 * static char *
 * inet_cidr_ntop_ipv6(src, bits, dst, size)
 *	convert IPv6 network number from network to presentation format.
 *	generates CIDR style result always. Picks the shortest representation
 *	unless the IP is really IPv4.
 *	always prints specified number of bits (bits).
 * return:
 *	pointer to dst, or NULL if an error occurred (check errno).
 * note:
 *	network byte order assumed.  this means 192.5.5.240/28 has
 *	0x11110000 in its fourth octet.
 * author:
 *	Vadim Kogan (UCB), June 2001
 *	Original version (IPv4) by Paul Vixie (ISC), July 1996
 */

unsafe fn inet_cidr_ntop_ipv6(
    src: *const u_char,
    bits: c_int,
    dst: *mut c_char,
    size: usize,
) -> *mut c_char {
    let m: u_int;
    let b: c_int;
    let mut p: c_int;
    let mut zero_s: c_int;
    let mut zero_l: c_int;
    let mut tmp_zero_s: c_int;
    let mut tmp_zero_l: c_int;
    let mut i: c_int;
    let mut is_ipv4: c_int = 0;
    let mut inbuf: [u_char; 16] = [0; 16];
    /* char outbuf[sizeof("xxxx:xxxx:xxxx:xxxx:xxxx:xxxx:255.255.255.255/128")]; */
    let mut outbuf: [c_char; size_of_val(b"xxxx:xxxx:xxxx:xxxx:xxxx:xxxx:255.255.255.255/128\0")] =
        [0; size_of_val(b"xxxx:xxxx:xxxx:xxxx:xxxx:xxxx:255.255.255.255/128\0")];
    let mut cp: *mut c_char;
    let mut words: c_int;
    let mut s: *mut u_char;

    if bits < 0 || bits > 128 {
        *errno() = EINVAL;
        return null_mut();
    }

    /*
     * outbuf decays to a pointer here and again below, while cp is still in
     * use.  &raw mut gives that pointer without the exclusive borrow that
     * as_mut_ptr() would take, which would end cp's right to the buffer.
     */
    cp = (&raw mut outbuf).cast::<c_char>();

    if bits == 0 {
        *cp = b':' as c_char;
        cp = cp.add(1);
        *cp = b':' as c_char;
        cp = cp.add(1);
        *cp = b'\0' as c_char;
    } else {
        /* Copy src to private buffer.  Zero host part. */
        p = (bits + 7) / 8;
        memcpy(
            inbuf.as_mut_ptr() as *mut c_void,
            src as *const c_void,
            p as usize,
        );
        memset(
            inbuf.as_mut_ptr().offset(p as isize) as *mut c_void,
            0,
            (16 - p) as usize,
        );
        b = bits % 8;
        if b != 0 {
            m = (!(0 as c_int) as u_int) << (8 - b);
            /*
             * inbuf[p - 1] &= m: the byte is promoted to int, converted to
             * u_int for the &, and the result truncated on assignment.
             */
            *inbuf.as_mut_ptr().offset((p - 1) as isize) =
                (*inbuf.as_mut_ptr().offset((p - 1) as isize) as c_int as u_int & m) as u_char;
        }

        s = inbuf.as_mut_ptr();

        /* how many words need to be displayed in output */
        words = (bits + 15) / 16;
        if words == 1 {
            words = 2;
        }

        /* Find the longest substring of zero's */
        /* zero_s = zero_l = tmp_zero_s = tmp_zero_l = 0; */
        tmp_zero_l = 0;
        tmp_zero_s = tmp_zero_l;
        zero_l = tmp_zero_s;
        zero_s = zero_l;
        i = 0;
        while i < (words * 2) {
            if (*s.offset(i as isize) as c_int | *s.offset((i + 1) as isize) as c_int) == 0 {
                if tmp_zero_l == 0 {
                    tmp_zero_s = i / 2;
                }
                tmp_zero_l += 1;
            } else {
                if tmp_zero_l != 0 && zero_l < tmp_zero_l {
                    zero_s = tmp_zero_s;
                    zero_l = tmp_zero_l;
                    tmp_zero_l = 0;
                }
            }
            i += 2;
        }

        if tmp_zero_l != 0 && zero_l < tmp_zero_l {
            zero_s = tmp_zero_s;
            zero_l = tmp_zero_l;
        }

        if zero_l != words
            && zero_s == 0
            && ((zero_l == 6)
                || ((zero_l == 5 && *s.add(10) as c_int == 0xff && *s.add(11) as c_int == 0xff)
                    || (zero_l == 7 && *s.add(14) as c_int != 0 && *s.add(15) as c_int != 1)))
        {
            is_ipv4 = 1;
        }

        /* Format whole words. */
        p = 0;
        while p < words {
            if zero_l != 0 && p >= zero_s && p < zero_s + zero_l {
                /* Time to skip some zeros */
                if p == zero_s {
                    *cp = b':' as c_char;
                    cp = cp.add(1);
                }
                if p == words - 1 {
                    *cp = b':' as c_char;
                    cp = cp.add(1);
                }
                s = s.add(1);
                s = s.add(1);
                p += 1;
                continue;
            }

            if is_ipv4 != 0 && p > 5 {
                *cp = (if p == 6 { b':' } else { b'.' }) as c_char;
                cp = cp.add(1);
                cp = cp.add(SPRINTF!(cp, "%u", *s as c_int as c_uint));
                s = s.add(1);
                /* we can potentially drop the last octet */
                if p != 7 || bits > 120 {
                    *cp = b'.' as c_char;
                    cp = cp.add(1);
                    cp = cp.add(SPRINTF!(cp, "%u", *s as c_int as c_uint));
                    s = s.add(1);
                }
            } else {
                if cp != (&raw mut outbuf).cast::<c_char>() {
                    *cp = b':' as c_char;
                    cp = cp.add(1);
                }
                /* an int expression, which is what the C passes for %x */
                cp = cp.add(SPRINTF!(
                    cp,
                    "%x",
                    (*s as c_int * 256 + *s.add(1) as c_int) as c_uint
                ));
                s = s.add(2);
            }
            p += 1;
        }
    }
    /* Format CIDR /width. */
    let _ = SPRINTF!(cp, "/%u", bits as c_uint);
    /* As in inet_cidr_ntop_ipv4, leaving this block is "goto emsgsize". */
    'emsgsize: {
        if strlen(outbuf.as_ptr()) + 1 > size {
            break 'emsgsize;
        }
        strcpy(dst, outbuf.as_ptr());

        return dst;
    }

    /* emsgsize: */
    *errno() = EMSGSIZE;
    null_mut()
}

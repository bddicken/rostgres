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
 *	  src/backend/utils/adt/inet_net_pton.rs
 *
 * Ported from inet_net_pton.c.
 */

/*
 * #if defined(LIBC_SCCS) && !defined(lint)
 * static const char rcsid[] = "Id: inet_net_pton.c,v 1.4.2.3 2004/03/17 00:40:11 marka Exp $";
 * #endif
 *
 * No Postgres build defines LIBC_SCCS, and nothing reads the string.
 */

use core::ffi::{CStr, c_char, c_int, c_uchar, c_void};
use core::ptr::null_mut;

use pg_sys::libc::{
    EAFNOSUPPORT, EMSGSIZE, ENOENT, assert, errno, isdigit, isxdigit, memcpy, memset, strchr,
    u_char, u_int,
};
use pg_sys::*;

pg_check_decl!(pg_inet_net_pton(_, _, _, _));

/*
 * int
 * pg_inet_net_pton(af, src, dst, size)
 *	convert network number from presentation to network format.
 *	accepts hex octets, hex strings, decimal octets, and /CIDR.
 *	"size" is in bytes and describes "dst".
 * return:
 *	number of bits, either imputed classfully or specified with /CIDR,
 *	or -1 if some failure occurred (check errno).  ENOENT means it was
 *	not a valid network specification.
 * author:
 *	Paul Vixie (ISC), June 1996
 *
 * Changes:
 *	I added the inet_cidr_pton function (also from Paul) and changed
 *	the names to reflect their current use.
 *
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_inet_net_pton(
    af: c_int,
    src: *const c_char,
    dst: *mut c_void,
    size: usize,
) -> c_int {
    /* size == -1: the int -1 is converted to size_t for the comparison */
    match af {
        PGSQL_AF_INET => {
            if size == -1i32 as usize {
                inet_net_pton_ipv4(src, dst as *mut u_char)
            } else {
                inet_cidr_pton_ipv4(src, dst as *mut u_char, size)
            }
        }
        PGSQL_AF_INET6 => {
            if size == -1i32 as usize {
                inet_net_pton_ipv6(src, dst as *mut u_char)
            } else {
                inet_cidr_pton_ipv6(src, dst as *mut u_char, size)
            }
        }
        _ => {
            *errno() = EAFNOSUPPORT;
            -1
        }
    }
}

/*
 * static int
 * inet_cidr_pton_ipv4(src, dst, size)
 *	convert IPv4 network number from presentation to network format.
 *	accepts hex octets, hex strings, decimal octets, and /CIDR.
 *	"size" is in bytes and describes "dst".
 * return:
 *	number of bits, either imputed classfully or specified with /CIDR,
 *	or -1 if some failure occurred (check errno).  ENOENT means it was
 *	not an IPv4 network specification.
 * note:
 *	network byte order assumed.  this means 192.5.5.240/28 has
 *	0b11110000 in its fourth octet.
 * author:
 *	Paul Vixie (ISC), June 1996
 */
unsafe fn inet_cidr_pton_ipv4(
    mut src: *const c_char,
    mut dst: *mut u_char,
    mut size: usize,
) -> c_int {
    pg_func!(inet_cidr_pton_ipv4);
    static xdigits: &CStr = c"0123456789abcdef";
    static digits: &CStr = c"0123456789";
    let mut n: c_int;
    let mut ch: c_int;
    let mut tmp: c_int = 0;
    let mut dirty: c_int;
    let mut bits: c_int;
    let odst: *const u_char = dst;

    /*
     * The C jumps forward to two labels at the end, "enoent" and
     * "emsgsize".  Each is a labelled block below; leaving one with "break"
     * is the goto.  Every "size-- <= 0U" is written as a test of the old
     * value followed by the decrement: size is unsigned, so "<= 0U" is
     * "== 0", and the decrement wraps.
     */
    'emsgsize: {
        'enoent: {
            ch = *src as c_int;
            src = src.add(1);
            if ch == b'0' as c_int
                && (*src.add(0) == b'x' as c_char || *src.add(0) == b'X' as c_char)
                && isxdigit(*src.add(1) as c_uchar as c_int) != 0
            {
                /* Hexadecimal: Eat nybble string. */
                /* size <= 0U */
                if size == 0 {
                    break 'emsgsize;
                }
                dirty = 0;
                src = src.add(1); /* skip x or X. */
                loop {
                    ch = *src as c_int;
                    src = src.add(1);
                    if !(ch != b'\0' as c_int && isxdigit(ch as c_uchar as c_int) != 0) {
                        break;
                    }
                    ch = pg_ascii_tolower(ch as c_uchar) as c_int;
                    /*
                     * The ptrdiff_t difference is converted to int.  strchr()
                     * cannot return NULL here (the assert says so); the
                     * difference is taken on the addresses, which is what the
                     * compiled C does if it does.
                     */
                    n = (strchr(xdigits.as_ptr(), ch) as isize)
                        .wrapping_sub(xdigits.as_ptr() as isize) as c_int;
                    assert!(n >= 0 && n <= 15);
                    if dirty == 0 {
                        tmp = n;
                    } else {
                        tmp = (tmp << 4) | n;
                    }
                    dirty += 1;
                    if dirty == 2 {
                        /* size-- <= 0U */
                        let old_size: usize = size;
                        size = size.wrapping_sub(1);
                        if old_size == 0 {
                            break 'emsgsize;
                        }
                        *dst = tmp as u_char;
                        dst = dst.add(1);
                        dirty = 0;
                    }
                }
                if dirty != 0 {
                    /* Odd trailing nybble? */
                    /* size-- <= 0U */
                    let old_size: usize = size;
                    size = size.wrapping_sub(1);
                    if old_size == 0 {
                        break 'emsgsize;
                    }
                    *dst = (tmp << 4) as u_char;
                    dst = dst.add(1);
                }
            } else if isdigit(ch as c_uchar as c_int) != 0 {
                /* Decimal: eat dotted digit string. */
                loop {
                    tmp = 0;
                    loop {
                        /* as above: the address difference, converted to int */
                        n = (strchr(digits.as_ptr(), ch) as isize)
                            .wrapping_sub(digits.as_ptr() as isize)
                            as c_int;
                        assert!(n >= 0 && n <= 9);
                        tmp *= 10;
                        tmp += n;
                        if tmp > 255 {
                            break 'enoent;
                        }
                        ch = *src as c_int;
                        src = src.add(1);
                        if !(ch != b'\0' as c_int && isdigit(ch as c_uchar as c_int) != 0) {
                            break;
                        }
                    }
                    /* size-- <= 0U */
                    let old_size: usize = size;
                    size = size.wrapping_sub(1);
                    if old_size == 0 {
                        break 'emsgsize;
                    }
                    *dst = tmp as u_char;
                    dst = dst.add(1);
                    if ch == b'\0' as c_int || ch == b'/' as c_int {
                        break;
                    }
                    if ch != b'.' as c_int {
                        break 'enoent;
                    }
                    ch = *src as c_int;
                    src = src.add(1);
                    if isdigit(ch as c_uchar as c_int) == 0 {
                        break 'enoent;
                    }
                }
            } else {
                break 'enoent;
            }

            bits = -1;
            if ch == b'/' as c_int
                && isdigit(*src.add(0) as c_uchar as c_int) != 0
                && dst.cast_const() > odst
            {
                /* CIDR width specifier.  Nothing can follow it. */
                ch = *src as c_int; /* Skip over the /. */
                src = src.add(1);
                bits = 0;
                loop {
                    /* as above: the address difference, converted to int */
                    n = (strchr(digits.as_ptr(), ch) as isize)
                        .wrapping_sub(digits.as_ptr() as isize) as c_int;
                    assert!(n >= 0 && n <= 9);
                    /* any number of digits may come: this wraps, as in C */
                    bits = bits.wrapping_mul(10);
                    bits = bits.wrapping_add(n);
                    ch = *src as c_int;
                    src = src.add(1);
                    if !(ch != b'\0' as c_int && isdigit(ch as c_uchar as c_int) != 0) {
                        break;
                    }
                }
                if ch != b'\0' as c_int {
                    break 'enoent;
                }
                if bits > 32 {
                    break 'emsgsize;
                }
            }

            /* Fiery death and destruction unless we prefetched EOS. */
            if ch != b'\0' as c_int {
                break 'enoent;
            }

            /* If nothing was written to the destination, we found no address. */
            if dst.cast_const() == odst {
                break 'enoent;
            }
            /* If no CIDR spec was given, infer width from net class. */
            if bits == -1 {
                if *odst as c_int >= 240 {
                    /* Class E */
                    bits = 32;
                } else if *odst as c_int >= 224 {
                    /* Class D */
                    bits = 8;
                } else if *odst as c_int >= 192 {
                    /* Class C */
                    bits = 24;
                } else if *odst as c_int >= 128 {
                    /* Class B */
                    bits = 16;
                } else {
                    /* Class A */
                    bits = 8;
                }
                /* If imputed mask is narrower than specified octets, widen. */
                /* the int is compared in, and assigned from, ptrdiff_t */
                if (bits as isize) < (dst.offset_from(odst) * 8) {
                    bits = (dst.offset_from(odst) * 8) as c_int;
                }

                /*
                 * If there are no additional bits specified for a class D
                 * address adjust bits to 4.
                 */
                if bits == 8 && *odst as c_int == 224 {
                    bits = 4;
                }
            }
            /* Extend network to cover the actual mask. */
            while (bits as isize) > (dst.offset_from(odst) * 8) {
                /* size-- <= 0U */
                let old_size: usize = size;
                size = size.wrapping_sub(1);
                if old_size == 0 {
                    break 'emsgsize;
                }
                *dst = b'\0';
                dst = dst.add(1);
            }
            return bits;
        }

        /* enoent: */
        *errno() = ENOENT;
        return -1;
    }

    /* emsgsize: */
    *errno() = EMSGSIZE;
    -1
}

/*
 * int
 * inet_net_pton_ipv4(af, src, dst, *bits)
 *	convert network address from presentation to network format.
 *	accepts inet_pton()'s input for this "af" plus trailing "/CIDR".
 *	"dst" is assumed large enough for its "af".  "bits" is set to the
 *	/CIDR prefix length, which can have defaults (like /32 for IPv4).
 * return:
 *	-1 if an error occurred (inspect errno; ENOENT means bad format).
 *	0 if successful conversion occurred.
 * note:
 *	192.5.5.1/28 has a nonzero host part, which means it isn't a network
 *	as called for by inet_cidr_pton() but it can be a host address with
 *	an included netmask.
 * author:
 *	Paul Vixie (ISC), October 1998
 */
unsafe fn inet_net_pton_ipv4(mut src: *const c_char, mut dst: *mut u_char) -> c_int {
    pg_func!(inet_net_pton_ipv4);
    static digits: &CStr = c"0123456789";
    let odst: *const u_char = dst;
    let mut n: c_int;
    let mut ch: c_int;
    let mut tmp: c_int;
    let mut bits: c_int;
    let mut size: usize = 4;

    /* As in inet_cidr_pton_ipv4, leaving a block is "goto enoent/emsgsize". */
    'emsgsize: {
        'enoent: {
            /* Get the mantissa. */
            loop {
                /* while (ch = *src++, isdigit((unsigned char) ch)) */
                ch = *src as c_int;
                src = src.add(1);
                if isdigit(ch as c_uchar as c_int) == 0 {
                    break;
                }
                tmp = 0;
                loop {
                    /* as in inet_cidr_pton_ipv4: the address difference, as int */
                    n = (strchr(digits.as_ptr(), ch) as isize)
                        .wrapping_sub(digits.as_ptr() as isize) as c_int;
                    assert!(n >= 0 && n <= 9);
                    tmp *= 10;
                    tmp += n;
                    if tmp > 255 {
                        break 'enoent;
                    }
                    ch = *src as c_int;
                    src = src.add(1);
                    if !(ch != b'\0' as c_int && isdigit(ch as c_uchar as c_int) != 0) {
                        break;
                    }
                }
                /* size-- == 0 */
                let old_size: usize = size;
                size = size.wrapping_sub(1);
                if old_size == 0 {
                    break 'emsgsize;
                }
                *dst = tmp as u_char;
                dst = dst.add(1);
                if ch == b'\0' as c_int || ch == b'/' as c_int {
                    break;
                }
                if ch != b'.' as c_int {
                    break 'enoent;
                }
            }

            /* Get the prefix length if any. */
            bits = -1;
            if ch == b'/' as c_int
                && isdigit(*src.add(0) as c_uchar as c_int) != 0
                && dst.cast_const() > odst
            {
                /* CIDR width specifier.  Nothing can follow it. */
                ch = *src as c_int; /* Skip over the /. */
                src = src.add(1);
                bits = 0;
                loop {
                    /* as above: the address difference, converted to int */
                    n = (strchr(digits.as_ptr(), ch) as isize)
                        .wrapping_sub(digits.as_ptr() as isize) as c_int;
                    assert!(n >= 0 && n <= 9);
                    /* any number of digits may come: this wraps, as in C */
                    bits = bits.wrapping_mul(10);
                    bits = bits.wrapping_add(n);
                    ch = *src as c_int;
                    src = src.add(1);
                    if !(ch != b'\0' as c_int && isdigit(ch as c_uchar as c_int) != 0) {
                        break;
                    }
                }
                if ch != b'\0' as c_int {
                    break 'enoent;
                }
                if bits > 32 {
                    break 'emsgsize;
                }
            }

            /* Fiery death and destruction unless we prefetched EOS. */
            if ch != b'\0' as c_int {
                break 'enoent;
            }

            /* Prefix length can default to /32 only if all four octets spec'd. */
            if bits == -1 {
                if dst.offset_from(odst) == 4 {
                    bits = 32;
                } else {
                    break 'enoent;
                }
            }

            /* If nothing was written to the destination, we found no address. */
            if dst.cast_const() == odst {
                break 'enoent;
            }

            /* If prefix length overspecifies mantissa, life is bad. */
            /* the int quotient is compared in ptrdiff_t */
            if ((bits / 8) as isize) > dst.offset_from(odst) {
                break 'enoent;
            }

            /* Extend address to four octets. */
            /* size is not read after the loop, which in C leaves it wrapped */
            while size > 0 {
                size -= 1;
                *dst = 0;
                dst = dst.add(1);
            }

            return bits;
        }

        /* enoent: */
        *errno() = ENOENT;
        return -1;
    }

    /* emsgsize: */
    *errno() = EMSGSIZE;
    -1
}

unsafe fn getbits(mut src: *const c_char, bitsp: *mut c_int) -> c_int {
    static digits: &CStr = c"0123456789";
    let mut n: c_int;
    let mut val: c_int;
    let mut ch: c_char;

    val = 0;
    n = 0;
    loop {
        ch = *src;
        src = src.add(1);
        if ch == b'\0' as c_char {
            break;
        }
        let pch: *const c_char;

        /* ch is promoted to int for the call */
        pch = strchr(digits.as_ptr(), ch as c_int);
        if !pch.is_null() {
            /* n++ != 0 */
            let old_n: c_int = n;
            n += 1;
            if old_n != 0 && val == 0 {
                /* no leading zeros */
                return 0;
            }
            val *= 10;
            /* int + ptrdiff_t is computed in ptrdiff_t and converted back */
            val = (val as isize + pch.offset_from(digits.as_ptr())) as c_int;
            if val > 128 {
                /* range */
                return 0;
            }
            continue;
        }
        return 0;
    }
    if n == 0 {
        return 0;
    }
    *bitsp = val;
    1
}

unsafe fn getv4(mut src: *const c_char, mut dst: *mut u_char, bitsp: *mut c_int) -> c_int {
    static digits: &CStr = c"0123456789";
    let odst: *mut u_char = dst;
    let mut n: c_int;
    let mut val: u_int;
    let mut ch: c_char;

    val = 0;
    n = 0;
    loop {
        ch = *src;
        src = src.add(1);
        if ch == b'\0' as c_char {
            break;
        }
        let pch: *const c_char;

        /* ch is promoted to int for the call */
        pch = strchr(digits.as_ptr(), ch as c_int);
        if !pch.is_null() {
            /* n++ != 0 */
            let old_n: c_int = n;
            n += 1;
            if old_n != 0 && val == 0 {
                /* no leading zeros */
                return 0;
            }
            val *= 10;
            /* u_int + ptrdiff_t is computed in ptrdiff_t and converted back */
            val = (val as isize + pch.offset_from(digits.as_ptr())) as u_int;
            if val > 255 {
                /* range */
                return 0;
            }
            continue;
        }
        if ch == b'.' as c_char || ch == b'/' as c_char {
            if dst.offset_from(odst) > 3 {
                /* too many octets? */
                return 0;
            }
            *dst = val as u_char;
            dst = dst.add(1);
            if ch == b'/' as c_char {
                return getbits(src, bitsp);
            }
            val = 0;
            n = 0;
            continue;
        }
        return 0;
    }
    if n == 0 {
        return 0;
    }
    if dst.offset_from(odst) > 3 {
        /* too many octets? */
        return 0;
    }
    #[allow(unused_assignments)] /* the C advances dst and never reads it again */
    {
        *dst = val as u_char;
        dst = dst.add(1);
    }
    1
}

unsafe fn inet_net_pton_ipv6(src: *const c_char, dst: *mut u_char) -> c_int {
    inet_cidr_pton_ipv6(src, dst, 16)
}

const NS_IN6ADDRSZ: c_int = 16;
const NS_INT16SZ: c_int = 2;
const NS_INADDRSZ: c_int = 4;

unsafe fn inet_cidr_pton_ipv6(mut src: *const c_char, dst: *mut u_char, size: usize) -> c_int {
    static xdigits_l: &CStr = c"0123456789abcdef";
    static xdigits_u: &CStr = c"0123456789ABCDEF";
    let mut tmp: [u_char; NS_IN6ADDRSZ as usize] = [0; NS_IN6ADDRSZ as usize];
    let mut tp: *mut u_char;
    let mut endp: *mut u_char;
    let mut colonp: *mut u_char;
    let mut xdigits: *const c_char;
    let mut curtok: *const c_char;
    let mut ch: c_int;
    let mut saw_xdigit: c_int;
    let mut val: u_int;
    let mut digits: c_int;
    let mut bits: c_int;

    /*
     * As in inet_cidr_pton_ipv4, leaving a block is "goto enoent/emsgsize".
     *
     * tmp decays to a pointer several times while tp, endp and colonp point
     * into it; &raw mut gives that pointer without the exclusive borrow
     * as_mut_ptr() would take.  Pointers that the C may compute past the end
     * of tmp (tp + NS_INT16SZ, tp + NS_INADDRSZ) are only compared, and are
     * computed with wrapping_add, which is what the compiled C does.
     */
    'emsgsize: {
        'enoent: {
            /* the int is converted to size_t for the comparison */
            if size < NS_IN6ADDRSZ as usize {
                break 'emsgsize;
            }

            tp = (&raw mut tmp).cast::<u_char>();
            memset(tp as *mut c_void, b'\0' as c_int, NS_IN6ADDRSZ as usize);
            endp = tp.offset(NS_IN6ADDRSZ as isize);
            colonp = null_mut();
            /* Leading :: requires some special handling. */
            if *src == b':' as c_char {
                src = src.add(1);
                if *src != b':' as c_char {
                    break 'enoent;
                }
            }
            curtok = src;
            saw_xdigit = 0;
            val = 0;
            digits = 0;
            bits = -1;
            loop {
                ch = *src as c_int;
                src = src.add(1);
                if ch == b'\0' as c_int {
                    break;
                }
                let mut pch: *const c_char;

                xdigits = xdigits_l.as_ptr();
                pch = strchr(xdigits, ch);
                if pch.is_null() {
                    xdigits = xdigits_u.as_ptr();
                    pch = strchr(xdigits, ch);
                }
                if !pch.is_null() {
                    val <<= 4;
                    /* u_int | ptrdiff_t is computed in ptrdiff_t and converted back */
                    val = (val as isize | pch.offset_from(xdigits)) as u_int;
                    digits += 1;
                    if digits > 4 {
                        break 'enoent;
                    }
                    saw_xdigit = 1;
                    continue;
                }
                if ch == b':' as c_int {
                    curtok = src;
                    if saw_xdigit == 0 {
                        if !colonp.is_null() {
                            break 'enoent;
                        }
                        colonp = tp;
                        continue;
                    } else if *src == b'\0' as c_char {
                        break 'enoent;
                    }
                    if tp.wrapping_offset(NS_INT16SZ as isize) > endp {
                        break 'enoent;
                    }
                    /*
                     * (u_char) (val >> 8) & 0xff: the cast binds first, then
                     * the u_char is promoted to int for the &, and the result
                     * is stored as a u_char.
                     */
                    *tp = ((val >> 8) as u_char as c_int & 0xff) as u_char;
                    tp = tp.add(1);
                    *tp = (val as u_char as c_int & 0xff) as u_char;
                    tp = tp.add(1);
                    saw_xdigit = 0;
                    digits = 0;
                    val = 0;
                    continue;
                }
                if ch == b'.' as c_int
                    && (tp.wrapping_offset(NS_INADDRSZ as isize) <= endp)
                    && getv4(curtok, tp, &raw mut bits) > 0
                {
                    tp = tp.offset(NS_INADDRSZ as isize);
                    saw_xdigit = 0;
                    break; /* '\0' was seen by inet_pton4(). */
                }
                if ch == b'/' as c_int && getbits(src, &raw mut bits) > 0 {
                    break;
                }
                break 'enoent;
            }
            if saw_xdigit != 0 {
                if tp.wrapping_offset(NS_INT16SZ as isize) > endp {
                    break 'enoent;
                }
                /* as above */
                *tp = ((val >> 8) as u_char as c_int & 0xff) as u_char;
                tp = tp.add(1);
                *tp = (val as u_char as c_int & 0xff) as u_char;
                tp = tp.add(1);
            }
            if bits == -1 {
                bits = 128;
            }

            endp = (&raw mut tmp).cast::<u_char>().add(16);

            if !colonp.is_null() {
                /*
                 * Since some memmove()'s erroneously fail to handle overlapping
                 * regions, we'll do the shift by hand.
                 */
                /* the ptrdiff_t difference is converted to int */
                let n: c_int = tp.offset_from(colonp) as c_int;
                let mut i: c_int;

                if tp == endp {
                    break 'enoent;
                }
                i = 1;
                while i <= n {
                    *endp.offset(-(i as isize)) = *colonp.offset((n - i) as isize);
                    *colonp.offset((n - i) as isize) = 0;
                    i += 1;
                }
                tp = endp;
            }
            if tp != endp {
                break 'enoent;
            }

            /*
             * Copy out the result.
             */
            memcpy(
                dst as *mut c_void,
                (&raw const tmp).cast::<c_void>(),
                NS_IN6ADDRSZ as usize,
            );

            return bits;
        }

        /* enoent: */
        *errno() = ENOENT;
        return -1;
    }

    /* emsgsize: */
    *errno() = EMSGSIZE;
    -1
}

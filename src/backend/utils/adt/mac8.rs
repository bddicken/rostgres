/*-------------------------------------------------------------------------
 *
 * mac8.rs
 *	  PostgreSQL type definitions for 8 byte (EUI-64) MAC addresses.
 *
 * EUI-48 (6 byte) MAC addresses are accepted as input and are stored in
 * EUI-64 format, with the 4th and 5th bytes set to FF and FE, respectively.
 *
 * Output is always in 8 byte (EUI-64) format.
 *
 * The following code is written with the assumption that the OUI field
 * size is 24 bits.
 *
 * Portions Copyright (c) 1998-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *		  src/backend/utils/adt/mac8.rs
 *
 * Ported from mac8.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_schar, c_uchar, c_uint, c_ulong};
use core::mem::{MaybeUninit, size_of};

use pg_sys::libc::isspace;
use pg_sys::*;

pg_check_decl!(macaddr8_in(_));
pg_check_decl!(macaddr8_out(_));
pg_check_decl!(macaddr8_recv(_));
pg_check_decl!(macaddr8_send(_));
pg_check_decl!(macaddr8_cmp(_));
pg_check_decl!(macaddr8_lt(_));
pg_check_decl!(macaddr8_le(_));
pg_check_decl!(macaddr8_eq(_));
pg_check_decl!(macaddr8_ge(_));
pg_check_decl!(macaddr8_gt(_));
pg_check_decl!(macaddr8_ne(_));
pg_check_decl!(hashmacaddr8(_));
pg_check_decl!(hashmacaddr8extended(_));
pg_check_decl!(macaddr8_not(_));
pg_check_decl!(macaddr8_and(_));
pg_check_decl!(macaddr8_or(_));
pg_check_decl!(macaddr8_trunc(_));
pg_check_decl!(macaddr8_set7bit(_));
pg_check_decl!(macaddrtomacaddr8(_));
pg_check_decl!(macaddr8tomacaddr(_));

/*
 *	Utility macros used for sorting and comparing:
 */

/*
 * #define hibits(addr) \
 *   ((unsigned long)(((addr)->a<<24) | ((addr)->b<<16) | ((addr)->c<<8) | ((addr)->d)))
 *
 * Each unsigned char field is promoted to int before the shifts, so a
 * field of 0x80 or more shifted by 24 gives a negative int, which the cast
 * to unsigned long sign-extends.  Rust's << on an i32 does the same shift
 * without complaint.
 */
unsafe fn hibits(addr: *const macaddr8) -> c_ulong {
    ((((*addr).a as c_int) << 24)
        | (((*addr).b as c_int) << 16)
        | (((*addr).c as c_int) << 8)
        | ((*addr).d as c_int)) as c_ulong
}

/*
 * #define lobits(addr) \
 *   ((unsigned long)(((addr)->e<<24) | ((addr)->f<<16) | ((addr)->g<<8) | ((addr)->h)))
 */
unsafe fn lobits(addr: *const macaddr8) -> c_ulong {
    ((((*addr).e as c_int) << 24)
        | (((*addr).f as c_int) << 16)
        | (((*addr).g as c_int) << 8)
        | ((*addr).h as c_int)) as c_ulong
}

#[rustfmt::skip]
static hexlookup: [c_schar; 128] = [
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, -1, -1, -1, -1, -1, -1,
    -1, 10, 11, 12, 13, 14, 15, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, 10, 11, 12, 13, 14, 15, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
];

/*
 * hex2_to_uchar - convert 2 hex digits to a byte (unsigned char)
 *
 * Sets *badhex to true if the end of the string is reached ('\0' found), or if
 * either character is not a valid hex digit.
 */
unsafe fn hex2_to_uchar(mut ptr: *const c_uchar, badhex: *mut bool) -> c_uchar {
    let mut ret: c_uchar;
    let mut lookup: c_schar;

    /*
     * The C jumps forward to the label "invalid_input" from four places.
     * The block below runs from here to the label; leaving it with "break"
     * is the goto.  hexlookup is indexed only after the byte has been found
     * to be at most 127.
     */
    'invalid_input: {
        /* Handle the first character */
        if *ptr as c_int > 127 {
            break 'invalid_input;
        }

        lookup = hexlookup[*ptr as usize];
        if lookup < 0 {
            break 'invalid_input;
        }

        /* lookup is promoted to int; the assignment truncates the result */
        ret = ((lookup as c_int) << 4) as c_uchar;

        /* Move to the second character */
        ptr = ptr.add(1);

        if *ptr as c_int > 127 {
            break 'invalid_input;
        }

        lookup = hexlookup[*ptr as usize];
        if lookup < 0 {
            break 'invalid_input;
        }

        /* computed in int, truncated by the assignment */
        ret = (ret as c_int + lookup as c_int) as c_uchar;

        return ret;
    }

    /* invalid_input: */
    *badhex = true;
    0
}

/*
 * MAC address (EUI-48 and EUI-64) reader. Accepts several common notations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(macaddr8_in);
    let str: *const c_uchar = PG_GETARG_CSTRING(fcinfo, 0) as *const c_uchar;
    let escontext: *mut Node = (*fcinfo).context;
    let mut ptr: *const c_uchar = str;
    let mut badhex: bool = false;
    let result: *mut macaddr8;
    let mut a: c_uchar = 0;
    let mut b: c_uchar = 0;
    let mut c: c_uchar = 0;
    let mut d: c_uchar = 0;
    let mut e: c_uchar = 0;
    let mut f: c_uchar = 0;
    let mut g: c_uchar = 0;
    let mut h: c_uchar = 0;
    let mut count: c_int = 0;
    let mut spacer: c_uchar = b'\0';

    /* As in hex2_to_uchar, leaving this block is "goto fail". */
    'fail: {
        /* skip leading spaces */
        while *ptr != 0 && isspace(*ptr as c_int) != 0 {
            ptr = ptr.add(1);
        }

        /* digits must always come in pairs */
        while *ptr != 0 && *ptr.add(1) != 0 {
            /*
             * Attempt to decode each byte, which must be 2 hex digits in a row.
             * If either digit is not hex, hex2_to_uchar will throw ereport() for
             * us.  Either 6 or 8 byte MAC addresses are supported.
             */

            /* Attempt to collect a byte */
            count += 1;

            match count {
                1 => {
                    a = hex2_to_uchar(ptr, &raw mut badhex);
                }
                2 => {
                    b = hex2_to_uchar(ptr, &raw mut badhex);
                }
                3 => {
                    c = hex2_to_uchar(ptr, &raw mut badhex);
                }
                4 => {
                    d = hex2_to_uchar(ptr, &raw mut badhex);
                }
                5 => {
                    e = hex2_to_uchar(ptr, &raw mut badhex);
                }
                6 => {
                    f = hex2_to_uchar(ptr, &raw mut badhex);
                }
                7 => {
                    g = hex2_to_uchar(ptr, &raw mut badhex);
                }
                8 => {
                    h = hex2_to_uchar(ptr, &raw mut badhex);
                }
                _ => {
                    /* must be trailing garbage... */
                    break 'fail;
                }
            }

            if badhex {
                break 'fail;
            }

            /* Move forward to where the next byte should be */
            ptr = ptr.add(2);

            /* Check for a spacer, these are valid, anything else is not */
            if *ptr == b':' || *ptr == b'-' || *ptr == b'.' {
                /* remember the spacer used, if it changes then it isn't valid */
                if spacer == b'\0' {
                    spacer = *ptr;
                }
                /* Have to use the same spacer throughout */
                else if spacer != *ptr {
                    break 'fail;
                }

                /* move past the spacer */
                ptr = ptr.add(1);
            }

            /* allow trailing whitespace after if we have 6 or 8 bytes */
            if count == 6 || count == 8 {
                if isspace(*ptr as c_int) != 0 {
                    /* while (*++ptr && isspace(*ptr)); */
                    loop {
                        ptr = ptr.add(1);
                        if !(*ptr != 0 && isspace(*ptr as c_int) != 0) {
                            break;
                        }
                    }

                    /* If we found a space and then non-space, it's invalid */
                    if *ptr != 0 {
                        break 'fail;
                    }
                }
            }
        }

        /* Convert a 6 byte MAC address to macaddr8 */
        if count == 6 {
            h = f;
            g = e;
            f = d;

            d = 0xFF;
            e = 0xFE;
        } else if count != 8 {
            break 'fail;
        }

        result = palloc0_object::<macaddr8>();

        (*result).a = a;
        (*result).b = b;
        (*result).c = c;
        (*result).d = d;
        (*result).e = e;
        (*result).f = f;
        (*result).g = g;
        (*result).h = h;

        return Macaddr8PGetDatum(result);
    }

    /* fail: */
    ereturn!(
        escontext,
        0 as Datum,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!(
            "invalid input syntax for type %s: \"%s\"",
            c"macaddr8",
            str as *const c_char
        )
    );
}

/*
 * MAC8 address (EUI-64) output function. Fixed format.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_out(fcinfo: FunctionCallInfo) -> Datum {
    let addr: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);
    let result: *mut c_char;

    result = palloc(32) as *mut c_char;

    /*
     * The C passes each unsigned char promoted to int; %x reads it as an
     * unsigned int, which has the same value.
     */
    snprintf!(
        result,
        32,
        "%02x:%02x:%02x:%02x:%02x:%02x:%02x:%02x",
        (*addr).a as c_uint,
        (*addr).b as c_uint,
        (*addr).c as c_uint,
        (*addr).d as c_uint,
        (*addr).e as c_uint,
        (*addr).f as c_uint,
        (*addr).g as c_uint,
        (*addr).h as c_uint
    );

    CStringGetDatum(result)
}

/*
 * macaddr8_recv - converts external binary format(EUI-48 and EUI-64) to macaddr8
 *
 * The external representation is just the eight bytes, MSB first.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let addr: *mut macaddr8;

    addr = palloc0_object::<macaddr8>();

    /* each int from pq_getmsgbyte() is converted to unsigned char */
    (*addr).a = pq_getmsgbyte(buf) as c_uchar;
    (*addr).b = pq_getmsgbyte(buf) as c_uchar;
    (*addr).c = pq_getmsgbyte(buf) as c_uchar;

    if (*buf).len == 6 {
        (*addr).d = 0xFF;
        (*addr).e = 0xFE;
    } else {
        (*addr).d = pq_getmsgbyte(buf) as c_uchar;
        (*addr).e = pq_getmsgbyte(buf) as c_uchar;
    }

    (*addr).f = pq_getmsgbyte(buf) as c_uchar;
    (*addr).g = pq_getmsgbyte(buf) as c_uchar;
    (*addr).h = pq_getmsgbyte(buf) as c_uchar;

    Macaddr8PGetDatum(addr)
}

/*
 * macaddr8_send - converts macaddr8(EUI-64) to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_send(fcinfo: FunctionCallInfo) -> Datum {
    let addr: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendbyte(buf.as_mut_ptr(), (*addr).a);
    pq_sendbyte(buf.as_mut_ptr(), (*addr).b);
    pq_sendbyte(buf.as_mut_ptr(), (*addr).c);
    pq_sendbyte(buf.as_mut_ptr(), (*addr).d);
    pq_sendbyte(buf.as_mut_ptr(), (*addr).e);
    pq_sendbyte(buf.as_mut_ptr(), (*addr).f);
    pq_sendbyte(buf.as_mut_ptr(), (*addr).g);
    pq_sendbyte(buf.as_mut_ptr(), (*addr).h);

    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * macaddr8_cmp_internal - comparison function for sorting:
 */
unsafe fn macaddr8_cmp_internal(a1: *mut macaddr8, a2: *mut macaddr8) -> int32 {
    if hibits(a1) < hibits(a2) {
        -1
    } else if hibits(a1) > hibits(a2) {
        1
    } else if lobits(a1) < lobits(a2) {
        -1
    } else if lobits(a1) > lobits(a2) {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);
    let a2: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 1);

    Int32GetDatum(macaddr8_cmp_internal(a1, a2))
}

/*
 * Boolean comparison functions.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_lt(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);
    let a2: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 1);

    BoolGetDatum(macaddr8_cmp_internal(a1, a2) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_le(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);
    let a2: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 1);

    BoolGetDatum(macaddr8_cmp_internal(a1, a2) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_eq(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);
    let a2: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 1);

    BoolGetDatum(macaddr8_cmp_internal(a1, a2) == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_ge(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);
    let a2: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 1);

    BoolGetDatum(macaddr8_cmp_internal(a1, a2) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_gt(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);
    let a2: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 1);

    BoolGetDatum(macaddr8_cmp_internal(a1, a2) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_ne(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);
    let a2: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 1);

    BoolGetDatum(macaddr8_cmp_internal(a1, a2) != 0)
}

/*
 * Support function for hash indexes on macaddr8.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashmacaddr8(fcinfo: FunctionCallInfo) -> Datum {
    let key: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);

    hash_any(key as *const c_uchar, size_of::<macaddr8>() as c_int)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashmacaddr8extended(fcinfo: FunctionCallInfo) -> Datum {
    let key: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);

    hash_any_extended(
        key as *const c_uchar,
        size_of::<macaddr8>() as c_int,
        PG_GETARG_INT64(fcinfo, 1) as uint64,
    )
}

/*
 * Arithmetic functions: bitwise NOT, AND, OR.
 *
 * Each unsigned char operand is promoted to int; the int result is
 * truncated back to unsigned char by the assignment.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_not(fcinfo: FunctionCallInfo) -> Datum {
    let addr: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);
    let result: *mut macaddr8;

    result = palloc0_object::<macaddr8>();
    (*result).a = !((*addr).a as c_int) as c_uchar;
    (*result).b = !((*addr).b as c_int) as c_uchar;
    (*result).c = !((*addr).c as c_int) as c_uchar;
    (*result).d = !((*addr).d as c_int) as c_uchar;
    (*result).e = !((*addr).e as c_int) as c_uchar;
    (*result).f = !((*addr).f as c_int) as c_uchar;
    (*result).g = !((*addr).g as c_int) as c_uchar;
    (*result).h = !((*addr).h as c_int) as c_uchar;

    Macaddr8PGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_and(fcinfo: FunctionCallInfo) -> Datum {
    let addr1: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);
    let addr2: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 1);
    let result: *mut macaddr8;

    result = palloc0_object::<macaddr8>();
    (*result).a = ((*addr1).a as c_int & (*addr2).a as c_int) as c_uchar;
    (*result).b = ((*addr1).b as c_int & (*addr2).b as c_int) as c_uchar;
    (*result).c = ((*addr1).c as c_int & (*addr2).c as c_int) as c_uchar;
    (*result).d = ((*addr1).d as c_int & (*addr2).d as c_int) as c_uchar;
    (*result).e = ((*addr1).e as c_int & (*addr2).e as c_int) as c_uchar;
    (*result).f = ((*addr1).f as c_int & (*addr2).f as c_int) as c_uchar;
    (*result).g = ((*addr1).g as c_int & (*addr2).g as c_int) as c_uchar;
    (*result).h = ((*addr1).h as c_int & (*addr2).h as c_int) as c_uchar;

    Macaddr8PGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_or(fcinfo: FunctionCallInfo) -> Datum {
    let addr1: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);
    let addr2: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 1);
    let result: *mut macaddr8;

    result = palloc0_object::<macaddr8>();
    (*result).a = ((*addr1).a as c_int | (*addr2).a as c_int) as c_uchar;
    (*result).b = ((*addr1).b as c_int | (*addr2).b as c_int) as c_uchar;
    (*result).c = ((*addr1).c as c_int | (*addr2).c as c_int) as c_uchar;
    (*result).d = ((*addr1).d as c_int | (*addr2).d as c_int) as c_uchar;
    (*result).e = ((*addr1).e as c_int | (*addr2).e as c_int) as c_uchar;
    (*result).f = ((*addr1).f as c_int | (*addr2).f as c_int) as c_uchar;
    (*result).g = ((*addr1).g as c_int | (*addr2).g as c_int) as c_uchar;
    (*result).h = ((*addr1).h as c_int | (*addr2).h as c_int) as c_uchar;

    Macaddr8PGetDatum(result)
}

/*
 * Truncation function to allow comparing macaddr8 manufacturers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_trunc(fcinfo: FunctionCallInfo) -> Datum {
    let addr: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);
    let result: *mut macaddr8;

    result = palloc0_object::<macaddr8>();

    (*result).a = (*addr).a;
    (*result).b = (*addr).b;
    (*result).c = (*addr).c;
    (*result).d = 0;
    (*result).e = 0;
    (*result).f = 0;
    (*result).g = 0;
    (*result).h = 0;

    Macaddr8PGetDatum(result)
}

/*
 * Set 7th bit for modified EUI-64 as used in IPv6.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8_set7bit(fcinfo: FunctionCallInfo) -> Datum {
    let addr: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);
    let result: *mut macaddr8;

    result = palloc0_object::<macaddr8>();

    /* computed in int, truncated by the assignment */
    (*result).a = ((*addr).a as c_int | 0x02) as c_uchar;
    (*result).b = (*addr).b;
    (*result).c = (*addr).c;
    (*result).d = (*addr).d;
    (*result).e = (*addr).e;
    (*result).f = (*addr).f;
    (*result).g = (*addr).g;
    (*result).h = (*addr).h;

    Macaddr8PGetDatum(result)
}

/*----------------------------------------------------------
 *	Conversion operators.
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddrtomacaddr8(fcinfo: FunctionCallInfo) -> Datum {
    let addr6: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);
    let result: *mut macaddr8;

    result = palloc0_object::<macaddr8>();

    (*result).a = (*addr6).a;
    (*result).b = (*addr6).b;
    (*result).c = (*addr6).c;
    (*result).d = 0xFF;
    (*result).e = 0xFE;
    (*result).f = (*addr6).d;
    (*result).g = (*addr6).e;
    (*result).h = (*addr6).f;

    Macaddr8PGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr8tomacaddr(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(macaddr8tomacaddr);
    let addr: *mut macaddr8 = PG_GETARG_MACADDR8_P(fcinfo, 0);
    let result: *mut macaddr;

    result = palloc0_object::<macaddr>();

    if ((*addr).d as c_int != 0xFF) || ((*addr).e as c_int != 0xFE) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("macaddr8 data out of range to convert to macaddr"),
            errhint!(
                "Only addresses that have FF and FE as values in the \
                 4th and 5th bytes from the left, for example \
                 xx:xx:xx:ff:fe:xx:xx:xx, are eligible to be converted \
                 from macaddr8 to macaddr."
            )
        );
    }

    (*result).a = (*addr).a;
    (*result).b = (*addr).b;
    (*result).c = (*addr).c;
    (*result).d = (*addr).f;
    (*result).e = (*addr).g;
    (*result).f = (*addr).h;

    MacaddrPGetDatum(result)
}

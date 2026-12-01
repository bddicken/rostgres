/*-------------------------------------------------------------------------
 *
 * mac.rs
 *	  PostgreSQL type definitions for 6 byte, EUI-48, MAC addresses.
 *
 * Portions Copyright (c) 1998-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *		  src/backend/utils/adt/mac.rs
 *
 * Ported from mac.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_ulong, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset, sscanf};
use pg_sys::*;

pg_check_decl!(macaddr_in(_));
pg_check_decl!(macaddr_out(_));
pg_check_decl!(macaddr_recv(_));
pg_check_decl!(macaddr_send(_));
pg_check_decl!(macaddr_cmp(_));
pg_check_decl!(macaddr_lt(_));
pg_check_decl!(macaddr_le(_));
pg_check_decl!(macaddr_eq(_));
pg_check_decl!(macaddr_ge(_));
pg_check_decl!(macaddr_gt(_));
pg_check_decl!(macaddr_ne(_));
pg_check_decl!(hashmacaddr(_));
pg_check_decl!(hashmacaddrextended(_));
pg_check_decl!(macaddr_not(_));
pg_check_decl!(macaddr_and(_));
pg_check_decl!(macaddr_or(_));
pg_check_decl!(macaddr_trunc(_));
pg_check_decl!(macaddr_sortsupport(_));

/*
 *	Utility macros used for sorting and comparing:
 */

/*
 * #define hibits(addr) \
 *   ((unsigned long)(((addr)->a<<16)|((addr)->b<<8)|((addr)->c)))
 *
 * Each unsigned char field is promoted to int before the shifts.
 */
unsafe fn hibits(addr: *const macaddr) -> c_ulong {
    ((((*addr).a as c_int) << 16) | (((*addr).b as c_int) << 8) | ((*addr).c as c_int)) as c_ulong
}

/*
 * #define lobits(addr) \
 *   ((unsigned long)(((addr)->d<<16)|((addr)->e<<8)|((addr)->f)))
 */
unsafe fn lobits(addr: *const macaddr) -> c_ulong {
    ((((*addr).d as c_int) << 16) | (((*addr).e as c_int) << 8) | ((*addr).f as c_int)) as c_ulong
}

/*
 *	MAC address reader.  Accepts several common notations.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(macaddr_in);
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let result: *mut macaddr;
    let mut a: c_int = 0;
    let mut b: c_int = 0;
    let mut c: c_int = 0;
    let mut d: c_int = 0;
    let mut e: c_int = 0;
    let mut f: c_int = 0;
    let mut junk: [c_char; 2] = [0; 2];
    let mut count: c_int;

    /* %1s matches iff there is trailing non-whitespace garbage */

    /*
     * Every call below passes, after the format, six int * for the six %x
     * or %2x conversions (scanf stores an unsigned int through each, as in
     * the C) and then junk, a char[2], for the %1s conversion.
     */
    count = sscanf(
        str,
        c"%x:%x:%x:%x:%x:%x%1s".as_ptr(),
        &raw mut a,
        &raw mut b,
        &raw mut c,
        &raw mut d,
        &raw mut e,
        &raw mut f,
        junk.as_mut_ptr(),
    );
    if count != 6 {
        count = sscanf(
            str,
            c"%x-%x-%x-%x-%x-%x%1s".as_ptr(),
            &raw mut a,
            &raw mut b,
            &raw mut c,
            &raw mut d,
            &raw mut e,
            &raw mut f,
            junk.as_mut_ptr(),
        );
    }
    if count != 6 {
        count = sscanf(
            str,
            c"%2x%2x%2x:%2x%2x%2x%1s".as_ptr(),
            &raw mut a,
            &raw mut b,
            &raw mut c,
            &raw mut d,
            &raw mut e,
            &raw mut f,
            junk.as_mut_ptr(),
        );
    }
    if count != 6 {
        count = sscanf(
            str,
            c"%2x%2x%2x-%2x%2x%2x%1s".as_ptr(),
            &raw mut a,
            &raw mut b,
            &raw mut c,
            &raw mut d,
            &raw mut e,
            &raw mut f,
            junk.as_mut_ptr(),
        );
    }
    if count != 6 {
        count = sscanf(
            str,
            c"%2x%2x.%2x%2x.%2x%2x%1s".as_ptr(),
            &raw mut a,
            &raw mut b,
            &raw mut c,
            &raw mut d,
            &raw mut e,
            &raw mut f,
            junk.as_mut_ptr(),
        );
    }
    if count != 6 {
        count = sscanf(
            str,
            c"%2x%2x-%2x%2x-%2x%2x%1s".as_ptr(),
            &raw mut a,
            &raw mut b,
            &raw mut c,
            &raw mut d,
            &raw mut e,
            &raw mut f,
            junk.as_mut_ptr(),
        );
    }
    if count != 6 {
        count = sscanf(
            str,
            c"%2x%2x%2x%2x%2x%2x%1s".as_ptr(),
            &raw mut a,
            &raw mut b,
            &raw mut c,
            &raw mut d,
            &raw mut e,
            &raw mut f,
            junk.as_mut_ptr(),
        );
    }
    if count != 6 {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid input syntax for type %s: \"%s\"", c"macaddr", str)
        );
    }

    if (a < 0)
        || (a > 255)
        || (b < 0)
        || (b > 255)
        || (c < 0)
        || (c > 255)
        || (d < 0)
        || (d > 255)
        || (e < 0)
        || (e > 255)
        || (f < 0)
        || (f > 255)
    {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("invalid octet value in \"macaddr\" value: \"%s\"", str)
        );
    }

    result = palloc_object::<macaddr>();

    (*result).a = a as c_uchar;
    (*result).b = b as c_uchar;
    (*result).c = c as c_uchar;
    (*result).d = d as c_uchar;
    (*result).e = e as c_uchar;
    (*result).f = f as c_uchar;

    MacaddrPGetDatum(result)
}

/*
 *	MAC address output function.  Fixed format.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr_out(fcinfo: FunctionCallInfo) -> Datum {
    let addr: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);
    let result: *mut c_char;

    result = palloc(32) as *mut c_char;

    /*
     * The C passes each unsigned char promoted to int; %x reads it as an
     * unsigned int, which has the same value.
     */
    snprintf!(
        result,
        32,
        "%02x:%02x:%02x:%02x:%02x:%02x",
        (*addr).a as c_uint,
        (*addr).b as c_uint,
        (*addr).c as c_uint,
        (*addr).d as c_uint,
        (*addr).e as c_uint,
        (*addr).f as c_uint
    );

    CStringGetDatum(result)
}

/*
 *		macaddr_recv			- converts external binary format to macaddr
 *
 * The external representation is just the six bytes, MSB first.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let addr: *mut macaddr;

    addr = palloc_object::<macaddr>();

    (*addr).a = pq_getmsgbyte(buf) as c_uchar;
    (*addr).b = pq_getmsgbyte(buf) as c_uchar;
    (*addr).c = pq_getmsgbyte(buf) as c_uchar;
    (*addr).d = pq_getmsgbyte(buf) as c_uchar;
    (*addr).e = pq_getmsgbyte(buf) as c_uchar;
    (*addr).f = pq_getmsgbyte(buf) as c_uchar;

    MacaddrPGetDatum(addr)
}

/*
 *		macaddr_send			- converts macaddr to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr_send(fcinfo: FunctionCallInfo) -> Datum {
    let addr: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendbyte(buf.as_mut_ptr(), (*addr).a);
    pq_sendbyte(buf.as_mut_ptr(), (*addr).b);
    pq_sendbyte(buf.as_mut_ptr(), (*addr).c);
    pq_sendbyte(buf.as_mut_ptr(), (*addr).d);
    pq_sendbyte(buf.as_mut_ptr(), (*addr).e);
    pq_sendbyte(buf.as_mut_ptr(), (*addr).f);
    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 *	Comparison function for sorting:
 */

unsafe fn macaddr_cmp_internal(a1: *mut macaddr, a2: *mut macaddr) -> c_int {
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
pub unsafe extern "C" fn macaddr_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);
    let a2: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 1);

    Int32GetDatum(macaddr_cmp_internal(a1, a2))
}

/*
 *	Boolean comparisons.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr_lt(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);
    let a2: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 1);

    BoolGetDatum(macaddr_cmp_internal(a1, a2) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr_le(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);
    let a2: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 1);

    BoolGetDatum(macaddr_cmp_internal(a1, a2) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr_eq(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);
    let a2: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 1);

    BoolGetDatum(macaddr_cmp_internal(a1, a2) == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr_ge(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);
    let a2: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 1);

    BoolGetDatum(macaddr_cmp_internal(a1, a2) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr_gt(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);
    let a2: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 1);

    BoolGetDatum(macaddr_cmp_internal(a1, a2) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr_ne(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);
    let a2: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 1);

    BoolGetDatum(macaddr_cmp_internal(a1, a2) != 0)
}

/*
 * Support function for hash indexes on macaddr.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashmacaddr(fcinfo: FunctionCallInfo) -> Datum {
    let key: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);

    hash_any(key as *const c_uchar, size_of::<macaddr>() as c_int)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashmacaddrextended(fcinfo: FunctionCallInfo) -> Datum {
    let key: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);

    hash_any_extended(
        key as *const c_uchar,
        size_of::<macaddr>() as c_int,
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
pub unsafe extern "C" fn macaddr_not(fcinfo: FunctionCallInfo) -> Datum {
    let addr: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);
    let result: *mut macaddr;

    result = palloc_object::<macaddr>();
    (*result).a = !((*addr).a as c_int) as c_uchar;
    (*result).b = !((*addr).b as c_int) as c_uchar;
    (*result).c = !((*addr).c as c_int) as c_uchar;
    (*result).d = !((*addr).d as c_int) as c_uchar;
    (*result).e = !((*addr).e as c_int) as c_uchar;
    (*result).f = !((*addr).f as c_int) as c_uchar;
    MacaddrPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr_and(fcinfo: FunctionCallInfo) -> Datum {
    let addr1: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);
    let addr2: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 1);
    let result: *mut macaddr;

    result = palloc_object::<macaddr>();
    (*result).a = ((*addr1).a as c_int & (*addr2).a as c_int) as c_uchar;
    (*result).b = ((*addr1).b as c_int & (*addr2).b as c_int) as c_uchar;
    (*result).c = ((*addr1).c as c_int & (*addr2).c as c_int) as c_uchar;
    (*result).d = ((*addr1).d as c_int & (*addr2).d as c_int) as c_uchar;
    (*result).e = ((*addr1).e as c_int & (*addr2).e as c_int) as c_uchar;
    (*result).f = ((*addr1).f as c_int & (*addr2).f as c_int) as c_uchar;
    MacaddrPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr_or(fcinfo: FunctionCallInfo) -> Datum {
    let addr1: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);
    let addr2: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 1);
    let result: *mut macaddr;

    result = palloc_object::<macaddr>();
    (*result).a = ((*addr1).a as c_int | (*addr2).a as c_int) as c_uchar;
    (*result).b = ((*addr1).b as c_int | (*addr2).b as c_int) as c_uchar;
    (*result).c = ((*addr1).c as c_int | (*addr2).c as c_int) as c_uchar;
    (*result).d = ((*addr1).d as c_int | (*addr2).d as c_int) as c_uchar;
    (*result).e = ((*addr1).e as c_int | (*addr2).e as c_int) as c_uchar;
    (*result).f = ((*addr1).f as c_int | (*addr2).f as c_int) as c_uchar;
    MacaddrPGetDatum(result)
}

/*
 *	Truncation function to allow comparing mac manufacturers.
 *	From suggestion by Alex Pilosov <alex@pilosoft.com>
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr_trunc(fcinfo: FunctionCallInfo) -> Datum {
    let addr: *mut macaddr = PG_GETARG_MACADDR_P(fcinfo, 0);
    let result: *mut macaddr;

    result = palloc_object::<macaddr>();

    (*result).a = (*addr).a;
    (*result).b = (*addr).b;
    (*result).c = (*addr).c;
    (*result).d = 0;
    (*result).e = 0;
    (*result).f = 0;

    MacaddrPGetDatum(result)
}

/*
 * SortSupport strategy function. Populates a SortSupport struct with the
 * information necessary to use comparison by abbreviated keys.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn macaddr_sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;

    (*ssup).comparator = Some(macaddr_fast_cmp);
    (*ssup).ssup_extra = null_mut();

    if (*ssup).abbreviate {
        (*ssup).comparator = Some(ssup_datum_unsigned_cmp);
        (*ssup).abbrev_converter = Some(macaddr_abbrev_convert);
        (*ssup).abbrev_abort = Some(macaddr_abbrev_abort);
        (*ssup).abbrev_full_comparator = Some(macaddr_fast_cmp);
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * SortSupport "traditional" comparison function. Pulls two MAC addresses from
 * the heap and runs a standard comparison on them.
 *
 * Static in the C, but stored in a C function pointer, so it has the C ABI.
 * Likewise the two functions after it.
 */
#[allow(unused_variables)]
unsafe extern "C" fn macaddr_fast_cmp(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let arg1: *mut macaddr = DatumGetMacaddrP(x);
    let arg2: *mut macaddr = DatumGetMacaddrP(y);

    macaddr_cmp_internal(arg1, arg2)
}

/*
 * Abbreviation is never aborted for macaddr because the 6-byte MAC address
 * fits entirely within a 64-bit Datum, making the abbreviated key
 * authoritative.
 */
#[allow(unused_variables)]
unsafe extern "C" fn macaddr_abbrev_abort(memtupcount: c_int, ssup: SortSupport) -> bool {
    false
}

/*
 * SortSupport conversion routine. Converts original macaddr representation
 * to abbreviated key representation.
 *
 * Packs the bytes of a 6-byte MAC address into a Datum and treats it as an
 * unsigned integer for purposes of comparison. There will be two zeroed bytes
 * of padding. The integer is converted to native endianness to facilitate
 * easy comparison.
 */
#[allow(unused_variables)]
unsafe extern "C" fn macaddr_abbrev_convert(original: Datum, ssup: SortSupport) -> Datum {
    let authoritative: *mut macaddr = DatumGetMacaddrP(original);
    /* uninitialized in the C; Rust needs a value before &raw mut */
    let mut res: Datum = 0;

    /*
     * Zero out the 8-byte Datum and copy in the 6 bytes of the MAC address.
     * There will be two bytes of zero padding on the end of the least
     * significant bits.
     */
    const _: () = assert!(
        size_of::<Datum>() >= size_of::<macaddr>(),
        "Datum is too small for macaddr"
    );
    memset((&raw mut res).cast::<c_void>(), 0, size_of::<Datum>());
    memcpy(
        (&raw mut res).cast::<c_void>(),
        authoritative as *const c_void,
        size_of::<macaddr>(),
    );

    /*
     * Byteswap on little-endian machines.
     *
     * This is needed so that ssup_datum_unsigned_cmp() (an unsigned integer
     * 3-way comparator) works correctly on all platforms. Without this, the
     * comparator would have to call memcmp() with a pair of pointers to the
     * first byte of each abbreviated key, which is slower.
     */
    res = DatumBigEndianToNative(res);

    res
}

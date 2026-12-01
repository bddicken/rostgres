/*-------------------------------------------------------------------------
 *
 * uuid.rs
 *	  Functions for the built-in type "uuid".
 *
 * Copyright (c) 2007-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/uuid.rs
 *
 * Ported from uuid.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

#[cfg(not(target_env = "msvc"))]
use pg_sys::libc::{CLOCK_REALTIME, clock_gettime, timespec};
use pg_sys::libc::{UCHAR_MAX, isxdigit, memcmp, memcpy, memset, strtoul};
use pg_sys::*;

pg_check_decl!(uuid_in(_));
pg_check_decl!(uuid_out(_));
pg_check_decl!(uuid_recv(_));
pg_check_decl!(uuid_send(_));
pg_check_decl!(uuid_lt(_));
pg_check_decl!(uuid_le(_));
pg_check_decl!(uuid_eq(_));
pg_check_decl!(uuid_ge(_));
pg_check_decl!(uuid_gt(_));
pg_check_decl!(uuid_ne(_));
pg_check_decl!(uuid_cmp(_));
pg_check_decl!(uuid_sortsupport(_));
pg_check_decl!(uuid_skipsupport(_));
pg_check_decl!(uuid_hash(_));
pg_check_decl!(uuid_hash_extended(_));
pg_check_decl!(gen_random_uuid(_));
pg_check_decl!(uuidv7(_));
pg_check_decl!(uuidv7_interval(_));
pg_check_decl!(uuid_extract_timestamp(_));
pg_check_decl!(uuid_extract_version(_));

/* helper macros */
/* #define NS_PER_S	INT64CONST(1000000000) */
const NS_PER_S: int64 = 1000000000;
/* #define NS_PER_MS	INT64CONST(1000000) */
const NS_PER_MS: int64 = 1000000;
/* #define NS_PER_US	INT64CONST(1000) */
const NS_PER_US: int64 = 1000;
/* #define US_PER_MS	INT64CONST(1000) */
const US_PER_MS: int64 = 1000;

/*
 * The offset between the PostgreSQL epoch (2000-01-01) and the Unix epoch
 * (1970-01-01) in microseconds. Subtract this from a Unix-epoch microseconds
 * to get a TimestampTz.
 */
/*
 * #define PG_UNIX_EPOCH_OFFSET_US \
 *	((int64) (POSTGRES_EPOCH_JDATE - UNIX_EPOCH_JDATE) * SECS_PER_DAY * USECS_PER_SEC)
 *
 * SECS_PER_DAY is an int, converted to int64 for the product.
 */
const PG_UNIX_EPOCH_OFFSET_US: int64 =
    ((POSTGRES_EPOCH_JDATE - UNIX_EPOCH_JDATE) as int64) * SECS_PER_DAY as int64 * USECS_PER_SEC;

/*
 * Valid timestamp range for UUID version 7, expressed in PostgreSQL-epoch
 * microseconds. UUIDv7 uses a 48-bit unsigned millisecond field relative
 * to the Unix epoch, so the representable window is [1970-01-01, ~10889].
 */
/* #define UUIDV7_MIN_TIMESTAMP	(-PG_UNIX_EPOCH_OFFSET_US) */
const UUIDV7_MIN_TIMESTAMP: int64 = -PG_UNIX_EPOCH_OFFSET_US;
/*
 * #define UUIDV7_MAX_TIMESTAMP \
 *	(((INT64CONST(1) << 48) - 1) * US_PER_MS - PG_UNIX_EPOCH_OFFSET_US)
 */
const UUIDV7_MAX_TIMESTAMP: int64 = ((1i64 << 48) - 1) * US_PER_MS - PG_UNIX_EPOCH_OFFSET_US;

/*
 * UUID version 7 uses 12 bits in "rand_a" to store  1/4096 (or 2^12) fractions of
 * sub-millisecond. While most Unix-like platforms provide nanosecond-precision
 * timestamps, some systems only offer microsecond precision, limiting us to 10
 * bits of sub-millisecond information. For example, on macOS, real time is
 * truncated to microseconds. Additionally, MSVC uses the ported version of
 * gettimeofday() that returns microsecond precision.
 *
 * On systems with only 10 bits of sub-millisecond precision, we still use
 * 1/4096 parts of a millisecond, but fill lower 2 bits with random numbers
 * (see generate_uuidv7() for details).
 *
 * SUBMS_MINIMAL_STEP_NS defines the minimum number of nanoseconds that guarantees
 * an increase in the UUID's clock precision.
 */
/*
 * #if defined(__darwin__) || defined(_MSC_VER)
 *
 * __darwin__ is defined by src/include/port/darwin.h, the port header the
 * build selects for macOS; _MSC_VER by the MSVC compiler.
 */
#[cfg(any(target_os = "macos", target_env = "msvc"))]
const SUBMS_MINIMAL_STEP_BITS: c_int = 10;
#[cfg(not(any(target_os = "macos", target_env = "msvc")))]
const SUBMS_MINIMAL_STEP_BITS: c_int = 12;
/* #define SUBMS_BITS	12 */
const SUBMS_BITS: c_int = 12;
/*
 * #define SUBMS_MINIMAL_STEP_NS ((NS_PER_MS / (1 << SUBMS_MINIMAL_STEP_BITS)) + 1)
 *
 * The int (1 << SUBMS_MINIMAL_STEP_BITS) is converted to int64 for the
 * division.
 */
const SUBMS_MINIMAL_STEP_NS: int64 = (NS_PER_MS / (1 << SUBMS_MINIMAL_STEP_BITS) as int64) + 1;

/* sortsupport for uuid */
#[repr(C)]
struct uuid_sortsupport_state {
    input_count: int64, /* number of non-null values seen */
    estimating: bool,   /* true if estimating cardinality */

    abbr_card: hyperLogLogState, /* cardinality estimator */
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_in(fcinfo: FunctionCallInfo) -> Datum {
    let uuid_str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let uuid: *mut pg_uuid_t;

    uuid = palloc_object::<pg_uuid_t>();
    string_to_uuid(uuid_str, uuid, (*fcinfo).context);
    UUIDPGetDatum(uuid)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_out(fcinfo: FunctionCallInfo) -> Datum {
    let uuid: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 0);
    static hex_chars: [u8; 17] = *b"0123456789abcdef\0";
    let buf: *mut c_char;
    let mut p: *mut c_char;
    let mut i: c_int;

    /* counts for the four hyphens and the zero-terminator */
    buf = palloc((2 * UUID_LEN + 5) as Size) as *mut c_char;
    p = buf;
    i = 0;
    while i < UUID_LEN {
        let hi: c_int;
        let lo: c_int;

        /*
         * We print uuid values as a string of 8, 4, 4, 4, and then 12
         * hexadecimal characters, with each group is separated by a hyphen
         * ("-"). Therefore, add the hyphens at the appropriate places here.
         */
        if i == 4 || i == 6 || i == 8 || i == 10 {
            *p = b'-' as c_char;
            p = p.add(1);
        }

        /* each unsigned char is promoted to int for the shift and the mask */
        hi = (*uuid).data[i as usize] as c_int >> 4;
        lo = (*uuid).data[i as usize] as c_int & 0x0F;

        *p = hex_chars[hi as usize] as c_char;
        p = p.add(1);
        *p = hex_chars[lo as usize] as c_char;
        p = p.add(1);
        i += 1;
    }
    *p = b'\0' as c_char;

    CStringGetDatum(buf)
}

/*
 * We allow UUIDs as a series of 32 hexadecimal digits with an optional dash
 * after each group of 4 hexadecimal digits, and optionally surrounded by {}.
 * (The canonical format 8x-4x-4x-4x-12x, where "nx" means n hexadecimal
 * digits, is the only one used for output.)
 */
unsafe fn string_to_uuid(source: *const c_char, uuid: *mut pg_uuid_t, escontext: *mut Node) {
    pg_func!(string_to_uuid);
    let mut src: *const c_char = source;
    let mut braces: bool = false;
    let mut i: c_int;

    /* every "goto syntax_error" is a "break 'syntax_error" */
    'syntax_error: {
        if *src.add(0) == b'{' as c_char {
            src = src.add(1);
            braces = true;
        }

        i = 0;
        while i < UUID_LEN {
            let mut str_buf: [c_char; 3] = [0; 3];

            if *src.add(0) == b'\0' as c_char || *src.add(1) == b'\0' as c_char {
                break 'syntax_error;
            }
            memcpy(str_buf.as_mut_ptr() as *mut c_void, src as *const c_void, 2);
            if isxdigit(str_buf[0] as c_uchar as c_int) == 0
                || isxdigit(str_buf[1] as c_uchar as c_int) == 0
            {
                break 'syntax_error;
            }

            str_buf[2] = b'\0' as c_char;
            (*uuid).data[i as usize] = strtoul(str_buf.as_ptr(), null_mut(), 16) as c_uchar;
            src = src.add(2);
            if *src.add(0) == b'-' as c_char && (i % 2) == 1 && i < UUID_LEN - 1 {
                src = src.add(1);
            }
            i += 1;
        }

        if braces {
            if *src != b'}' as c_char {
                break 'syntax_error;
            }
            src = src.add(1);
        }

        if *src != b'\0' as c_char {
            break 'syntax_error;
        }

        return;
    }

    /*
     * syntax_error:
     * ereturn(escontext,, ...): errsave, then the return that ends the
     * function anyway.
     */
    errsave!(
        escontext,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!("invalid input syntax for type %s: \"%s\"", c"uuid", source)
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buffer: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let uuid: *mut pg_uuid_t;

    uuid = palloc(UUID_LEN as Size) as *mut pg_uuid_t;
    memcpy(
        (&raw mut (*uuid).data) as *mut c_void,
        pq_getmsgbytes(buffer, UUID_LEN) as *const c_void,
        UUID_LEN as usize,
    );
    PointerGetDatum(uuid)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_send(fcinfo: FunctionCallInfo) -> Datum {
    let uuid: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 0);
    let mut buffer = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buffer.as_mut_ptr());
    pq_sendbytes(
        buffer.as_mut_ptr(),
        (&raw const (*uuid).data) as *const c_void,
        UUID_LEN,
    );
    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buffer.as_mut_ptr()))
}

/* internal uuid compare function */
unsafe fn uuid_internal_cmp(arg1: *const pg_uuid_t, arg2: *const pg_uuid_t) -> c_int {
    memcmp(
        (&raw const (*arg1).data) as *const c_void,
        (&raw const (*arg2).data) as *const c_void,
        UUID_LEN as usize,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_lt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 0);
    let arg2: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 1);

    BoolGetDatum(uuid_internal_cmp(arg1, arg2) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_le(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 0);
    let arg2: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 1);

    BoolGetDatum(uuid_internal_cmp(arg1, arg2) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_eq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 0);
    let arg2: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 1);

    BoolGetDatum(uuid_internal_cmp(arg1, arg2) == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_ge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 0);
    let arg2: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 1);

    BoolGetDatum(uuid_internal_cmp(arg1, arg2) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_gt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 0);
    let arg2: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 1);

    BoolGetDatum(uuid_internal_cmp(arg1, arg2) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_ne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 0);
    let arg2: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 1);

    BoolGetDatum(uuid_internal_cmp(arg1, arg2) != 0)
}

/* handler for btree index operator */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 0);
    let arg2: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 1);

    Int32GetDatum(uuid_internal_cmp(arg1, arg2))
}

/*
 * Sort support strategy routine
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;

    (*ssup).comparator = Some(uuid_fast_cmp);
    (*ssup).ssup_extra = null_mut();

    if (*ssup).abbreviate {
        let uss: *mut uuid_sortsupport_state;
        let oldcontext: MemoryContext;

        oldcontext = MemoryContextSwitchTo((*ssup).ssup_cxt);

        uss = palloc_object::<uuid_sortsupport_state>();
        (*uss).input_count = 0;
        (*uss).estimating = true;
        initHyperLogLog(&raw mut (*uss).abbr_card, 10);

        (*ssup).ssup_extra = uss as *mut c_void;

        (*ssup).comparator = Some(ssup_datum_unsigned_cmp);
        (*ssup).abbrev_converter = Some(uuid_abbrev_convert);
        (*ssup).abbrev_abort = Some(uuid_abbrev_abort);
        (*ssup).abbrev_full_comparator = Some(uuid_fast_cmp);

        MemoryContextSwitchTo(oldcontext);
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * SortSupport comparison func
 *
 * Static in the C, but stored in a C function pointer, so it has the C ABI.
 * Likewise uuid_abbrev_abort, uuid_abbrev_convert, uuid_decrement and
 * uuid_increment.
 */
#[allow(unused_variables)]
unsafe extern "C" fn uuid_fast_cmp(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let arg1: *mut pg_uuid_t = DatumGetUUIDP(x);
    let arg2: *mut pg_uuid_t = DatumGetUUIDP(y);

    uuid_internal_cmp(arg1, arg2)
}

/*
 * Callback for estimating effectiveness of abbreviated key optimization.
 *
 * We pay no attention to the cardinality of the non-abbreviated data, because
 * there is no equality fast-path within authoritative uuid comparator.
 */
unsafe extern "C" fn uuid_abbrev_abort(memtupcount: c_int, ssup: SortSupport) -> bool {
    pg_func!(uuid_abbrev_abort);
    let uss: *mut uuid_sortsupport_state = (*ssup).ssup_extra as *mut uuid_sortsupport_state;
    let abbr_card: f64;

    if memtupcount < 10000 || (*uss).input_count < 10000 || !(*uss).estimating {
        return false;
    }

    abbr_card = estimateHyperLogLog(&raw mut (*uss).abbr_card);

    /*
     * If we have >100k distinct values, then even if we were sorting many
     * billion rows we'd likely still break even, and the penalty of undoing
     * that many rows of abbrevs would probably not be worth it.  Stop even
     * counting at that point.
     */
    if abbr_card > 100000.0 {
        if trace_sort {
            elog!(
                LOG,
                "uuid_abbrev: estimation ends at cardinality %f after %lld values (%d rows)",
                abbr_card,
                (*uss).input_count,
                memtupcount
            );
        }
        (*uss).estimating = false;
        return false;
    }

    /*
     * Target minimum cardinality is 1 per ~2k of non-null inputs.  0.5 row
     * fudge factor allows us to abort earlier on genuinely pathological data
     * where we've had exactly one abbreviated value in the first 2k
     * (non-null) rows.
     */
    if abbr_card < (*uss).input_count as f64 / 2000.0 + 0.5 {
        if trace_sort {
            elog!(
                LOG,
                "uuid_abbrev: aborting abbreviation at cardinality %f below threshold %f after %lld values (%d rows)",
                abbr_card,
                (*uss).input_count as f64 / 2000.0 + 0.5,
                (*uss).input_count,
                memtupcount
            );
        }
        return true;
    }

    if trace_sort {
        elog!(
            LOG,
            "uuid_abbrev: cardinality %f after %lld values (%d rows)",
            abbr_card,
            (*uss).input_count,
            memtupcount
        );
    }

    false
}

/*
 * Conversion routine for sortsupport.  Converts original uuid representation
 * to abbreviated key representation.  Our encoding strategy is simple -- pack
 * the first `sizeof(Datum)` bytes of uuid data into a Datum (on little-endian
 * machines, the bytes are stored in reverse order), and treat it as an
 * unsigned integer.
 */
unsafe extern "C" fn uuid_abbrev_convert(original: Datum, ssup: SortSupport) -> Datum {
    let uss: *mut uuid_sortsupport_state = (*ssup).ssup_extra as *mut uuid_sortsupport_state;
    let authoritative: *mut pg_uuid_t = DatumGetUUIDP(original);
    /* uninitialized in the C; Rust needs a value before &raw mut */
    let mut res: Datum = 0;

    memcpy(
        (&raw mut res) as *mut c_void,
        (&raw const (*authoritative).data) as *const c_void,
        size_of::<Datum>(),
    );
    (*uss).input_count += 1;

    if (*uss).estimating {
        let tmp: uint32;

        tmp = DatumGetUInt32(res) ^ (DatumGetUInt64(res) >> 32) as uint32;

        addHyperLogLog(&raw mut (*uss).abbr_card, DatumGetUInt32(hash_uint32(tmp)));
    }

    /*
     * Byteswap on little-endian machines.
     *
     * This is needed so that ssup_datum_unsigned_cmp() (an unsigned integer
     * 3-way comparator) works correctly on all platforms.  If we didn't do
     * this, the comparator would have to call memcmp() with a pair of
     * pointers to the first byte of each abbreviated key, which is slower.
     */
    res = DatumBigEndianToNative(res);

    res
}

#[allow(unused_variables)]
unsafe extern "C" fn uuid_decrement(rel: Relation, existing: Datum, underflow: *mut bool) -> Datum {
    let uuid: *mut pg_uuid_t;

    uuid = palloc(UUID_LEN as Size) as *mut pg_uuid_t;
    memcpy(
        uuid as *mut c_void,
        DatumGetUUIDP(existing) as *const c_void,
        UUID_LEN as usize,
    );
    let mut i: c_int = UUID_LEN - 1;
    while i >= 0 {
        if (*uuid).data[i as usize] > 0 {
            (*uuid).data[i as usize] -= 1;
            *underflow = false;
            return UUIDPGetDatum(uuid);
        }
        (*uuid).data[i as usize] = UCHAR_MAX as c_uchar;
        i -= 1;
    }

    pfree(uuid as *mut c_void); /* cannot leak memory */

    /* return value is undefined */
    *underflow = true;
    0 as Datum
}

#[allow(unused_variables)]
unsafe extern "C" fn uuid_increment(rel: Relation, existing: Datum, overflow: *mut bool) -> Datum {
    let uuid: *mut pg_uuid_t;

    uuid = palloc(UUID_LEN as Size) as *mut pg_uuid_t;
    memcpy(
        uuid as *mut c_void,
        DatumGetUUIDP(existing) as *const c_void,
        UUID_LEN as usize,
    );
    let mut i: c_int = UUID_LEN - 1;
    while i >= 0 {
        /* the unsigned char is promoted to int for the comparison */
        if ((*uuid).data[i as usize] as c_int) < UCHAR_MAX {
            (*uuid).data[i as usize] += 1;
            *overflow = false;
            return UUIDPGetDatum(uuid);
        }
        (*uuid).data[i as usize] = 0;
        i -= 1;
    }

    pfree(uuid as *mut c_void); /* cannot leak memory */

    /* return value is undefined */
    *overflow = true;
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_skipsupport(fcinfo: FunctionCallInfo) -> Datum {
    let sksup: SkipSupport = PG_GETARG_POINTER(fcinfo, 0) as SkipSupport;
    let uuid_min: *mut pg_uuid_t = palloc(UUID_LEN as Size) as *mut pg_uuid_t;
    let uuid_max: *mut pg_uuid_t = palloc(UUID_LEN as Size) as *mut pg_uuid_t;

    memset(
        (&raw mut (*uuid_min).data) as *mut c_void,
        0x00,
        UUID_LEN as usize,
    );
    memset(
        (&raw mut (*uuid_max).data) as *mut c_void,
        0xFF,
        UUID_LEN as usize,
    );

    (*sksup).decrement = Some(uuid_decrement);
    (*sksup).increment = Some(uuid_increment);
    (*sksup).low_elem = UUIDPGetDatum(uuid_min);
    (*sksup).high_elem = UUIDPGetDatum(uuid_max);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/* hash index support */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_hash(fcinfo: FunctionCallInfo) -> Datum {
    let key: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 0);

    hash_any((&raw const (*key).data) as *const c_uchar, UUID_LEN)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_hash_extended(fcinfo: FunctionCallInfo) -> Datum {
    let key: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 0);

    hash_any_extended(
        (&raw const (*key).data) as *const c_uchar,
        UUID_LEN,
        PG_GETARG_INT64(fcinfo, 1) as uint64,
    )
}

/*
 * Set the given UUID version and the variant bits
 */
#[inline]
unsafe fn uuid_set_version(uuid: *mut pg_uuid_t, version: c_uchar) {
    /* set version field, top four bits */
    /* each unsigned char is promoted to int; the int is truncated back */
    (*uuid).data[6] = (((*uuid).data[6] as c_int & 0x0f) | ((version as c_int) << 4)) as c_uchar;

    /* set variant field, top two bits are 1, 0 */
    (*uuid).data[8] = (((*uuid).data[8] as c_int & 0x3f) | 0x80) as c_uchar;
}

/*
 * Generate UUID version 4.
 *
 * All UUID bytes are filled with strong random numbers except version and
 * variant bits.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gen_random_uuid(_fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(gen_random_uuid);
    let uuid: *mut pg_uuid_t = palloc(UUID_LEN as Size) as *mut pg_uuid_t;

    if !pg_strong_random(uuid as *mut c_void, UUID_LEN as usize) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!("could not generate random values")
        );
    }

    /*
     * Set magic numbers for a "version 4" (pseudorandom) UUID and variant,
     * see https://datatracker.ietf.org/doc/html/rfc9562#name-uuid-version-4
     */
    uuid_set_version(uuid, 4);

    UUIDPGetDatum(uuid)
}

/*
 * Get the current timestamp with nanosecond precision for UUID generation.
 * The returned timestamp is ensured to be at least SUBMS_MINIMAL_STEP greater
 * than the previous returned timestamp (on this backend).
 */
#[inline]
unsafe fn get_real_time_ns_ascending() -> int64 {
    static mut previous_ns: int64 = 0;
    let mut ns: int64;

    /* Get the current real timestamp */

    /*
     * #ifdef _MSC_VER: the gettimeofday() branch is not ported; the C
     * builds it only with the MSVC compiler.
     */
    #[cfg(target_env = "msvc")]
    compile_error!("uuid.rs: the _MSC_VER branch of get_real_time_ns_ascending() is not ported");

    #[cfg(not(target_env = "msvc"))]
    {
        let mut tmp = MaybeUninit::<timespec>::uninit();

        /*
         * We don't use gettimeofday(), instead use clock_gettime() with
         * CLOCK_REALTIME where available in order to get a high-precision
         * (nanoseconds) real timestamp.
         *
         * Note while a timestamp returned by clock_gettime() with CLOCK_REALTIME
         * is nanosecond-precision on most Unix-like platforms, on some platforms
         * such as macOS it's restricted to microsecond-precision.
         */
        clock_gettime(CLOCK_REALTIME, tmp.as_mut_ptr());
        /* time_t and long are int64 on every supported platform */
        ns = ((*tmp.as_ptr()).tv_sec as int64)
            .wrapping_mul(NS_PER_S)
            .wrapping_add((*tmp.as_ptr()).tv_nsec as int64);
    }

    /* Guarantee the minimal step advancement of the timestamp */
    if previous_ns.wrapping_add(SUBMS_MINIMAL_STEP_NS) >= ns {
        ns = previous_ns.wrapping_add(SUBMS_MINIMAL_STEP_NS);
    }
    previous_ns = ns;

    ns
}

/*
 * Generate UUID version 7 per RFC 9562, with the given timestamp.
 *
 * UUID version 7 consists of a Unix timestamp in milliseconds (48 bits) and
 * 74 random bits, excluding the required version and variant bits. To ensure
 * monotonicity in scenarios of high-frequency UUID generation, we employ the
 * method "Replace Leftmost Random Bits with Increased Clock Precision (Method 3)",
 * described in the RFC. This method utilizes 12 bits from the "rand_a" bits
 * to store a 1/4096 (or 2^12) fraction of sub-millisecond precision.
 *
 * unix_ts_ms is a number of milliseconds since start of the UNIX epoch,
 * and sub_ms is a number of nanoseconds within millisecond. These values are
 * used for time-dependent bits of UUID.
 *
 * NB: all numbers here are unsigned, unix_ts_ms cannot be negative per RFC.
 */
unsafe fn generate_uuidv7(unix_ts_ms: uint64, sub_ms: uint32) -> *mut pg_uuid_t {
    pg_func!(generate_uuidv7);
    let uuid: *mut pg_uuid_t = palloc(UUID_LEN as Size) as *mut pg_uuid_t;
    let increased_clock_precision: uint32;

    /* Fill in time part */
    (*uuid).data[0] = (unix_ts_ms >> 40) as c_uchar;
    (*uuid).data[1] = (unix_ts_ms >> 32) as c_uchar;
    (*uuid).data[2] = (unix_ts_ms >> 24) as c_uchar;
    (*uuid).data[3] = (unix_ts_ms >> 16) as c_uchar;
    (*uuid).data[4] = (unix_ts_ms >> 8) as c_uchar;
    (*uuid).data[5] = unix_ts_ms as c_uchar;

    /*
     * sub-millisecond timestamp fraction (SUBMS_BITS bits, not
     * SUBMS_MINIMAL_STEP_BITS)
     */
    /*
     * The int (1 << SUBMS_BITS) is converted to uint32 for the product, which
     * is converted to int64 for the division by NS_PER_MS; the quotient is
     * truncated to uint32 by the assignment.
     */
    increased_clock_precision =
        ((sub_ms.wrapping_mul((1 << SUBMS_BITS) as uint32) as int64) / NS_PER_MS) as uint32;

    /* Fill the increased clock precision to "rand_a" bits */
    (*uuid).data[6] = (increased_clock_precision >> 8) as c_uchar;
    (*uuid).data[7] = increased_clock_precision as c_uchar;

    /* fill everything after the increased clock precision with random bytes */
    if !pg_strong_random(
        (&raw mut (*uuid).data[8]) as *mut c_void,
        (UUID_LEN - 8) as usize,
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!("could not generate random values")
        );
    }

    /* #if SUBMS_MINIMAL_STEP_BITS == 10 */
    if SUBMS_MINIMAL_STEP_BITS == 10 {
        /*
         * On systems that have only 10 bits of sub-ms precision,  2 least
         * significant are dependent on other time-specific bits, and they do not
         * contribute to uniqueness. To make these bit random we mix in two bits
         * from CSPRNG. SUBMS_MINIMAL_STEP is chosen so that we still guarantee
         * monotonicity despite altering these bits.
         */
        (*uuid).data[7] = ((*uuid).data[7] as c_int ^ ((*uuid).data[8] as c_int >> 6)) as c_uchar;
    }

    /*
     * Set magic numbers for a "version 7" (pseudorandom) UUID and variant,
     * see https://www.rfc-editor.org/rfc/rfc9562#name-version-field
     */
    uuid_set_version(uuid, 7);

    uuid
}

/*
 * Generate UUID version 7 with the current timestamp.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuidv7(_fcinfo: FunctionCallInfo) -> Datum {
    let ns: int64 = get_real_time_ns_ascending();
    /* each int64 argument is converted to the parameter's type */
    let uuid: *mut pg_uuid_t =
        generate_uuidv7((ns / NS_PER_MS) as uint64, (ns % NS_PER_MS) as uint32);

    UUIDPGetDatum(uuid)
}

/*
 * Similar to uuidv7() but with the timestamp adjusted by the given interval.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuidv7_interval(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(uuidv7_interval);
    let shift: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let mut ts: TimestampTz;
    let uuid: *mut pg_uuid_t;
    let ns: int64 = get_real_time_ns_ascending();
    let us: int64;

    /* Reject infinite intervals before any arithmetic */
    if INTERVAL_NOT_FINITE(shift) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("interval out of range for UUID version 7"),
            errdetail!("UUID version 7 does not support infinite intervals.")
        );
    }

    /*
     * Shift the current timestamp by the given interval. To calculate time
     * shift correctly, we convert the UNIX epoch to TimestampTz and use
     * timestamptz_pl_interval(). This calculation is done with microsecond
     * precision.
     */

    ts = ((ns / NS_PER_US) as TimestampTz).wrapping_sub(PG_UNIX_EPOCH_OFFSET_US);

    /* Compute time shift */
    ts = DatumGetTimestampTz(DirectFunctionCall2(
        timestamptz_pl_interval,
        TimestampTzGetDatum(ts),
        IntervalPGetDatum(shift),
    ));

    /*
     * Reject timestamps outside the range representable by UUID version 7's
     * 48-bit millisecond field. We compare in PostgreSQL-epoch units so that
     * the subsequent conversion to Unix-epoch microseconds cannot overflow.
     */
    if ts < UUIDV7_MIN_TIMESTAMP || ts > UUIDV7_MAX_TIMESTAMP {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range for UUID version 7"),
            errdetail!(
                "UUID version 7 supports timestamps from 1970-01-01 to approximately year 10889."
            )
        );
    }

    /* Convert the TimestampTz value to a Unix-epoch timestamp in usec */
    us = ts + PG_UNIX_EPOCH_OFFSET_US;

    /* Generate an UUIDv7 */
    /* each int64 argument is converted to the parameter's type */
    uuid = generate_uuidv7(
        (us / US_PER_MS) as uint64,
        ((us % US_PER_MS) * NS_PER_US + ns % NS_PER_US) as uint32,
    );

    UUIDPGetDatum(uuid)
}

/*
 * Start of a Gregorian epoch == date2j(1582,10,15)
 * We cast it to 64-bit because it's used in overflow-prone computations
 */
/* #define GREGORIAN_EPOCH_JDATE  INT64CONST(2299161) */
const GREGORIAN_EPOCH_JDATE: int64 = 2299161;

/*
 * Extract timestamp from UUID.
 *
 * Returns null if not RFC 9562 variant or not a version that has a timestamp.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_extract_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let uuid: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 0);
    let version: c_int;
    let tms: uint64;
    let ts: TimestampTz;

    /* check if RFC 9562 variant */
    if ((*uuid).data[8] as c_int & 0xc0) != 0x80 {
        PG_RETURN_NULL!(fcinfo);
    }

    version = (*uuid).data[6] as c_int >> 4;

    if version == 1 {
        /* the bit fields are disjoint, so no sum carries */
        tms = (((*uuid).data[0] as uint64) << 24)
            + (((*uuid).data[1] as uint64) << 16)
            + (((*uuid).data[2] as uint64) << 8)
            + ((*uuid).data[3] as uint64)
            + (((*uuid).data[4] as uint64) << 40)
            + (((*uuid).data[5] as uint64) << 32)
            + ((((*uuid).data[6] as uint64) & 0xf) << 56)
            + (((*uuid).data[7] as uint64) << 48);

        /* convert 100-ns intervals to us, then adjust */
        /*
         * The subtrahend is computed in uint64, so the int64 (tms / 10) is
         * converted to uint64 for the subtraction and the difference is
         * converted back to TimestampTz by the assignment.
         */
        ts = (((tms / 10) as TimestampTz as uint64).wrapping_sub(
            (POSTGRES_EPOCH_JDATE as uint64)
                .wrapping_sub(GREGORIAN_EPOCH_JDATE as uint64)
                .wrapping_mul(SECS_PER_DAY as uint64)
                .wrapping_mul(USECS_PER_SEC as uint64),
        )) as TimestampTz;
        return TimestampTzGetDatum(ts);
    }

    if version == 7 {
        /*
         * The first term is an unsigned char promoted to int, converted to
         * uint64 for the sum.  The bit fields are disjoint, so no sum
         * carries.
         */
        tms = ((*uuid).data[5] as c_int as uint64)
            + (((*uuid).data[4] as uint64) << 8)
            + (((*uuid).data[3] as uint64) << 16)
            + (((*uuid).data[2] as uint64) << 24)
            + (((*uuid).data[1] as uint64) << 32)
            + (((*uuid).data[0] as uint64) << 40);

        /* convert ms to us, then adjust */
        /* US_PER_MS is converted to uint64 for the product; tms < 2^48 */
        ts = (tms * US_PER_MS as uint64) as TimestampTz - PG_UNIX_EPOCH_OFFSET_US;

        return TimestampTzGetDatum(ts);
    }

    /* not a timestamp-containing UUID version */
    PG_RETURN_NULL!(fcinfo);
}

/*
 * Extract UUID version.
 *
 * Returns null if not RFC 9562 variant.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_extract_version(fcinfo: FunctionCallInfo) -> Datum {
    let uuid: *mut pg_uuid_t = PG_GETARG_UUID_P(fcinfo, 0);
    let version: uint16;

    /* check if RFC 9562 variant */
    if ((*uuid).data[8] as c_int & 0xc0) != 0x80 {
        PG_RETURN_NULL!(fcinfo);
    }

    version = ((*uuid).data[6] as c_int >> 4) as uint16;

    UInt16GetDatum(version)
}

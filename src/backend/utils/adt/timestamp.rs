/*-------------------------------------------------------------------------
 *
 * timestamp.rs
 *	  Functions for the built-in SQL types "timestamp" and "interval".
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/timestamp.rs
 *
 * Ported from timestamp.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, size_of, zeroed};
use core::ptr::{null, null_mut};

use pg_sys::libc::{
    INT_MAX, INT_MIN, fabs, floor, isdigit, isinf, isnan, memcpy, memset, rint, strcpy,
};
use pg_sys::*;

pg_check_decl!(anytimestamp_typmod_check(_, _));
pg_check_decl!(timestamp_in(_));
pg_check_decl!(timestamp_out(_));
pg_check_decl!(timestamp_recv(_));
pg_check_decl!(timestamp_send(_));
pg_check_decl!(timestamptypmodin(_));
pg_check_decl!(timestamptypmodout(_));
pg_check_decl!(timestamp_support(_));
pg_check_decl!(timestamp_scale(_));
pg_check_decl!(AdjustTimestampForTypmod(_, _, _));
pg_check_decl!(timestamptz_in(_));
pg_check_decl!(make_timestamp(_));
pg_check_decl!(make_timestamptz(_));
pg_check_decl!(make_timestamptz_at_timezone(_));
pg_check_decl!(float8_timestamptz(_));
pg_check_decl!(timestamptz_out(_));
pg_check_decl!(timestamptz_recv(_));
pg_check_decl!(timestamptz_send(_));
pg_check_decl!(timestamptztypmodin(_));
pg_check_decl!(timestamptztypmodout(_));
pg_check_decl!(timestamptz_scale(_));
pg_check_decl!(interval_in(_));
pg_check_decl!(interval_out(_));
pg_check_decl!(interval_recv(_));
pg_check_decl!(interval_send(_));
pg_check_decl!(intervaltypmodin(_));
pg_check_decl!(intervaltypmodout(_));
pg_check_decl!(interval_support(_));
pg_check_decl!(interval_scale(_));
pg_check_decl!(make_interval(_));
pg_check_decl!(EncodeSpecialTimestamp(_, _));
pg_check_decl!(now(_));
pg_check_decl!(statement_timestamp(_));
pg_check_decl!(clock_timestamp(_));
pg_check_decl!(pg_postmaster_start_time(_));
pg_check_decl!(pg_conf_load_time(_));
pg_check_decl!(GetCurrentTimestamp());
pg_check_decl!(GetSQLCurrentTimestamp(_));
pg_check_decl!(GetSQLLocalTimestamp(_));
pg_check_decl!(timeofday(_));
pg_check_decl!(TimestampDifference(_, _, _, _));
pg_check_decl!(TimestampDifferenceMilliseconds(_, _));
pg_check_decl!(TimestampDifferenceExceeds(_, _, _));
pg_check_decl!(TimestampDifferenceExceedsSeconds(_, _, _));
pg_check_decl!(time_t_to_timestamptz(_));
pg_check_decl!(timestamptz_to_time_t(_));
pg_check_decl!(timestamptz_to_str(_));
pg_check_decl!(dt2time(_, _, _, _, _));
pg_check_decl!(timestamp2tm(_, _, _, _, _, _));
pg_check_decl!(tm2timestamp(_, _, _, _));
pg_check_decl!(interval2itm(_, _));
pg_check_decl!(itm2interval(_, _));
pg_check_decl!(itmin2interval(_, _));
pg_check_decl!(timestamp_finite(_));
pg_check_decl!(interval_finite(_));
pg_check_decl!(GetEpochTime(_));
pg_check_decl!(SetEpochTimestamp());
pg_check_decl!(timestamp_cmp_internal(_, _));
pg_check_decl!(timestamp_eq(_));
pg_check_decl!(timestamp_ne(_));
pg_check_decl!(timestamp_lt(_));
pg_check_decl!(timestamp_gt(_));
pg_check_decl!(timestamp_le(_));
pg_check_decl!(timestamp_ge(_));
pg_check_decl!(timestamp_cmp(_));
pg_check_decl!(timestamp_sortsupport(_));
pg_check_decl!(timestamp_skipsupport(_));
pg_check_decl!(timestamp_hash(_));
pg_check_decl!(timestamp_hash_extended(_));
pg_check_decl!(timestamptz_hash(_));
pg_check_decl!(timestamptz_hash_extended(_));
pg_check_decl!(timestamp_cmp_timestamptz_internal(_, _));
pg_check_decl!(timestamp_eq_timestamptz(_));
pg_check_decl!(timestamp_ne_timestamptz(_));
pg_check_decl!(timestamp_lt_timestamptz(_));
pg_check_decl!(timestamp_gt_timestamptz(_));
pg_check_decl!(timestamp_le_timestamptz(_));
pg_check_decl!(timestamp_ge_timestamptz(_));
pg_check_decl!(timestamp_cmp_timestamptz(_));
pg_check_decl!(timestamptz_eq_timestamp(_));
pg_check_decl!(timestamptz_ne_timestamp(_));
pg_check_decl!(timestamptz_lt_timestamp(_));
pg_check_decl!(timestamptz_gt_timestamp(_));
pg_check_decl!(timestamptz_le_timestamp(_));
pg_check_decl!(timestamptz_ge_timestamp(_));
pg_check_decl!(timestamptz_cmp_timestamp(_));
pg_check_decl!(interval_eq(_));
pg_check_decl!(interval_ne(_));
pg_check_decl!(interval_lt(_));
pg_check_decl!(interval_gt(_));
pg_check_decl!(interval_le(_));
pg_check_decl!(interval_ge(_));
pg_check_decl!(interval_cmp(_));
pg_check_decl!(interval_hash(_));
pg_check_decl!(interval_hash_extended(_));
pg_check_decl!(overlaps_timestamp(_));
pg_check_decl!(timestamp_smaller(_));
pg_check_decl!(timestamp_larger(_));
pg_check_decl!(timestamp_mi(_));
pg_check_decl!(interval_justify_interval(_));
pg_check_decl!(interval_justify_hours(_));
pg_check_decl!(interval_justify_days(_));
pg_check_decl!(timestamp_pl_interval(_));
pg_check_decl!(timestamp_mi_interval(_));
pg_check_decl!(timestamptz_pl_interval(_));
pg_check_decl!(timestamptz_mi_interval(_));
pg_check_decl!(timestamptz_pl_interval_at_zone(_));
pg_check_decl!(timestamptz_mi_interval_at_zone(_));
pg_check_decl!(interval_um(_));
pg_check_decl!(interval_smaller(_));
pg_check_decl!(interval_larger(_));
pg_check_decl!(interval_pl(_));
pg_check_decl!(interval_mi(_));
pg_check_decl!(interval_mul(_));
pg_check_decl!(mul_d_interval(_));
pg_check_decl!(interval_div(_));
pg_check_decl!(in_range_timestamptz_interval(_));
pg_check_decl!(in_range_timestamp_interval(_));
pg_check_decl!(in_range_interval_interval(_));
pg_check_decl!(interval_avg_accum(_));
pg_check_decl!(interval_avg_combine(_));
pg_check_decl!(interval_avg_serialize(_));
pg_check_decl!(interval_avg_deserialize(_));
pg_check_decl!(interval_avg_accum_inv(_));
pg_check_decl!(interval_avg(_));
pg_check_decl!(interval_sum(_));
pg_check_decl!(timestamp_age(_));
pg_check_decl!(timestamptz_age(_));
pg_check_decl!(timestamp_bin(_));
pg_check_decl!(timestamp_trunc(_));
pg_check_decl!(timestamptz_bin(_));
pg_check_decl!(timestamptz_trunc(_));
pg_check_decl!(timestamptz_trunc_zone(_));
pg_check_decl!(interval_trunc(_));
pg_check_decl!(isoweek2j(_, _));
pg_check_decl!(isoweek2date(_, _, _, _));
pg_check_decl!(isoweekdate2date(_, _, _, _, _));
pg_check_decl!(date2isoweek(_, _, _));
pg_check_decl!(date2isoyear(_, _, _));
pg_check_decl!(date2isoyearday(_, _, _));
pg_check_decl!(timestamp_part(_));
pg_check_decl!(extract_timestamp(_));
pg_check_decl!(timestamptz_part(_));
pg_check_decl!(extract_timestamptz(_));
pg_check_decl!(interval_part(_));
pg_check_decl!(extract_interval(_));
pg_check_decl!(timestamp_zone(_));
pg_check_decl!(timestamp_izone(_));
pg_check_decl!(TimestampTimestampTzRequiresRewrite());
pg_check_decl!(timestamp_timestamptz(_));
pg_check_decl!(timestamp2timestamptz_safe(_, _));
pg_check_decl!(timestamptz_timestamp(_));
pg_check_decl!(timestamptz2timestamp_safe(_, _));
pg_check_decl!(timestamptz_zone(_));
pg_check_decl!(timestamptz_izone(_));
pg_check_decl!(generate_series_timestamp(_));
pg_check_decl!(generate_series_timestamptz(_));
pg_check_decl!(generate_series_timestamptz_at_zone(_));
pg_check_decl!(generate_series_timestamp_support(_));
pg_check_decl!(timestamp_at_local(_));
pg_check_decl!(timestamptz_at_local(_));

/* Set at postmaster start */
#[unsafe(no_mangle)]
pub static mut PgStartTime: TimestampTz = 0;

/* Set at configuration reload */
#[unsafe(no_mangle)]
pub static mut PgReloadTime: TimestampTz = 0;

/* PgStartTime and PgReloadTime have the type utils/timestamp.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut TimestampTz; 2] = [&raw mut pg_sys::PgStartTime, &raw mut PgStartTime];
        let _: [*mut TimestampTz; 2] = [&raw mut pg_sys::PgReloadTime, &raw mut PgReloadTime];
    }
};

#[repr(C)]
struct generate_series_timestamp_fctx {
    current: Timestamp,
    finish: Timestamp,
    step: Interval,
    step_sign: c_int,
}

#[repr(C)]
struct generate_series_timestamptz_fctx {
    current: TimestampTz,
    finish: TimestampTz,
    step: Interval,
    step_sign: c_int,
    attimezone: *mut pg_tz,
}

/*
 * The transition datatype for interval aggregates is declared as internal.
 * It's a pointer to an IntervalAggState allocated in the aggregate context.
 */
#[repr(C)]
struct IntervalAggState {
    N: int64,       /* count of finite intervals processed */
    sumX: Interval, /* sum of finite intervals processed */
    /* These counts are *not* included in N!  Use IA_TOTAL_COUNT() as needed */
    pInfcount: int64, /* count of +infinity intervals */
    nInfcount: int64, /* count of -infinity intervals */
}

/*
 * #define IA_TOTAL_COUNT(ia) \
 *	((ia)->N + (ia)->pInfcount + (ia)->nInfcount)
 *
 * The sum is computed in int64, as the C's is.
 */
unsafe fn IA_TOTAL_COUNT(ia: *const IntervalAggState) -> int64 {
    (*ia)
        .N
        .wrapping_add((*ia).pInfcount)
        .wrapping_add((*ia).nInfcount)
}

/*
 * The C declares the static functions time2t, dt2local,
 * AdjustIntervalForTypmod, timestamp2timestamptz, timestamptz2timestamp,
 * EncodeSpecialInterval and interval_um_internal ahead of their
 * definitions here; Rust needs no forward declarations.
 */

/* common code for timestamptypmodin and timestamptztypmodin */
unsafe fn anytimestamp_typmodin(istz: bool, ta: *mut ArrayType) -> int32 {
    pg_func!(anytimestamp_typmodin);
    let tl: *mut int32;
    let mut n: c_int = 0;

    tl = ArrayGetIntegerTypmods(ta, &raw mut n);

    /*
     * we're not too tense about good error message here because grammar
     * shouldn't allow wrong number of modifiers for TIMESTAMP
     */
    if n != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid type modifier")
        );
    }

    anytimestamp_typmod_check(istz, *tl.add(0))
}

/* exported so parse_expr.c can use it */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn anytimestamp_typmod_check(istz: bool, mut typmod: int32) -> int32 {
    pg_func!(anytimestamp_typmod_check);
    if typmod < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "TIMESTAMP(%d)%s precision must not be negative",
                typmod,
                if istz {
                    c" WITH TIME ZONE".as_ptr()
                } else {
                    c"".as_ptr()
                }
            )
        );
    }
    if typmod > MAX_TIMESTAMP_PRECISION {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "TIMESTAMP(%d)%s precision reduced to maximum allowed, %d",
                typmod,
                if istz {
                    c" WITH TIME ZONE".as_ptr()
                } else {
                    c"".as_ptr()
                },
                MAX_TIMESTAMP_PRECISION
            )
        );
        typmod = MAX_TIMESTAMP_PRECISION;
    }

    typmod
}

/* common code for timestamptypmodout and timestamptztypmodout */
unsafe fn anytimestamp_typmodout(istz: bool, typmod: int32) -> *mut c_char {
    let tz: *const c_char = if istz {
        c" with time zone".as_ptr()
    } else {
        c" without time zone".as_ptr()
    };

    if typmod >= 0 {
        psprintf!("(%d)%s", typmod as c_int, tz)
    } else {
        pstrdup(tz)
    }
}

/*****************************************************************************
 *	 USER I/O ROUTINES														 *
 *****************************************************************************/

/*
 * timestamp_in()
 * Convert a string to internal form.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamp_in);
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    /* #ifdef NOT_USED: Oid typelem = PG_GETARG_OID(1); */
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: Timestamp = 0;
    let mut fsec: fsec_t = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut tz: c_int = 0;
    let mut dtype: c_int = 0;
    let mut nf: c_int = 0;
    let mut dterr: c_int;
    let mut field: [*mut c_char; MAXDATEFIELDS as usize] = [null_mut(); MAXDATEFIELDS as usize];
    let mut ftype: [c_int; MAXDATEFIELDS as usize] = [0; MAXDATEFIELDS as usize];
    let mut workbuf: [c_char; (MAXDATELEN + MAXDATEFIELDS) as usize] =
        [0; (MAXDATELEN + MAXDATEFIELDS) as usize];
    let mut extra = MaybeUninit::<DateTimeErrorExtra>::uninit();

    dterr = ParseDateTime(
        str,
        workbuf.as_mut_ptr(),
        size_of::<[c_char; (MAXDATELEN + MAXDATEFIELDS) as usize]>(),
        field.as_mut_ptr(),
        ftype.as_mut_ptr(),
        MAXDATEFIELDS,
        &raw mut nf,
    );
    if dterr == 0 {
        dterr = DecodeDateTime(
            field.as_mut_ptr(),
            ftype.as_mut_ptr(),
            nf,
            &raw mut dtype,
            tm,
            &raw mut fsec,
            &raw mut tz,
            extra.as_mut_ptr(),
        );
    }
    if dterr != 0 {
        DateTimeParseError(
            dterr,
            extra.as_mut_ptr(),
            str,
            c"timestamp".as_ptr(),
            escontext,
        );
        PG_RETURN_NULL!(fcinfo);
    }

    match dtype {
        DTK_DATE => {
            if tm2timestamp(tm, fsec, null_mut(), &raw mut result) != 0 {
                ereturn!(
                    escontext,
                    0 as Datum,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range: \"%s\"", str)
                );
            }
        }

        DTK_EPOCH => {
            result = SetEpochTimestamp();
        }

        DTK_LATE => {
            TIMESTAMP_NOEND(&raw mut result);
        }

        DTK_EARLY => {
            TIMESTAMP_NOBEGIN(&raw mut result);
        }

        _ => {
            elog!(
                ERROR,
                "unexpected dtype %d while parsing timestamp \"%s\"",
                dtype,
                str
            );
            /* TIMESTAMP_NOEND(result); unreachable here */
        }
    }

    AdjustTimestampForTypmod(&raw mut result, typmod, escontext);

    TimestampGetDatum(result)
}

/*
 * timestamp_out()
 * Convert a timestamp to external form.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_out(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamp_out);
    let timestamp: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let result: *mut c_char;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut fsec: fsec_t = 0;
    let mut buf: [c_char; (MAXDATELEN + 1) as usize] = [0; (MAXDATELEN + 1) as usize];

    if TIMESTAMP_NOT_FINITE(timestamp) {
        EncodeSpecialTimestamp(timestamp, buf.as_mut_ptr());
    } else if timestamp2tm(
        timestamp,
        null_mut(),
        tm,
        &raw mut fsec,
        null_mut(),
        null_mut(),
    ) == 0
    {
        EncodeDateTime(tm, fsec, false, 0, null(), DateStyle, buf.as_mut_ptr());
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    result = pstrdup(buf.as_ptr());
    CStringGetDatum(result)
}

/*
 *		timestamp_recv			- converts external binary format to timestamp
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamp_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    /* #ifdef NOT_USED: Oid typelem = PG_GETARG_OID(1); */
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let mut timestamp: Timestamp;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut fsec: fsec_t = 0;

    timestamp = pq_getmsgint64(buf) as Timestamp;

    /* range check: see if timestamp_out would like it */
    if TIMESTAMP_NOT_FINITE(timestamp) {
        /* ok */
    } else if timestamp2tm(
        timestamp,
        null_mut(),
        tm,
        &raw mut fsec,
        null_mut(),
        null_mut(),
    ) != 0
        || !IS_VALID_TIMESTAMP(timestamp)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    AdjustTimestampForTypmod(&raw mut timestamp, typmod, null_mut());

    TimestampGetDatum(timestamp)
}

/*
 *		timestamp_send			- converts timestamp to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_send(fcinfo: FunctionCallInfo) -> Datum {
    let timestamp: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint64(buf.as_mut_ptr(), timestamp as uint64);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptypmodin(fcinfo: FunctionCallInfo) -> Datum {
    let ta: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

    Int32GetDatum(anytimestamp_typmodin(false, ta))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptypmodout(fcinfo: FunctionCallInfo) -> Datum {
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 0);

    CStringGetDatum(anytimestamp_typmodout(false, typmod))
}

/*
 * timestamp_support()
 *
 * Planner support function for the timestamp_scale() and timestamptz_scale()
 * length coercion functions (we need not distinguish them here).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestSimplify) {
        let req: *mut SupportRequestSimplify = rawreq as *mut SupportRequestSimplify;

        ret = TemporalSimplify(MAX_TIMESTAMP_PRECISION, (*req).fcall as *mut Node);
    }

    PointerGetDatum(ret)
}

/*
 * timestamp_scale()
 * Adjust time type for specified scale factor.
 * Used by PostgreSQL type system to stuff columns.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_scale(fcinfo: FunctionCallInfo) -> Datum {
    let timestamp: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut result: Timestamp;

    result = timestamp;

    if !AdjustTimestampForTypmod(&raw mut result, typmod, (*fcinfo).context) {
        PG_RETURN_NULL!(fcinfo);
    }

    TimestampGetDatum(result)
}

/*
 * AdjustTimestampForTypmod --- round off a timestamp to suit given typmod
 * Works for either timestamp or timestamptz.
 *
 * Returns true on success, false on failure (if escontext points to an
 * ErrorSaveContext; otherwise errors are thrown).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AdjustTimestampForTypmod(
    time: *mut Timestamp,
    typmod: int32,
    escontext: *mut Node,
) -> bool {
    pg_func!(AdjustTimestampForTypmod);
    static TimestampScales: [int64; (MAX_TIMESTAMP_PRECISION + 1) as usize] = [
        1000000i64, 100000i64, 10000i64, 1000i64, 100i64, 10i64, 1i64,
    ];

    static TimestampOffsets: [int64; (MAX_TIMESTAMP_PRECISION + 1) as usize] =
        [500000i64, 50000i64, 5000i64, 500i64, 50i64, 5i64, 0i64];

    if !TIMESTAMP_NOT_FINITE(*time) && (typmod != -1) && (typmod != MAX_TIMESTAMP_PRECISION) {
        if typmod < 0 || typmod > MAX_TIMESTAMP_PRECISION {
            ereturn!(
                escontext,
                false,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "timestamp(%d) precision must be between %d and %d",
                    typmod,
                    0,
                    MAX_TIMESTAMP_PRECISION
                )
            );
        }

        /* typmod is in [0, MAX_TIMESTAMP_PRECISION] here */
        if *time >= 0i64 {
            *time = ((*time).wrapping_add(TimestampOffsets[typmod as usize])
                / TimestampScales[typmod as usize])
                .wrapping_mul(TimestampScales[typmod as usize]);
        } else {
            *time = (((*time)
                .wrapping_neg()
                .wrapping_add(TimestampOffsets[typmod as usize])
                / TimestampScales[typmod as usize])
                .wrapping_mul(TimestampScales[typmod as usize]))
            .wrapping_neg();
        }
    }

    true
}

/*
 * timestamptz_in()
 * Convert a string to internal form.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamptz_in);
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    /* #ifdef NOT_USED: Oid typelem = PG_GETARG_OID(1); */
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: TimestampTz = 0;
    let mut fsec: fsec_t = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut tz: c_int = 0;
    let mut dtype: c_int = 0;
    let mut nf: c_int = 0;
    let mut dterr: c_int;
    let mut field: [*mut c_char; MAXDATEFIELDS as usize] = [null_mut(); MAXDATEFIELDS as usize];
    let mut ftype: [c_int; MAXDATEFIELDS as usize] = [0; MAXDATEFIELDS as usize];
    let mut workbuf: [c_char; (MAXDATELEN + MAXDATEFIELDS) as usize] =
        [0; (MAXDATELEN + MAXDATEFIELDS) as usize];
    let mut extra = MaybeUninit::<DateTimeErrorExtra>::uninit();

    dterr = ParseDateTime(
        str,
        workbuf.as_mut_ptr(),
        size_of::<[c_char; (MAXDATELEN + MAXDATEFIELDS) as usize]>(),
        field.as_mut_ptr(),
        ftype.as_mut_ptr(),
        MAXDATEFIELDS,
        &raw mut nf,
    );
    if dterr == 0 {
        dterr = DecodeDateTime(
            field.as_mut_ptr(),
            ftype.as_mut_ptr(),
            nf,
            &raw mut dtype,
            tm,
            &raw mut fsec,
            &raw mut tz,
            extra.as_mut_ptr(),
        );
    }
    if dterr != 0 {
        DateTimeParseError(
            dterr,
            extra.as_mut_ptr(),
            str,
            c"timestamp with time zone".as_ptr(),
            escontext,
        );
        PG_RETURN_NULL!(fcinfo);
    }

    match dtype {
        DTK_DATE => {
            if tm2timestamp(tm, fsec, &raw mut tz, &raw mut result) != 0 {
                ereturn!(
                    escontext,
                    0 as Datum,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range: \"%s\"", str)
                );
            }
        }

        DTK_EPOCH => {
            result = SetEpochTimestamp();
        }

        DTK_LATE => {
            TIMESTAMP_NOEND(&raw mut result);
        }

        DTK_EARLY => {
            TIMESTAMP_NOBEGIN(&raw mut result);
        }

        _ => {
            elog!(
                ERROR,
                "unexpected dtype %d while parsing timestamptz \"%s\"",
                dtype,
                str
            );
            /* TIMESTAMP_NOEND(result); unreachable here */
        }
    }

    AdjustTimestampForTypmod(&raw mut result, typmod, escontext);

    TimestampTzGetDatum(result)
}

/*
 * Try to parse a timezone specification, and return its timezone offset value
 * if it's acceptable.  Otherwise, an error is thrown.
 *
 * Note: some code paths update tm->tm_isdst, and some don't; current callers
 * don't care, so we don't bother being consistent.
 */
unsafe fn parse_sane_timezone(tm: *mut pg_tm, zone: *mut text) -> c_int {
    pg_func!(parse_sane_timezone);
    let mut tzname: [c_char; (TZ_STRLEN_MAX + 1) as usize] = [0; (TZ_STRLEN_MAX + 1) as usize];
    let dterr: c_int;
    let mut tz: c_int = 0;

    text_to_cstring_buffer(
        zone,
        tzname.as_mut_ptr(),
        size_of::<[c_char; (TZ_STRLEN_MAX + 1) as usize]>(),
    );

    /*
     * Look up the requested timezone.  First we try to interpret it as a
     * numeric timezone specification; if DecodeTimezone decides it doesn't
     * like the format, we try timezone abbreviations and names.
     *
     * Note pg_tzset happily parses numeric input that DecodeTimezone would
     * reject.  To avoid having it accept input that would otherwise be seen
     * as invalid, it's enough to disallow having a digit in the first
     * position of our input string.
     */
    if isdigit(*tzname.as_ptr() as c_uchar as c_int) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "invalid input syntax for type %s: \"%s\"",
                c"numeric time zone".as_ptr(),
                tzname.as_ptr()
            ),
            errhint!("Numeric time zones must have \"-\" or \"+\" as first character.")
        );
    }

    dterr = DecodeTimezone(tzname.as_ptr(), &raw mut tz);
    if dterr != 0 {
        let type_: c_int;
        let mut val: c_int = 0;
        let mut tzp: *mut pg_tz = null_mut();

        if dterr == DTERR_TZDISP_OVERFLOW {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("numeric time zone \"%s\" out of range", tzname.as_ptr())
            );
        } else if dterr != DTERR_BAD_FORMAT {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("time zone \"%s\" not recognized", tzname.as_ptr())
            );
        }

        type_ = DecodeTimezoneName(tzname.as_ptr(), &raw mut val, &raw mut tzp);

        if type_ == TZNAME_FIXED_OFFSET {
            /* fixed-offset abbreviation */
            tz = val.wrapping_neg();
        } else if type_ == TZNAME_DYNTZ {
            /* dynamic-offset abbreviation, resolve using specified time */
            tz = DetermineTimeZoneAbbrevOffset(tm, tzname.as_ptr(), tzp);
        } else {
            /* full zone name */
            tz = DetermineTimeZoneOffset(tm, tzp);
        }
    }

    tz
}

/*
 * Look up the requested timezone, returning a pg_tz struct.
 *
 * This is the same as DecodeTimezoneNameToTz, but starting with a text Datum.
 */
unsafe fn lookup_timezone(zone: *mut text) -> *mut pg_tz {
    let mut tzname: [c_char; (TZ_STRLEN_MAX + 1) as usize] = [0; (TZ_STRLEN_MAX + 1) as usize];

    text_to_cstring_buffer(
        zone,
        tzname.as_mut_ptr(),
        size_of::<[c_char; (TZ_STRLEN_MAX + 1) as usize]>(),
    );

    DecodeTimezoneNameToTz(tzname.as_ptr())
}

/*
 * make_timestamp_internal
 *		workhorse for make_timestamp and make_timestamptz
 */
unsafe fn make_timestamp_internal(
    year: c_int,
    month: c_int,
    day: c_int,
    hour: c_int,
    min: c_int,
    sec: f64,
) -> Timestamp {
    pg_func!(make_timestamp_internal);
    let mut tm: pg_tm = zeroed();
    let date: TimeOffset;
    let time: TimeOffset;
    let dterr: c_int;
    let mut bc: bool = false;
    let mut result: Timestamp = 0;

    tm.tm_year = year;
    tm.tm_mon = month;
    tm.tm_mday = day;

    /* Handle negative years as BC */
    if tm.tm_year < 0 {
        bc = true;
        tm.tm_year = tm.tm_year.wrapping_neg();
    }

    dterr = ValidateDate(DTK_DATE_M, false, false, bc, &raw mut tm);

    if dterr != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_FIELD_OVERFLOW),
            errmsg!(
                "date field value out of range: %d-%02d-%02d",
                year,
                month,
                day
            )
        );
    }

    if !IS_VALID_JULIAN(tm.tm_year, tm.tm_mon, tm.tm_mday) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("date out of range: %d-%02d-%02d", year, month, day)
        );
    }

    date =
        date2j(tm.tm_year, tm.tm_mon, tm.tm_mday).wrapping_sub(POSTGRES_EPOCH_JDATE) as TimeOffset;

    /* Check for time overflow */
    if float_time_overflows(hour, min, sec) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_FIELD_OVERFLOW),
            errmsg!(
                "time field value out of range: %d:%02d:%02g",
                hour,
                min,
                sec
            )
        );
    }

    /* This should match tm2time */
    /*
     * float_time_overflows() has checked that hour is in [0, 24], min in
     * [0, 59] and rint(sec * USECS_PER_SEC) in [0, 60000000], so the int
     * arithmetic cannot overflow and the (int64) conversion is defined.
     */
    time = ((((hour.wrapping_mul(MINS_PER_HOUR).wrapping_add(min)).wrapping_mul(SECS_PER_MINUTE))
        as int64)
        .wrapping_mul(USECS_PER_SEC))
    .wrapping_add(rint(sec * USECS_PER_SEC as f64) as int64);

    if pg_mul_s64_overflow(date, USECS_PER_DAY, &raw mut result)
        || pg_add_s64_overflow(result, time, &raw mut result)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!(
                "timestamp out of range: %d-%02d-%02d %d:%02d:%02g",
                year,
                month,
                day,
                hour,
                min,
                sec
            )
        );
    }

    /* final range check catches just-out-of-range timestamps */
    if !IS_VALID_TIMESTAMP(result) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!(
                "timestamp out of range: %d-%02d-%02d %d:%02d:%02g",
                year,
                month,
                day,
                hour,
                min,
                sec
            )
        );
    }

    result
}

/*
 * make_timestamp() - timestamp constructor
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let year: int32 = PG_GETARG_INT32(fcinfo, 0);
    let month: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mday: int32 = PG_GETARG_INT32(fcinfo, 2);
    let hour: int32 = PG_GETARG_INT32(fcinfo, 3);
    let min: int32 = PG_GETARG_INT32(fcinfo, 4);
    let sec: float8 = PG_GETARG_FLOAT8(fcinfo, 5);
    let result: Timestamp;

    result = make_timestamp_internal(year, month, mday, hour, min, sec);

    TimestampGetDatum(result)
}

/*
 * make_timestamptz() - timestamp with time zone constructor
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let year: int32 = PG_GETARG_INT32(fcinfo, 0);
    let month: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mday: int32 = PG_GETARG_INT32(fcinfo, 2);
    let hour: int32 = PG_GETARG_INT32(fcinfo, 3);
    let min: int32 = PG_GETARG_INT32(fcinfo, 4);
    let sec: float8 = PG_GETARG_FLOAT8(fcinfo, 5);
    let result: Timestamp;

    result = make_timestamp_internal(year, month, mday, hour, min, sec);

    TimestampTzGetDatum(timestamp2timestamptz(result))
}

/*
 * Construct a timestamp with time zone.
 *		As above, but the time zone is specified as seventh argument.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_timestamptz_at_timezone(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(make_timestamptz_at_timezone);
    let year: int32 = PG_GETARG_INT32(fcinfo, 0);
    let month: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mday: int32 = PG_GETARG_INT32(fcinfo, 2);
    let hour: int32 = PG_GETARG_INT32(fcinfo, 3);
    let min: int32 = PG_GETARG_INT32(fcinfo, 4);
    let sec: float8 = PG_GETARG_FLOAT8(fcinfo, 5);
    let zone: *mut text = PG_GETARG_TEXT_PP(fcinfo, 6);
    let result: TimestampTz;
    let timestamp: Timestamp;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tz: c_int;
    let mut fsec: fsec_t = 0;

    timestamp = make_timestamp_internal(year, month, mday, hour, min, sec);

    if timestamp2tm(
        timestamp,
        null_mut(),
        tt.as_mut_ptr(),
        &raw mut fsec,
        null_mut(),
        null_mut(),
    ) != 0
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    tz = parse_sane_timezone(tt.as_mut_ptr(), zone);

    result = dt2local(timestamp, tz.wrapping_neg());

    if !IS_VALID_TIMESTAMP(result) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    TimestampTzGetDatum(result)
}

/*
 * to_timestamp(double precision)
 * Convert UNIX epoch to timestamptz.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(float8_timestamptz);
    let mut seconds: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let mut result: TimestampTz = 0;

    /* Deal with NaN and infinite inputs ... */
    if isnan(seconds) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp cannot be NaN")
        );
    }

    if isinf(seconds) != 0 {
        if seconds < 0.0 {
            TIMESTAMP_NOBEGIN(&raw mut result);
        } else {
            TIMESTAMP_NOEND(&raw mut result);
        }
    } else {
        /* Out of range? */
        if seconds < SECS_PER_DAY as float8 * (DATETIME_MIN_JULIAN - UNIX_EPOCH_JDATE) as float8
            || seconds
                >= SECS_PER_DAY as float8 * (TIMESTAMP_END_JULIAN - UNIX_EPOCH_JDATE) as float8
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range: \"%g\"", seconds)
            );
        }

        /* Convert UNIX epoch to Postgres epoch */
        seconds -= ((POSTGRES_EPOCH_JDATE - UNIX_EPOCH_JDATE) * SECS_PER_DAY) as float8;

        seconds = rint(seconds * USECS_PER_SEC as float8);
        /*
         * The range test above keeps seconds within about 2^63 microseconds
         * of the Postgres epoch (the upper bound is END_TIMESTAMP, below
         * PG_INT64_MAX), so the (int64) conversion is defined.
         */
        result = seconds as int64;

        /* Recheck in case roundoff produces something just out of range */
        if !IS_VALID_TIMESTAMP(result) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!(
                    "timestamp out of range: \"%g\"",
                    PG_GETARG_FLOAT8(fcinfo, 0)
                )
            );
        }
    }

    TimestampGetDatum(result)
}

/*
 * timestamptz_out()
 * Convert a timestamp to external form.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_out(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamptz_out);
    let dt: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let result: *mut c_char;
    let mut tz: c_int = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut fsec: fsec_t = 0;
    let mut tzn: *const c_char = null();
    let mut buf: [c_char; (MAXDATELEN + 1) as usize] = [0; (MAXDATELEN + 1) as usize];

    if TIMESTAMP_NOT_FINITE(dt) {
        EncodeSpecialTimestamp(dt, buf.as_mut_ptr());
    } else if timestamp2tm(dt, &raw mut tz, tm, &raw mut fsec, &raw mut tzn, null_mut()) == 0 {
        EncodeDateTime(tm, fsec, true, tz, tzn, DateStyle, buf.as_mut_ptr());
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    result = pstrdup(buf.as_ptr());
    CStringGetDatum(result)
}

/*
 *		timestamptz_recv			- converts external binary format to timestamptz
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamptz_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    /* #ifdef NOT_USED: Oid typelem = PG_GETARG_OID(1); */
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let mut timestamp: TimestampTz;
    let mut tz: c_int = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut fsec: fsec_t = 0;

    timestamp = pq_getmsgint64(buf) as TimestampTz;

    /* range check: see if timestamptz_out would like it */
    if TIMESTAMP_NOT_FINITE(timestamp) {
        /* ok */
    } else if timestamp2tm(
        timestamp,
        &raw mut tz,
        tm,
        &raw mut fsec,
        null_mut(),
        null_mut(),
    ) != 0
        || !IS_VALID_TIMESTAMP(timestamp)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    AdjustTimestampForTypmod(&raw mut timestamp, typmod, null_mut());

    TimestampTzGetDatum(timestamp)
}

/*
 *		timestamptz_send			- converts timestamptz to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_send(fcinfo: FunctionCallInfo) -> Datum {
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint64(buf.as_mut_ptr(), timestamp as uint64);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptztypmodin(fcinfo: FunctionCallInfo) -> Datum {
    let ta: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

    Int32GetDatum(anytimestamp_typmodin(true, ta))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptztypmodout(fcinfo: FunctionCallInfo) -> Datum {
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 0);

    CStringGetDatum(anytimestamp_typmodout(true, typmod))
}

/*
 * timestamptz_scale()
 * Adjust time type for specified scale factor.
 * Used by PostgreSQL type system to stuff columns.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_scale(fcinfo: FunctionCallInfo) -> Datum {
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut result: TimestampTz;

    result = timestamp;

    if !AdjustTimestampForTypmod(&raw mut result, typmod, (*fcinfo).context) {
        PG_RETURN_NULL!(fcinfo);
    }

    TimestampTzGetDatum(result)
}

/*
 * interval_in()
 * Convert a string to internal form.
 *
 * External format(s):
 *	Uses the generic date/time parsing and decoding routines.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(interval_in);
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    /* #ifdef NOT_USED: Oid typelem = PG_GETARG_OID(1); */
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let escontext: *mut Node = (*fcinfo).context;
    let result: *mut Interval;
    let mut tt = MaybeUninit::<pg_itm_in>::uninit();
    let itm_in: *mut pg_itm_in = tt.as_mut_ptr();
    let mut dtype: c_int = 0;
    let mut nf: c_int = 0;
    let range: c_int;
    let mut dterr: c_int;
    let mut field: [*mut c_char; MAXDATEFIELDS as usize] = [null_mut(); MAXDATEFIELDS as usize];
    let mut ftype: [c_int; MAXDATEFIELDS as usize] = [0; MAXDATEFIELDS as usize];
    let mut workbuf: [c_char; 256] = [0; 256];
    let mut extra = MaybeUninit::<DateTimeErrorExtra>::uninit();

    (*itm_in).tm_year = 0;
    (*itm_in).tm_mon = 0;
    (*itm_in).tm_mday = 0;
    (*itm_in).tm_usec = 0;

    if typmod >= 0 {
        range = INTERVAL_RANGE(typmod);
    } else {
        range = INTERVAL_FULL_RANGE;
    }

    dterr = ParseDateTime(
        str,
        workbuf.as_mut_ptr(),
        size_of::<[c_char; 256]>(),
        field.as_mut_ptr(),
        ftype.as_mut_ptr(),
        MAXDATEFIELDS,
        &raw mut nf,
    );
    if dterr == 0 {
        dterr = DecodeInterval(
            field.as_mut_ptr(),
            ftype.as_mut_ptr(),
            nf,
            range,
            &raw mut dtype,
            itm_in,
        );
    }

    /* if those functions think it's a bad format, try ISO8601 style */
    if dterr == DTERR_BAD_FORMAT {
        dterr = DecodeISO8601Interval(str, &raw mut dtype, itm_in);
    }

    if dterr != 0 {
        if dterr == DTERR_FIELD_OVERFLOW {
            dterr = DTERR_INTERVAL_OVERFLOW;
        }
        DateTimeParseError(
            dterr,
            extra.as_mut_ptr(),
            str,
            c"interval".as_ptr(),
            escontext,
        );
        PG_RETURN_NULL!(fcinfo);
    }

    result = palloc_object::<Interval>();

    match dtype {
        DTK_DELTA => {
            if itmin2interval(itm_in, result) != 0 {
                ereturn!(
                    escontext,
                    0 as Datum,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("interval out of range")
                );
            }
        }

        DTK_LATE => {
            INTERVAL_NOEND(result);
        }

        DTK_EARLY => {
            INTERVAL_NOBEGIN(result);
        }

        _ => {
            elog!(
                ERROR,
                "unexpected dtype %d while parsing interval \"%s\"",
                dtype,
                str
            );
        }
    }

    AdjustIntervalForTypmod(result, typmod, escontext);

    IntervalPGetDatum(result)
}

/*
 * interval_out()
 * Convert a time span to external form.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_out(fcinfo: FunctionCallInfo) -> Datum {
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let result: *mut c_char;
    let mut tt = MaybeUninit::<pg_itm>::uninit();
    let itm: *mut pg_itm = tt.as_mut_ptr();
    let mut buf: [c_char; (MAXDATELEN + 1) as usize] = [0; (MAXDATELEN + 1) as usize];

    if INTERVAL_NOT_FINITE(span) {
        EncodeSpecialInterval(span, buf.as_mut_ptr());
    } else {
        interval2itm(*span, itm);
        EncodeInterval(itm, IntervalStyle, buf.as_mut_ptr());
    }

    result = pstrdup(buf.as_ptr());
    CStringGetDatum(result)
}

/*
 *		interval_recv			- converts external binary format to interval
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    /* #ifdef NOT_USED: Oid typelem = PG_GETARG_OID(1); */
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let interval: *mut Interval;

    interval = palloc_object::<Interval>();

    (*interval).time = pq_getmsgint64(buf);
    (*interval).day = pq_getmsgint(buf, size_of::<int32>() as c_int) as int32;
    (*interval).month = pq_getmsgint(buf, size_of::<int32>() as c_int) as int32;

    AdjustIntervalForTypmod(interval, typmod, null_mut());

    IntervalPGetDatum(interval)
}

/*
 *		interval_send			- converts interval to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_send(fcinfo: FunctionCallInfo) -> Datum {
    let interval: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint64(buf.as_mut_ptr(), (*interval).time as uint64);
    pq_sendint32(buf.as_mut_ptr(), (*interval).day as uint32);
    pq_sendint32(buf.as_mut_ptr(), (*interval).month as uint32);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * The interval typmod stores a "range" in its high 16 bits and a "precision"
 * in its low 16 bits.  Both contribute to defining the resolution of the
 * type.  Range addresses resolution granules larger than one second, and
 * precision specifies resolution below one second.  This representation can
 * express all SQL standard resolutions, but we implement them all in terms of
 * truncating rightward from some position.  Range is a bitmap of permitted
 * fields, but only the temporally-smallest such field is significant to our
 * calculations.  Precision is a count of sub-second decimal places to retain.
 * Setting all bits (INTERVAL_FULL_PRECISION) gives the same truncation
 * semantics as choosing MAX_INTERVAL_PRECISION.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn intervaltypmodin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(intervaltypmodin);
    let ta: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let tl: *mut int32;
    let mut n: c_int = 0;
    let typmod: int32;

    tl = ArrayGetIntegerTypmods(ta, &raw mut n);

    /*
     * tl[0] - interval range (fields bitmask)	tl[1] - precision (optional)
     *
     * Note we must validate tl[0] even though it's normally guaranteed
     * correct by the grammar --- consider SELECT 'foo'::"interval"(1000).
     */
    if n > 0 {
        match *tl.add(0) {
            t if t == INTERVAL_MASK(YEAR)
                || t == INTERVAL_MASK(MONTH)
                || t == INTERVAL_MASK(DAY)
                || t == INTERVAL_MASK(HOUR)
                || t == INTERVAL_MASK(MINUTE)
                || t == INTERVAL_MASK(SECOND)
                || t == (INTERVAL_MASK(YEAR) | INTERVAL_MASK(MONTH))
                || t == (INTERVAL_MASK(DAY) | INTERVAL_MASK(HOUR))
                || t == (INTERVAL_MASK(DAY) | INTERVAL_MASK(HOUR) | INTERVAL_MASK(MINUTE))
                || t == (INTERVAL_MASK(DAY)
                    | INTERVAL_MASK(HOUR)
                    | INTERVAL_MASK(MINUTE)
                    | INTERVAL_MASK(SECOND))
                || t == (INTERVAL_MASK(HOUR) | INTERVAL_MASK(MINUTE))
                || t == (INTERVAL_MASK(HOUR) | INTERVAL_MASK(MINUTE) | INTERVAL_MASK(SECOND))
                || t == (INTERVAL_MASK(MINUTE) | INTERVAL_MASK(SECOND))
                || t == INTERVAL_FULL_RANGE =>
            { /* all OK */ }
            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("invalid INTERVAL type modifier")
                );
            }
        }
    }

    if n == 1 {
        if *tl.add(0) != INTERVAL_FULL_RANGE {
            typmod = INTERVAL_TYPMOD(INTERVAL_FULL_PRECISION, *tl.add(0));
        } else {
            typmod = -1;
        }
    } else if n == 2 {
        if *tl.add(1) < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("INTERVAL(%d) precision must not be negative", *tl.add(1))
            );
        }
        if *tl.add(1) > MAX_INTERVAL_PRECISION {
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "INTERVAL(%d) precision reduced to maximum allowed, %d",
                    *tl.add(1),
                    MAX_INTERVAL_PRECISION
                )
            );
            typmod = INTERVAL_TYPMOD(MAX_INTERVAL_PRECISION, *tl.add(0));
        } else {
            typmod = INTERVAL_TYPMOD(*tl.add(1), *tl.add(0));
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid INTERVAL type modifier")
        );
        /* typmod = 0; keep compiler quiet: unreachable here */
    }

    Int32GetDatum(typmod)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn intervaltypmodout(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(intervaltypmodout);
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 0);
    let res: *mut c_char = palloc(64) as *mut c_char;
    let fields: c_int;
    let precision: c_int;
    let fieldstr: *const c_char;

    if typmod < 0 {
        *res = b'\0' as c_char;
        return CStringGetDatum(res);
    }

    fields = INTERVAL_RANGE(typmod);
    precision = INTERVAL_PRECISION(typmod);

    match fields {
        f if f == INTERVAL_MASK(YEAR) => {
            fieldstr = c" year".as_ptr();
        }
        f if f == INTERVAL_MASK(MONTH) => {
            fieldstr = c" month".as_ptr();
        }
        f if f == INTERVAL_MASK(DAY) => {
            fieldstr = c" day".as_ptr();
        }
        f if f == INTERVAL_MASK(HOUR) => {
            fieldstr = c" hour".as_ptr();
        }
        f if f == INTERVAL_MASK(MINUTE) => {
            fieldstr = c" minute".as_ptr();
        }
        f if f == INTERVAL_MASK(SECOND) => {
            fieldstr = c" second".as_ptr();
        }
        f if f == (INTERVAL_MASK(YEAR) | INTERVAL_MASK(MONTH)) => {
            fieldstr = c" year to month".as_ptr();
        }
        f if f == (INTERVAL_MASK(DAY) | INTERVAL_MASK(HOUR)) => {
            fieldstr = c" day to hour".as_ptr();
        }
        f if f == (INTERVAL_MASK(DAY) | INTERVAL_MASK(HOUR) | INTERVAL_MASK(MINUTE)) => {
            fieldstr = c" day to minute".as_ptr();
        }
        f if f
            == (INTERVAL_MASK(DAY)
                | INTERVAL_MASK(HOUR)
                | INTERVAL_MASK(MINUTE)
                | INTERVAL_MASK(SECOND)) =>
        {
            fieldstr = c" day to second".as_ptr();
        }
        f if f == (INTERVAL_MASK(HOUR) | INTERVAL_MASK(MINUTE)) => {
            fieldstr = c" hour to minute".as_ptr();
        }
        f if f == (INTERVAL_MASK(HOUR) | INTERVAL_MASK(MINUTE) | INTERVAL_MASK(SECOND)) => {
            fieldstr = c" hour to second".as_ptr();
        }
        f if f == (INTERVAL_MASK(MINUTE) | INTERVAL_MASK(SECOND)) => {
            fieldstr = c" minute to second".as_ptr();
        }
        f if f == INTERVAL_FULL_RANGE => {
            fieldstr = c"".as_ptr();
        }
        _ => {
            /* The C passes the int typmod to %x, which reads it as an unsigned int */
            elog!(ERROR, "invalid INTERVAL typmod: 0x%x", typmod as c_uint);
            /* fieldstr = ""; unreachable here */
        }
    }

    if precision != INTERVAL_FULL_PRECISION {
        snprintf!(res, 64, "%s(%d)", fieldstr, precision);
    } else {
        snprintf!(res, 64, "%s", fieldstr);
    }

    CStringGetDatum(res)
}

/*
 * Given an interval typmod value, return a code for the least-significant
 * field that the typmod allows to be nonzero, for instance given
 * INTERVAL DAY TO HOUR we want to identify "hour".
 *
 * The results should be ordered by field significance, which means
 * we can't use the dt.h macros YEAR etc, because for some odd reason
 * they aren't ordered that way.  Instead, arbitrarily represent
 * SECOND = 0, MINUTE = 1, HOUR = 2, DAY = 3, MONTH = 4, YEAR = 5.
 */
unsafe fn intervaltypmodleastfield(typmod: int32) -> c_int {
    pg_func!(intervaltypmodleastfield);
    if typmod < 0 {
        return 0; /* SECOND */
    }

    match INTERVAL_RANGE(typmod) {
        r if r == INTERVAL_MASK(YEAR) => {
            return 5; /* YEAR */
        }
        r if r == INTERVAL_MASK(MONTH) => {
            return 4; /* MONTH */
        }
        r if r == INTERVAL_MASK(DAY) => {
            return 3; /* DAY */
        }
        r if r == INTERVAL_MASK(HOUR) => {
            return 2; /* HOUR */
        }
        r if r == INTERVAL_MASK(MINUTE) => {
            return 1; /* MINUTE */
        }
        r if r == INTERVAL_MASK(SECOND) => {
            return 0; /* SECOND */
        }
        r if r == (INTERVAL_MASK(YEAR) | INTERVAL_MASK(MONTH)) => {
            return 4; /* MONTH */
        }
        r if r == (INTERVAL_MASK(DAY) | INTERVAL_MASK(HOUR)) => {
            return 2; /* HOUR */
        }
        r if r == (INTERVAL_MASK(DAY) | INTERVAL_MASK(HOUR) | INTERVAL_MASK(MINUTE)) => {
            return 1; /* MINUTE */
        }
        r if r
            == (INTERVAL_MASK(DAY)
                | INTERVAL_MASK(HOUR)
                | INTERVAL_MASK(MINUTE)
                | INTERVAL_MASK(SECOND)) =>
        {
            return 0; /* SECOND */
        }
        r if r == (INTERVAL_MASK(HOUR) | INTERVAL_MASK(MINUTE)) => {
            return 1; /* MINUTE */
        }
        r if r == (INTERVAL_MASK(HOUR) | INTERVAL_MASK(MINUTE) | INTERVAL_MASK(SECOND)) => {
            return 0; /* SECOND */
        }
        r if r == (INTERVAL_MASK(MINUTE) | INTERVAL_MASK(SECOND)) => {
            return 0; /* SECOND */
        }
        r if r == INTERVAL_FULL_RANGE => {
            return 0; /* SECOND */
        }
        _ => {
            /* The C passes the int typmod to %x, which reads it as an unsigned int */
            elog!(ERROR, "invalid INTERVAL typmod: 0x%x", typmod as c_uint);
        }
    }
    /* return 0; can't get here, but keep compiler quiet */
}

/*
 * interval_support()
 *
 * Planner support function for interval_scale().
 *
 * Flatten superfluous calls to interval_scale().  The interval typmod is
 * complex to permit accepting and regurgitating all SQL standard variations.
 * For truncation purposes, it boils down to a single, simple granularity.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestSimplify) {
        let req: *mut SupportRequestSimplify = rawreq as *mut SupportRequestSimplify;
        let expr: *mut FuncExpr = (*req).fcall;
        let typmod: *mut Node;

        Assert!(list_length((*expr).args) >= 2);

        typmod = *lsecond((*expr).args) as *mut Node;

        if IsA(typmod, T_Const) && !(*(typmod as *mut Const)).constisnull {
            let source: *mut Node = *linitial((*expr).args) as *mut Node;
            let new_typmod: int32 = DatumGetInt32((*(typmod as *mut Const)).constvalue);
            let noop: bool;

            if new_typmod < 0 {
                noop = true;
            } else {
                let old_typmod: int32 = exprTypmod(source);
                let old_least_field: c_int;
                let new_least_field: c_int;
                let old_precis: c_int;
                let new_precis: c_int;

                old_least_field = intervaltypmodleastfield(old_typmod);
                new_least_field = intervaltypmodleastfield(new_typmod);
                if old_typmod < 0 {
                    old_precis = INTERVAL_FULL_PRECISION;
                } else {
                    old_precis = INTERVAL_PRECISION(old_typmod);
                }
                new_precis = INTERVAL_PRECISION(new_typmod);

                /*
                 * Cast is a no-op if least field stays the same or decreases
                 * while precision stays the same or increases.  But
                 * precision, which is to say, sub-second precision, only
                 * affects ranges that include SECOND.
                 */
                noop = (new_least_field <= old_least_field)
                    && (old_least_field > 0 /* SECOND */
                        || new_precis >= MAX_INTERVAL_PRECISION
                        || new_precis >= old_precis);
            }
            if noop {
                ret = relabel_to_typmod(source, new_typmod);
            }
        }
    }

    PointerGetDatum(ret)
}

/*
 * interval_scale()
 * Adjust interval type for specified fields.
 * Used by PostgreSQL type system to stuff columns.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_scale(fcinfo: FunctionCallInfo) -> Datum {
    let interval: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 1);
    let result: *mut Interval;

    result = palloc_object::<Interval>();
    *result = *interval;

    if !AdjustIntervalForTypmod(result, typmod, (*fcinfo).context) {
        PG_RETURN_NULL!(fcinfo);
    }

    IntervalPGetDatum(result)
}

/*
 *	Adjust interval for specified precision, in both YEAR to SECOND
 *	range and sub-second precision.
 *
 * Returns true on success, false on failure (if escontext points to an
 * ErrorSaveContext; otherwise errors are thrown).
 */
#[allow(clippy::if_same_then_else)] /* the C's if/else chain, one branch per range */
unsafe fn AdjustIntervalForTypmod(
    interval: *mut Interval,
    typmod: int32,
    escontext: *mut Node,
) -> bool {
    pg_func!(AdjustIntervalForTypmod);
    static IntervalScales: [int64; (MAX_INTERVAL_PRECISION + 1) as usize] = [
        1000000i64, 100000i64, 10000i64, 1000i64, 100i64, 10i64, 1i64,
    ];

    static IntervalOffsets: [int64; (MAX_INTERVAL_PRECISION + 1) as usize] =
        [500000i64, 50000i64, 5000i64, 500i64, 50i64, 5i64, 0i64];

    /* Typmod has no effect on infinite intervals */
    if INTERVAL_NOT_FINITE(interval) {
        return true;
    }

    /*
     * Unspecified range and precision? Then not necessary to adjust. Setting
     * typmod to -1 is the convention for all data types.
     */
    if typmod >= 0 {
        let range: c_int = INTERVAL_RANGE(typmod);
        let precision: c_int = INTERVAL_PRECISION(typmod);

        /*
         * Our interpretation of intervals with a limited set of fields is
         * that fields to the right of the last one specified are zeroed out,
         * but those to the left of it remain valid.  Thus for example there
         * is no operational difference between INTERVAL YEAR TO MONTH and
         * INTERVAL MONTH.  In some cases we could meaningfully enforce that
         * higher-order fields are zero; for example INTERVAL DAY could reject
         * nonzero "month" field.  However that seems a bit pointless when we
         * can't do it consistently.  (We cannot enforce a range limit on the
         * highest expected field, since we do not have any equivalent of
         * SQL's <interval leading field precision>.)  If we ever decide to
         * revisit this, interval_support will likely require adjusting.
         *
         * Note: before PG 8.4 we interpreted a limited set of fields as
         * actually causing a "modulo" operation on a given value, potentially
         * losing high-order as well as low-order information.  But there is
         * no support for such behavior in the standard, and it seems fairly
         * undesirable on data consistency grounds anyway.  Now we only
         * perform truncation or rounding of low-order fields.
         */
        if range == INTERVAL_FULL_RANGE {
            /* Do nothing... */
        } else if range == INTERVAL_MASK(YEAR) {
            (*interval).month = ((*interval).month / MONTHS_PER_YEAR) * MONTHS_PER_YEAR;
            (*interval).day = 0;
            (*interval).time = 0;
        } else if range == INTERVAL_MASK(MONTH) {
            (*interval).day = 0;
            (*interval).time = 0;
        }
        /* YEAR TO MONTH */
        else if range == (INTERVAL_MASK(YEAR) | INTERVAL_MASK(MONTH)) {
            (*interval).day = 0;
            (*interval).time = 0;
        } else if range == INTERVAL_MASK(DAY) {
            (*interval).time = 0;
        } else if range == INTERVAL_MASK(HOUR) {
            (*interval).time = ((*interval).time / USECS_PER_HOUR) * USECS_PER_HOUR;
        } else if range == INTERVAL_MASK(MINUTE) {
            (*interval).time = ((*interval).time / USECS_PER_MINUTE) * USECS_PER_MINUTE;
        } else if range == INTERVAL_MASK(SECOND) {
            /* fractional-second rounding will be dealt with below */
        }
        /* DAY TO HOUR */
        else if range == (INTERVAL_MASK(DAY) | INTERVAL_MASK(HOUR)) {
            (*interval).time = ((*interval).time / USECS_PER_HOUR) * USECS_PER_HOUR;
        }
        /* DAY TO MINUTE */
        else if range == (INTERVAL_MASK(DAY) | INTERVAL_MASK(HOUR) | INTERVAL_MASK(MINUTE)) {
            (*interval).time = ((*interval).time / USECS_PER_MINUTE) * USECS_PER_MINUTE;
        }
        /* DAY TO SECOND */
        else if range
            == (INTERVAL_MASK(DAY)
                | INTERVAL_MASK(HOUR)
                | INTERVAL_MASK(MINUTE)
                | INTERVAL_MASK(SECOND))
        {
            /* fractional-second rounding will be dealt with below */
        }
        /* HOUR TO MINUTE */
        else if range == (INTERVAL_MASK(HOUR) | INTERVAL_MASK(MINUTE)) {
            (*interval).time = ((*interval).time / USECS_PER_MINUTE) * USECS_PER_MINUTE;
        }
        /* HOUR TO SECOND */
        else if range == (INTERVAL_MASK(HOUR) | INTERVAL_MASK(MINUTE) | INTERVAL_MASK(SECOND)) {
            /* fractional-second rounding will be dealt with below */
        }
        /* MINUTE TO SECOND */
        else if range == (INTERVAL_MASK(MINUTE) | INTERVAL_MASK(SECOND)) {
            /* fractional-second rounding will be dealt with below */
        } else {
            elog!(ERROR, "unrecognized interval typmod: %d", typmod);
        }

        /* Need to adjust sub-second precision? */
        if precision != INTERVAL_FULL_PRECISION {
            if precision < 0 || precision > MAX_INTERVAL_PRECISION {
                ereturn!(
                    escontext,
                    false,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "interval(%d) precision must be between %d and %d",
                        precision,
                        0,
                        MAX_INTERVAL_PRECISION
                    )
                );
            }

            /* precision is in [0, MAX_INTERVAL_PRECISION] here */
            if (*interval).time >= 0i64 {
                if pg_add_s64_overflow(
                    (*interval).time,
                    IntervalOffsets[precision as usize],
                    &raw mut (*interval).time,
                ) {
                    ereturn!(
                        escontext,
                        false,
                        errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                        errmsg!("interval out of range")
                    );
                }
                (*interval).time -= (*interval).time % IntervalScales[precision as usize];
            } else {
                if pg_sub_s64_overflow(
                    (*interval).time,
                    IntervalOffsets[precision as usize],
                    &raw mut (*interval).time,
                ) {
                    ereturn!(
                        escontext,
                        false,
                        errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                        errmsg!("interval out of range")
                    );
                }
                (*interval).time -= (*interval).time % IntervalScales[precision as usize];
            }
        }
    }

    true
}

/*
 * make_interval - numeric Interval constructor
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_interval(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(make_interval);
    let years: int32 = PG_GETARG_INT32(fcinfo, 0);
    /*
     * months_, days_: "months" and "days" would shadow the months[] and days[]
     * arrays of utils/datetime.h
     */
    let months_: int32 = PG_GETARG_INT32(fcinfo, 1);
    let weeks: int32 = PG_GETARG_INT32(fcinfo, 2);
    let days_: int32 = PG_GETARG_INT32(fcinfo, 3);
    let hours: int32 = PG_GETARG_INT32(fcinfo, 4);
    let mins: int32 = PG_GETARG_INT32(fcinfo, 5);
    let mut secs: f64 = PG_GETARG_FLOAT8(fcinfo, 6);
    let result: *mut Interval;

    /* Each "goto out_of_range" of the C is a "break 'out_of_range". */
    'out_of_range: {
        /*
         * Reject out-of-range inputs.  We reject any input values that cause
         * integer overflow of the corresponding interval fields.
         */
        if isinf(secs) != 0 || isnan(secs) != 0 {
            break 'out_of_range;
        }

        result = palloc_object::<Interval>();

        /* years and months -> months */
        if pg_mul_s32_overflow(years, MONTHS_PER_YEAR, &raw mut (*result).month)
            || pg_add_s32_overflow((*result).month, months_, &raw mut (*result).month)
        {
            break 'out_of_range;
        }

        /* weeks and days -> days */
        if pg_mul_s32_overflow(weeks, DAYS_PER_WEEK, &raw mut (*result).day)
            || pg_add_s32_overflow((*result).day, days_, &raw mut (*result).day)
        {
            break 'out_of_range;
        }

        /* hours and mins -> usecs (cannot overflow 64-bit) */
        (*result).time = (hours as int64)
            .wrapping_mul(USECS_PER_HOUR)
            .wrapping_add((mins as int64).wrapping_mul(USECS_PER_MINUTE));

        /* secs -> usecs */
        secs = rint(float8_mul(secs, USECS_PER_SEC as float8));
        /* FLOAT8_FITS_IN_INT64 is tested first, so the (int64) conversion is defined */
        if !FLOAT8_FITS_IN_INT64(secs)
            || pg_add_s64_overflow((*result).time, secs as int64, &raw mut (*result).time)
        {
            break 'out_of_range;
        }

        /* make sure that the result is finite */
        if INTERVAL_NOT_FINITE(result) {
            break 'out_of_range;
        }

        return IntervalPGetDatum(result);
    }

    /* out_of_range: */
    ereport!(
        ERROR,
        errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
        errmsg!("interval out of range")
    );

    /* PG_RETURN_NULL(); keep compiler quiet: unreachable here */
}

/*
 * EncodeSpecialTimestamp()
 * Convert reserved timestamp data type to string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EncodeSpecialTimestamp(dt: Timestamp, str: *mut c_char) {
    pg_func!(EncodeSpecialTimestamp);
    if TIMESTAMP_IS_NOBEGIN(dt) {
        strcpy(str, EARLY.as_ptr());
    } else if TIMESTAMP_IS_NOEND(dt) {
        strcpy(str, LATE.as_ptr());
    } else {
        /* shouldn't happen */
        elog!(ERROR, "invalid argument for EncodeSpecialTimestamp");
    }
}

unsafe fn EncodeSpecialInterval(interval: *const Interval, str: *mut c_char) {
    pg_func!(EncodeSpecialInterval);
    if INTERVAL_IS_NOBEGIN(interval) {
        strcpy(str, EARLY.as_ptr());
    } else if INTERVAL_IS_NOEND(interval) {
        strcpy(str, LATE.as_ptr());
    } else {
        /* shouldn't happen */
        elog!(ERROR, "invalid argument for EncodeSpecialInterval");
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn now(_fcinfo: FunctionCallInfo) -> Datum {
    TimestampTzGetDatum(GetCurrentTransactionStartTimestamp())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn statement_timestamp(_fcinfo: FunctionCallInfo) -> Datum {
    TimestampTzGetDatum(GetCurrentStatementStartTimestamp())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn clock_timestamp(_fcinfo: FunctionCallInfo) -> Datum {
    TimestampTzGetDatum(GetCurrentTimestamp())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_postmaster_start_time(_fcinfo: FunctionCallInfo) -> Datum {
    TimestampTzGetDatum(PgStartTime)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_conf_load_time(_fcinfo: FunctionCallInfo) -> Datum {
    TimestampTzGetDatum(PgReloadTime)
}

/*
 * GetCurrentTimestamp -- get the current operating system time
 *
 * Result is in the form of a TimestampTz value, and is expressed to the
 * full precision of the gettimeofday() syscall
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCurrentTimestamp() -> TimestampTz {
    let mut result: TimestampTz;
    let mut tp = MaybeUninit::<timeval>::uninit();

    gettimeofday(tp.as_mut_ptr(), null_mut());

    result = ((*tp.as_ptr()).tv_sec as TimestampTz)
        .wrapping_sub(((POSTGRES_EPOCH_JDATE - UNIX_EPOCH_JDATE) * SECS_PER_DAY) as TimestampTz);
    result =
        (result.wrapping_mul(USECS_PER_SEC)).wrapping_add((*tp.as_ptr()).tv_usec as TimestampTz);

    result
}

/*
 * GetSQLCurrentTimestamp -- implements CURRENT_TIMESTAMP, CURRENT_TIMESTAMP(n)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSQLCurrentTimestamp(typmod: int32) -> TimestampTz {
    let mut ts: TimestampTz;

    ts = GetCurrentTransactionStartTimestamp();
    if typmod >= 0 {
        AdjustTimestampForTypmod(&raw mut ts, typmod, null_mut());
    }
    ts
}

/*
 * GetSQLLocalTimestamp -- implements LOCALTIMESTAMP, LOCALTIMESTAMP(n)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSQLLocalTimestamp(typmod: int32) -> Timestamp {
    let mut ts: Timestamp;

    ts = timestamptz2timestamp(GetCurrentTransactionStartTimestamp());
    if typmod >= 0 {
        AdjustTimestampForTypmod(&raw mut ts, typmod, null_mut());
    }
    ts
}

/*
 * timeofday(*) -- returns the current time as a text.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timeofday(_fcinfo: FunctionCallInfo) -> Datum {
    let mut tp = MaybeUninit::<timeval>::uninit();
    let tt: pg_time_t;
    let tm: *mut pg_tm;
    let mut part1: [c_char; 128] = [0; 128];
    let mut part2: [c_char; 128] = [0; 128];
    let mut buf: [c_char; 128 + 128 + 10] = [0; 128 + 128 + 10];

    gettimeofday(tp.as_mut_ptr(), null_mut());
    tt = (*tp.as_ptr()).tv_sec as pg_time_t;
    tm = pg_localtime(&raw const tt, session_timezone);

    pg_strftime(
        part1.as_mut_ptr(),
        size_of::<[c_char; 128]>(),
        c"%a %b %d %H:%M:%S".as_ptr(),
        tm,
    );
    pg_strftime(
        part2.as_mut_ptr(),
        size_of::<[c_char; 128]>(),
        c"%Y %Z".as_ptr(),
        tm,
    );
    snprintf!(
        buf.as_mut_ptr(),
        size_of::<[c_char; 128 + 128 + 10]>(),
        "%s.%06d %s",
        part1.as_ptr(),
        (*tp.as_ptr()).tv_usec as c_int,
        part2.as_ptr()
    );

    PointerGetDatum(cstring_to_text(buf.as_ptr()))
}

/*
 * TimestampDifference -- convert the difference between two timestamps
 *		into integer seconds and microseconds
 *
 * This is typically used to calculate a wait timeout for select(2),
 * which explains the otherwise-odd choice of output format.
 *
 * Both inputs must be ordinary finite timestamps (in current usage,
 * they'll be results from GetCurrentTimestamp()).
 *
 * We expect start_time <= stop_time.  If not, we return zeros,
 * since then we're already past the previously determined stop_time.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TimestampDifference(
    start_time: TimestampTz,
    stop_time: TimestampTz,
    secs: *mut c_long,
    microsecs: *mut c_int,
) {
    let diff: TimestampTz = stop_time.wrapping_sub(start_time);

    if diff <= 0 {
        *secs = 0;
        *microsecs = 0;
    } else {
        *secs = (diff / USECS_PER_SEC) as c_long;
        *microsecs = (diff % USECS_PER_SEC) as c_int;
    }
}

/*
 * TimestampDifferenceMilliseconds -- convert the difference between two
 * 		timestamps into integer milliseconds
 *
 * This is typically used to calculate a wait timeout for WaitLatch()
 * or a related function.  The choice of "long" as the result type
 * is to harmonize with that; furthermore, we clamp the result to at most
 * INT_MAX milliseconds, because that's all that WaitLatch() allows.
 *
 * We expect start_time <= stop_time.  If not, we return zero,
 * since then we're already past the previously determined stop_time.
 *
 * Subtracting finite and infinite timestamps works correctly, returning
 * zero or INT_MAX as appropriate.
 *
 * Note we round up any fractional millisecond, since waiting for just
 * less than the intended timeout is undesirable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TimestampDifferenceMilliseconds(
    start_time: TimestampTz,
    stop_time: TimestampTz,
) -> c_long {
    let mut diff: TimestampTz = 0;

    /* Deal with zero or negative elapsed time quickly. */
    if start_time >= stop_time {
        return 0;
    }
    /* To not fail with timestamp infinities, we must detect overflow. */
    if pg_sub_s64_overflow(stop_time, start_time, &raw mut diff) {
        return INT_MAX as c_long;
    }
    if diff >= ((INT_MAX as int64) * 1000i64 - 999) {
        INT_MAX as c_long
    } else {
        /* diff is below INT_MAX * 1000 - 999 here, so diff + 999 cannot overflow */
        (diff.wrapping_add(999) / 1000) as c_long
    }
}

/*
 * TimestampDifferenceExceeds -- report whether the difference between two
 *		timestamps is >= a threshold (expressed in milliseconds)
 *
 * Both inputs must be ordinary finite timestamps (in current usage,
 * they'll be results from GetCurrentTimestamp()).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TimestampDifferenceExceeds(
    start_time: TimestampTz,
    stop_time: TimestampTz,
    msec: c_int,
) -> bool {
    let diff: TimestampTz = stop_time.wrapping_sub(start_time);

    diff >= (msec as int64).wrapping_mul(1000i64)
}

/*
 * Check if the difference between two timestamps is >= a given
 * threshold (expressed in seconds).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TimestampDifferenceExceedsSeconds(
    start_time: TimestampTz,
    stop_time: TimestampTz,
    threshold_sec: c_int,
) -> bool {
    let mut secs: c_long = 0;
    let mut usecs: c_int = 0;

    /* Calculate the difference in seconds */
    TimestampDifference(start_time, stop_time, &raw mut secs, &raw mut usecs);

    secs >= threshold_sec as c_long
}

/*
 * Convert a time_t to TimestampTz.
 *
 * We do not use time_t internally in Postgres, but this is provided for use
 * by functions that need to interpret, say, a stat(2) result.
 *
 * To avoid having the function's ABI vary depending on the width of time_t,
 * we declare the argument as pg_time_t, which is cast-compatible with
 * time_t but always 64 bits wide (unless the platform has no 64-bit type).
 * This detail should be invisible to callers, at least at source code level.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_t_to_timestamptz(tm: pg_time_t) -> TimestampTz {
    let mut result: TimestampTz;

    result = (tm as TimestampTz)
        .wrapping_sub(((POSTGRES_EPOCH_JDATE - UNIX_EPOCH_JDATE) * SECS_PER_DAY) as TimestampTz);
    result = result.wrapping_mul(USECS_PER_SEC);

    result
}

/*
 * Convert a TimestampTz to time_t.
 *
 * This too is just marginally useful, but some places need it.
 *
 * To avoid having the function's ABI vary depending on the width of time_t,
 * we declare the result as pg_time_t, which is cast-compatible with
 * time_t but always 64 bits wide (unless the platform has no 64-bit type).
 * This detail should be invisible to callers, at least at source code level.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_to_time_t(t: TimestampTz) -> pg_time_t {
    let result: pg_time_t;

    result = ((t / USECS_PER_SEC)
        .wrapping_add(((POSTGRES_EPOCH_JDATE - UNIX_EPOCH_JDATE) * SECS_PER_DAY) as int64))
        as pg_time_t;

    result
}

/*
 * Produce a C-string representation of a TimestampTz.
 *
 * This is mostly for use in emitting messages.  The primary difference
 * from timestamptz_out is that we force the output format to ISO.  Note
 * also that the result is in a static buffer, not pstrdup'd.
 *
 * See also pg_strftime.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_to_str(t: TimestampTz) -> *const c_char {
    static mut buf: [c_char; (MAXDATELEN + 1) as usize] = [0; (MAXDATELEN + 1) as usize];
    let mut tz: c_int = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut fsec: fsec_t = 0;
    let mut tzn: *const c_char = null();

    if TIMESTAMP_NOT_FINITE(t) {
        EncodeSpecialTimestamp(t, (&raw mut buf) as *mut c_char);
    } else if timestamp2tm(t, &raw mut tz, tm, &raw mut fsec, &raw mut tzn, null_mut()) == 0 {
        EncodeDateTime(
            tm,
            fsec,
            true,
            tz,
            tzn,
            USE_ISO_DATES,
            (&raw mut buf) as *mut c_char,
        );
    } else {
        strlcpy(
            (&raw mut buf) as *mut c_char,
            c"(timestamp out of range)".as_ptr(),
            size_of::<[c_char; (MAXDATELEN + 1) as usize]>() as _,
        );
    }

    (&raw const buf) as *const c_char
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dt2time(
    jd: Timestamp,
    hour: *mut c_int,
    min: *mut c_int,
    sec: *mut c_int,
    fsec: *mut fsec_t,
) {
    let mut time: TimeOffset;

    time = jd;

    *hour = (time / USECS_PER_HOUR) as c_int;
    time = time.wrapping_sub((*hour as int64).wrapping_mul(USECS_PER_HOUR));
    *min = (time / USECS_PER_MINUTE) as c_int;
    time = time.wrapping_sub((*min as int64).wrapping_mul(USECS_PER_MINUTE));
    *sec = (time / USECS_PER_SEC) as c_int;
    *fsec = time.wrapping_sub((*sec as int64).wrapping_mul(USECS_PER_SEC)) as fsec_t;
} /* dt2time() */

/*
 * timestamp2tm() - Convert timestamp data type to POSIX time structure.
 *
 * Note that year is _not_ 1900-based, but is an explicit full value.
 * Also, month is one-based, _not_ zero-based.
 * Returns:
 *	 0 on success
 *	-1 on out of range
 *
 * If attimezone is NULL, the global timezone setting will be used.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp2tm(
    mut dt: Timestamp,
    tzp: *mut c_int,
    tm: *mut pg_tm,
    fsec: *mut fsec_t,
    tzn: *mut *const c_char,
    mut attimezone: *mut pg_tz,
) -> c_int {
    let mut date: Timestamp = 0;
    let mut time: Timestamp;
    let utime: pg_time_t;

    /* Use session timezone if caller asks for default */
    if attimezone.is_null() {
        attimezone = session_timezone;
    }

    time = dt;
    TMODULO(&raw mut time, &raw mut date, USECS_PER_DAY);

    if time < 0i64 {
        time = time.wrapping_add(USECS_PER_DAY);
        date = date.wrapping_sub(1);
    }

    /* add offset to go from J2000 back to standard Julian date */
    date = date.wrapping_add(POSTGRES_EPOCH_JDATE as Timestamp);

    /* Julian day routine does not work for negative Julian days */
    if date < 0 || date > INT_MAX as Timestamp {
        return -1;
    }

    /*
     * PERF: 19.0 calls j2date() and dt2time() here in every case.  When a
     * time zone conversion is wanted and the value fits pg_time_t, every
     * field they set except *fsec is overwritten from pg_localtime() below,
     * so there only *fsec is computed here: time is in [0, USECS_PER_DAY),
     * and dt2time()'s *fsec is time % USECS_PER_SEC.  The other cases call
     * both, as 19.0 does.
     */
    if !tzp.is_null() {
        let udt: Timestamp;
        let utime: pg_time_t;

        *fsec = (time % USECS_PER_SEC) as fsec_t;

        /* the same steps as below */
        udt = (dt.wrapping_sub(*fsec as Timestamp) / USECS_PER_SEC)
            .wrapping_add(((POSTGRES_EPOCH_JDATE - UNIX_EPOCH_JDATE) * SECS_PER_DAY) as Timestamp);
        utime = udt as pg_time_t;
        if utime as Timestamp == udt {
            let tx: *mut pg_tm = pg_localtime(&raw const utime, attimezone);

            (*tm).tm_year = (*tx).tm_year.wrapping_add(1900);
            (*tm).tm_mon = (*tx).tm_mon.wrapping_add(1);
            (*tm).tm_mday = (*tx).tm_mday;
            (*tm).tm_hour = (*tx).tm_hour;
            (*tm).tm_min = (*tx).tm_min;
            (*tm).tm_sec = (*tx).tm_sec;
            (*tm).tm_isdst = (*tx).tm_isdst;
            (*tm).tm_gmtoff = (*tx).tm_gmtoff;
            (*tm).tm_zone = (*tx).tm_zone;
            *tzp = (*tm).tm_gmtoff.wrapping_neg() as c_int;
            if !tzn.is_null() {
                *tzn = (*tm).tm_zone;
            }
            return 0;
        }
    }

    /* date is in [0, INT_MAX] here */
    j2date(
        date as c_int,
        &raw mut (*tm).tm_year,
        &raw mut (*tm).tm_mon,
        &raw mut (*tm).tm_mday,
    );
    dt2time(
        time,
        &raw mut (*tm).tm_hour,
        &raw mut (*tm).tm_min,
        &raw mut (*tm).tm_sec,
        fsec,
    );

    /* Done if no TZ conversion wanted */
    if tzp.is_null() {
        (*tm).tm_isdst = -1;
        (*tm).tm_gmtoff = 0;
        (*tm).tm_zone = null();
        if !tzn.is_null() {
            *tzn = null();
        }
        return 0;
    }

    /*
     * If the time falls within the range of pg_time_t, use pg_localtime() to
     * rotate to the local time zone.
     *
     * First, convert to an integral timestamp, avoiding possibly
     * platform-specific roundoff-in-wrong-direction errors, and adjust to
     * Unix epoch.  Then see if we can convert to pg_time_t without loss. This
     * coding avoids hardwiring any assumptions about the width of pg_time_t,
     * so it should behave sanely on machines without int64.
     */
    dt = (dt.wrapping_sub(*fsec as Timestamp) / USECS_PER_SEC)
        .wrapping_add(((POSTGRES_EPOCH_JDATE - UNIX_EPOCH_JDATE) * SECS_PER_DAY) as Timestamp);
    utime = dt as pg_time_t;
    if utime as Timestamp == dt {
        let tx: *mut pg_tm = pg_localtime(&raw const utime, attimezone);

        (*tm).tm_year = (*tx).tm_year.wrapping_add(1900);
        (*tm).tm_mon = (*tx).tm_mon.wrapping_add(1);
        (*tm).tm_mday = (*tx).tm_mday;
        (*tm).tm_hour = (*tx).tm_hour;
        (*tm).tm_min = (*tx).tm_min;
        (*tm).tm_sec = (*tx).tm_sec;
        (*tm).tm_isdst = (*tx).tm_isdst;
        (*tm).tm_gmtoff = (*tx).tm_gmtoff;
        (*tm).tm_zone = (*tx).tm_zone;
        *tzp = (*tm).tm_gmtoff.wrapping_neg() as c_int;
        if !tzn.is_null() {
            *tzn = (*tm).tm_zone;
        }
    } else {
        /*
         * When out of range of pg_time_t, treat as GMT
         */
        *tzp = 0;
        /* Mark this as *no* time zone available */
        (*tm).tm_isdst = -1;
        (*tm).tm_gmtoff = 0;
        (*tm).tm_zone = null();
        if !tzn.is_null() {
            *tzn = null();
        }
    }

    0
}

/*
 * tm2timestamp()
 * Convert a tm structure to a timestamp data type.
 * Note that year is _not_ 1900-based, but is an explicit full value.
 * Also, month is one-based, _not_ zero-based.
 *
 * Returns -1 on failure (value out of range).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tm2timestamp(
    tm: *mut pg_tm,
    fsec: fsec_t,
    tzp: *mut c_int,
    result: *mut Timestamp,
) -> c_int {
    let date: TimeOffset;
    let time: TimeOffset;

    /* Prevent overflow in Julian-day routines */
    if !IS_VALID_JULIAN((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday) {
        *result = 0; /* keep compiler quiet */
        return -1;
    }

    date = date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday).wrapping_sub(POSTGRES_EPOCH_JDATE)
        as TimeOffset;
    time = time2t((*tm).tm_hour, (*tm).tm_min, (*tm).tm_sec, fsec);

    if pg_mul_s64_overflow(date, USECS_PER_DAY, result)
        || pg_add_s64_overflow(*result, time, result)
    {
        *result = 0; /* keep compiler quiet */
        return -1;
    }
    if !tzp.is_null() {
        *result = dt2local(*result, (*tzp).wrapping_neg());
    }

    /* final range check catches just-out-of-range timestamps */
    if !IS_VALID_TIMESTAMP(*result) {
        *result = 0; /* keep compiler quiet */
        return -1;
    }

    0
}

/*
 * interval2itm()
 * Convert an Interval to a pg_itm structure.
 * Note: overflow is not possible, because the pg_itm fields are
 * wide enough for all possible conversion results.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval2itm(span: Interval, itm: *mut pg_itm) {
    let mut time: TimeOffset;
    let mut tfrac: TimeOffset;

    (*itm).tm_year = span.month / MONTHS_PER_YEAR;
    (*itm).tm_mon = span.month % MONTHS_PER_YEAR;
    (*itm).tm_mday = span.day;
    time = span.time;

    tfrac = time / USECS_PER_HOUR;
    time = time.wrapping_sub(tfrac.wrapping_mul(USECS_PER_HOUR));
    (*itm).tm_hour = tfrac;
    tfrac = time / USECS_PER_MINUTE;
    time = time.wrapping_sub(tfrac.wrapping_mul(USECS_PER_MINUTE));
    (*itm).tm_min = tfrac as c_int;
    tfrac = time / USECS_PER_SEC;
    time = time.wrapping_sub(tfrac.wrapping_mul(USECS_PER_SEC));
    (*itm).tm_sec = tfrac as c_int;
    (*itm).tm_usec = time as c_int;
}

/*
 * itm2interval()
 * Convert a pg_itm structure to an Interval.
 * Returns 0 if OK, -1 on overflow.
 *
 * This is for use in computations expected to produce finite results.  Any
 * inputs that lead to infinite results are treated as overflows.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn itm2interval(itm: *mut pg_itm, span: *mut Interval) -> c_int {
    let total_months: int64 = ((*itm).tm_year as int64)
        .wrapping_mul(MONTHS_PER_YEAR as int64)
        .wrapping_add((*itm).tm_mon as int64);

    if total_months > INT_MAX as int64 || total_months < INT_MIN as int64 {
        return -1;
    }
    (*span).month = total_months as int32;
    (*span).day = (*itm).tm_mday;
    if pg_mul_s64_overflow((*itm).tm_hour, USECS_PER_HOUR, &raw mut (*span).time) {
        return -1;
    }
    /* tm_min, tm_sec are 32 bits, so intermediate products can't overflow */
    if pg_add_s64_overflow(
        (*span).time,
        ((*itm).tm_min as int64).wrapping_mul(USECS_PER_MINUTE),
        &raw mut (*span).time,
    ) {
        return -1;
    }
    if pg_add_s64_overflow(
        (*span).time,
        ((*itm).tm_sec as int64).wrapping_mul(USECS_PER_SEC),
        &raw mut (*span).time,
    ) {
        return -1;
    }
    if pg_add_s64_overflow((*span).time, (*itm).tm_usec as int64, &raw mut (*span).time) {
        return -1;
    }
    if INTERVAL_NOT_FINITE(span) {
        return -1;
    }
    0
}

/*
 * itmin2interval()
 * Convert a pg_itm_in structure to an Interval.
 * Returns 0 if OK, -1 on overflow.
 *
 * Note: if the result is infinite, it is not treated as an overflow.  This
 * avoids any dump/reload hazards from pre-17 databases that do not support
 * infinite intervals, but do allow finite intervals with all fields set to
 * INT_MIN/INT_MAX (outside the documented range).  Such intervals will be
 * silently converted to +/-infinity.  This may not be ideal, but seems
 * preferable to failure, and ought to be pretty unlikely in practice.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn itmin2interval(itm_in: *mut pg_itm_in, span: *mut Interval) -> c_int {
    let total_months: int64 = ((*itm_in).tm_year as int64)
        .wrapping_mul(MONTHS_PER_YEAR as int64)
        .wrapping_add((*itm_in).tm_mon as int64);

    if total_months > INT_MAX as int64 || total_months < INT_MIN as int64 {
        return -1;
    }
    (*span).month = total_months as int32;
    (*span).day = (*itm_in).tm_mday;
    (*span).time = (*itm_in).tm_usec;
    0
}

unsafe fn time2t(hour: c_int, min: c_int, sec: c_int, fsec: fsec_t) -> TimeOffset {
    ((((hour.wrapping_mul(MINS_PER_HOUR).wrapping_add(min)).wrapping_mul(SECS_PER_MINUTE))
        .wrapping_add(sec) as int64)
        .wrapping_mul(USECS_PER_SEC))
    .wrapping_add(fsec as int64)
}

unsafe fn dt2local(mut dt: Timestamp, timezone: c_int) -> Timestamp {
    dt = dt.wrapping_sub((timezone as int64).wrapping_mul(USECS_PER_SEC));
    dt
}

/*****************************************************************************
 *	 PUBLIC ROUTINES														 *
 *****************************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_finite(fcinfo: FunctionCallInfo) -> Datum {
    let timestamp: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);

    BoolGetDatum(!TIMESTAMP_NOT_FINITE(timestamp))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_finite(fcinfo: FunctionCallInfo) -> Datum {
    let interval: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);

    BoolGetDatum(!INTERVAL_NOT_FINITE(interval))
}

/*----------------------------------------------------------
 *	Relational operators for timestamp.
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetEpochTime(tm: *mut pg_tm) {
    pg_func!(GetEpochTime);
    let t0: *mut pg_tm;
    let epoch: pg_time_t = 0;

    t0 = pg_gmtime(&raw const epoch);

    if t0.is_null() {
        elog!(ERROR, "could not convert epoch to timestamp: %m");
    }

    (*tm).tm_year = (*t0).tm_year;
    (*tm).tm_mon = (*t0).tm_mon;
    (*tm).tm_mday = (*t0).tm_mday;
    (*tm).tm_hour = (*t0).tm_hour;
    (*tm).tm_min = (*t0).tm_min;
    (*tm).tm_sec = (*t0).tm_sec;

    (*tm).tm_year = (*tm).tm_year.wrapping_add(1900);
    (*tm).tm_mon = (*tm).tm_mon.wrapping_add(1);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetEpochTimestamp() -> Timestamp {
    let mut dt: Timestamp = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();

    GetEpochTime(tm);
    /* we don't bother to test for failure ... */
    tm2timestamp(tm, 0, null_mut(), &raw mut dt);

    dt
} /* SetEpochTimestamp() */

/*
 * We are currently sharing some code between timestamp and timestamptz.
 * The comparison functions are among them. - thomas 2001-09-25
 *
 *		timestamp_relop - is timestamp1 relop timestamp2
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_cmp_internal(dt1: Timestamp, dt2: Timestamp) -> c_int {
    if dt1 < dt2 {
        -1
    } else if dt1 > dt2 {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_eq(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_internal(dt1, dt2) == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_ne(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_internal(dt1, dt2) != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_lt(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_internal(dt1, dt2) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_gt(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_internal(dt1, dt2) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_le(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_internal(dt1, dt2) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_ge(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_internal(dt1, dt2) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    Int32GetDatum(timestamp_cmp_internal(dt1, dt2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;

    (*ssup).comparator = Some(ssup_datum_signed_cmp);
    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * timestamp_decrement and timestamp_increment are static in the C; they are
 * reached only through the SkipSupport function pointers, so they keep the C
 * ABI.
 */

/* note: this is used for timestamptz also */
#[allow(unused_variables)]
unsafe extern "C" fn timestamp_decrement(
    rel: Relation,
    existing: Datum,
    underflow: *mut bool,
) -> Datum {
    let texisting: Timestamp = DatumGetTimestamp(existing);

    if texisting == PG_INT64_MIN {
        /* return value is undefined */
        *underflow = true;
        return 0 as Datum;
    }

    *underflow = false;
    /* texisting > PG_INT64_MIN here, so this cannot wrap */
    TimestampGetDatum(texisting.wrapping_sub(1))
}

/* note: this is used for timestamptz also */
#[allow(unused_variables)]
unsafe extern "C" fn timestamp_increment(
    rel: Relation,
    existing: Datum,
    overflow: *mut bool,
) -> Datum {
    let texisting: Timestamp = DatumGetTimestamp(existing);

    if texisting == PG_INT64_MAX {
        /* return value is undefined */
        *overflow = true;
        return 0 as Datum;
    }

    *overflow = false;
    /* texisting < PG_INT64_MAX here, so this cannot wrap */
    TimestampGetDatum(texisting.wrapping_add(1))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_skipsupport(fcinfo: FunctionCallInfo) -> Datum {
    let sksup: SkipSupport = PG_GETARG_POINTER(fcinfo, 0) as SkipSupport;

    (*sksup).decrement = Some(timestamp_decrement);
    (*sksup).increment = Some(timestamp_increment);
    (*sksup).low_elem = TimestampGetDatum(PG_INT64_MIN);
    (*sksup).high_elem = TimestampGetDatum(PG_INT64_MAX);

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_hash(fcinfo: FunctionCallInfo) -> Datum {
    hashint8(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_hash_extended(fcinfo: FunctionCallInfo) -> Datum {
    hashint8extended(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_hash(fcinfo: FunctionCallInfo) -> Datum {
    hashint8(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_hash_extended(fcinfo: FunctionCallInfo) -> Datum {
    hashint8extended(fcinfo)
}

/*
 * Cross-type comparison functions for timestamp vs timestamptz
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_cmp_timestamptz_internal(
    timestampVal: Timestamp,
    dt2: TimestampTz,
) -> int32 {
    let dt1: TimestampTz;
    /* ErrorSaveContext escontext = {T_ErrorSaveContext}; the rest is zeroed */
    let mut escontext: ErrorSaveContext = ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: false,
        error_data: null_mut(),
    };

    dt1 = timestamp2timestamptz_safe(timestampVal, &raw mut escontext as *mut Node);
    if escontext.error_occurred {
        if TIMESTAMP_IS_NOEND(dt1) {
            /* dt1 is larger than any finite timestamp, but less than infinity */
            return if TIMESTAMP_IS_NOEND(dt2) { -1 } else { 1 };
        }
        if TIMESTAMP_IS_NOBEGIN(dt1) {
            /* dt1 is less than any finite timestamp, but more than -infinity */
            return if TIMESTAMP_IS_NOBEGIN(dt2) { 1 } else { -1 };
        }
    }

    timestamptz_cmp_internal(dt1, dt2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_eq_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let timestampVal: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_timestamptz_internal(timestampVal, dt2) == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_ne_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let timestampVal: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_timestamptz_internal(timestampVal, dt2) != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_lt_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let timestampVal: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_timestamptz_internal(timestampVal, dt2) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_gt_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let timestampVal: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_timestamptz_internal(timestampVal, dt2) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_le_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let timestampVal: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_timestamptz_internal(timestampVal, dt2) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_ge_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let timestampVal: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_timestamptz_internal(timestampVal, dt2) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_cmp_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let timestampVal: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);

    Int32GetDatum(timestamp_cmp_timestamptz_internal(timestampVal, dt2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_eq_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let timestampVal: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_timestamptz_internal(timestampVal, dt1) == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_ne_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let timestampVal: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_timestamptz_internal(timestampVal, dt1) != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_lt_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let timestampVal: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_timestamptz_internal(timestampVal, dt1) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_gt_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let timestampVal: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_timestamptz_internal(timestampVal, dt1) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_le_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let timestampVal: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_timestamptz_internal(timestampVal, dt1) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_ge_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let timestampVal: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(timestamp_cmp_timestamptz_internal(timestampVal, dt1) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_cmp_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let timestampVal: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    Int32GetDatum(timestamp_cmp_timestamptz_internal(timestampVal, dt1).wrapping_neg())
}

/*
 *		interval_relop	- is interval1 relop interval2
 *
 * Interval comparison is based on converting interval values to a linear
 * representation expressed in the units of the time field (microseconds,
 * in the case of integer timestamps) with days assumed to be always 24 hours
 * and months assumed to be always 30 days.  To avoid overflow, we need a
 * wider-than-int64 datatype for the linear representation, so use INT128.
 */

#[inline(always)]
unsafe fn interval_cmp_value(interval: *const Interval) -> INT128 {
    let mut span: INT128;
    /* days_: "days" would shadow the days[] array of utils/datetime.h */
    let mut days_: int64;

    /*
     * Combine the month and day fields into an integral number of days.
     * Because the inputs are int32, int64 arithmetic suffices here.
     */
    days_ = ((*interval).month as int64).wrapping_mul(30i64);
    days_ = days_.wrapping_add((*interval).day as int64);

    /* Widen time field to 128 bits */
    span = int64_to_int128((*interval).time);

    /* Scale up days to microseconds, forming a 128-bit product */
    int128_add_int64_mul_int64(&raw mut span, days_, USECS_PER_DAY);

    span
}

unsafe fn interval_cmp_internal(interval1: *const Interval, interval2: *const Interval) -> c_int {
    let span1: INT128 = interval_cmp_value(interval1);
    let span2: INT128 = interval_cmp_value(interval2);

    int128_compare(span1, span2)
}

unsafe fn interval_sign(interval: *const Interval) -> c_int {
    let span: INT128 = interval_cmp_value(interval);
    let zero: INT128 = int64_to_int128(0);

    int128_compare(span, zero)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_eq(fcinfo: FunctionCallInfo) -> Datum {
    let interval1: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let interval2: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);

    BoolGetDatum(interval_cmp_internal(interval1, interval2) == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_ne(fcinfo: FunctionCallInfo) -> Datum {
    let interval1: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let interval2: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);

    BoolGetDatum(interval_cmp_internal(interval1, interval2) != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_lt(fcinfo: FunctionCallInfo) -> Datum {
    let interval1: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let interval2: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);

    BoolGetDatum(interval_cmp_internal(interval1, interval2) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_gt(fcinfo: FunctionCallInfo) -> Datum {
    let interval1: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let interval2: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);

    BoolGetDatum(interval_cmp_internal(interval1, interval2) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_le(fcinfo: FunctionCallInfo) -> Datum {
    let interval1: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let interval2: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);

    BoolGetDatum(interval_cmp_internal(interval1, interval2) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_ge(fcinfo: FunctionCallInfo) -> Datum {
    let interval1: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let interval2: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);

    BoolGetDatum(interval_cmp_internal(interval1, interval2) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let interval1: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let interval2: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);

    Int32GetDatum(interval_cmp_internal(interval1, interval2))
}

/*
 * Hashing for intervals
 *
 * We must produce equal hashvals for values that interval_cmp_internal()
 * considers equal.  So, compute the net span the same way it does,
 * and then hash that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_hash(fcinfo: FunctionCallInfo) -> Datum {
    let interval: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let span: INT128 = interval_cmp_value(interval);
    let span64: int64;

    /*
     * Use only the least significant 64 bits for hashing.  The upper 64 bits
     * seldom add any useful information, and besides we must do it like this
     * for compatibility with hashes calculated before use of INT128 was
     * introduced.
     */
    span64 = int128_to_int64(span);

    DirectFunctionCall1(hashint8, Int64GetDatumFast(span64))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_hash_extended(fcinfo: FunctionCallInfo) -> Datum {
    let interval: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let span: INT128 = interval_cmp_value(interval);
    let span64: int64;

    /* Same approach as interval_hash */
    span64 = int128_to_int64(span);

    DirectFunctionCall2(
        hashint8extended,
        Int64GetDatumFast(span64),
        PG_GETARG_DATUM(fcinfo, 1),
    )
}

/*
 * overlaps_timestamp() --- implements the SQL OVERLAPS operator.
 *
 * Algorithm is per SQL spec.  This is much harder than you'd think
 * because the spec requires us to deliver a non-null answer in some cases
 * where some of the inputs are null.
 */
#[allow(clippy::manual_swap)] /* the C swaps through a temporary */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn overlaps_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    /*
     * The arguments are Timestamps, but we leave them as generic Datums to
     * avoid unnecessary conversions between value and reference forms --- not
     * to mention possible dereferences of null pointers.
     */
    let mut ts1: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let mut te1: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let mut ts2: Datum = PG_GETARG_DATUM(fcinfo, 2);
    let mut te2: Datum = PG_GETARG_DATUM(fcinfo, 3);
    let ts1IsNull: bool = PG_ARGISNULL(fcinfo, 0);
    let mut te1IsNull: bool = PG_ARGISNULL(fcinfo, 1);
    let ts2IsNull: bool = PG_ARGISNULL(fcinfo, 2);
    let mut te2IsNull: bool = PG_ARGISNULL(fcinfo, 3);

    /*
     * #define TIMESTAMP_GT(t1,t2) \
     *	DatumGetBool(DirectFunctionCall2(timestamp_gt,t1,t2))
     */
    unsafe fn TIMESTAMP_GT(t1: Datum, t2: Datum) -> bool {
        DatumGetBool(DirectFunctionCall2(timestamp_gt, t1, t2))
    }
    /*
     * #define TIMESTAMP_LT(t1,t2) \
     *	DatumGetBool(DirectFunctionCall2(timestamp_lt,t1,t2))
     */
    unsafe fn TIMESTAMP_LT(t1: Datum, t2: Datum) -> bool {
        DatumGetBool(DirectFunctionCall2(timestamp_lt, t1, t2))
    }

    /*
     * If both endpoints of interval 1 are null, the result is null (unknown).
     * If just one endpoint is null, take ts1 as the non-null one. Otherwise,
     * take ts1 as the lesser endpoint.
     */
    if ts1IsNull {
        if te1IsNull {
            PG_RETURN_NULL!(fcinfo);
        }
        /* swap null for non-null */
        ts1 = te1;
        te1IsNull = true;
    } else if !te1IsNull {
        if TIMESTAMP_GT(ts1, te1) {
            let tt: Datum = ts1;

            ts1 = te1;
            te1 = tt;
        }
    }

    /* Likewise for interval 2. */
    if ts2IsNull {
        if te2IsNull {
            PG_RETURN_NULL!(fcinfo);
        }
        /* swap null for non-null */
        ts2 = te2;
        te2IsNull = true;
    } else if !te2IsNull {
        if TIMESTAMP_GT(ts2, te2) {
            let tt: Datum = ts2;

            ts2 = te2;
            te2 = tt;
        }
    }

    /*
     * At this point neither ts1 nor ts2 is null, so we can consider three
     * cases: ts1 > ts2, ts1 < ts2, ts1 = ts2
     */
    if TIMESTAMP_GT(ts1, ts2) {
        /*
         * This case is ts1 < te2 OR te1 < te2, which may look redundant but
         * in the presence of nulls it's not quite completely so.
         */
        if te2IsNull {
            PG_RETURN_NULL!(fcinfo);
        }
        if TIMESTAMP_LT(ts1, te2) {
            return BoolGetDatum(true);
        }
        if te1IsNull {
            PG_RETURN_NULL!(fcinfo);
        }

        /*
         * If te1 is not null then we had ts1 <= te1 above, and we just found
         * ts1 >= te2, hence te1 >= te2.
         */
        BoolGetDatum(false)
    } else if TIMESTAMP_LT(ts1, ts2) {
        /* This case is ts2 < te1 OR te2 < te1 */
        if te1IsNull {
            PG_RETURN_NULL!(fcinfo);
        }
        if TIMESTAMP_LT(ts2, te1) {
            return BoolGetDatum(true);
        }
        if te2IsNull {
            PG_RETURN_NULL!(fcinfo);
        }

        /*
         * If te2 is not null then we had ts2 <= te2 above, and we just found
         * ts2 >= te1, hence te2 >= te1.
         */
        BoolGetDatum(false)
    } else {
        /*
         * For ts1 = ts2 the spec says te1 <> te2 OR te1 = te2, which is a
         * rather silly way of saying "true if both are non-null, else null".
         */
        if te1IsNull || te2IsNull {
            PG_RETURN_NULL!(fcinfo);
        }
        BoolGetDatum(true)
    }

    /* #undef TIMESTAMP_GT, #undef TIMESTAMP_LT: they are local to this function */
}

/*----------------------------------------------------------
 *	"Arithmetic" operators on date/times.
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_smaller(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);
    let result: Timestamp;

    /* use timestamp_cmp_internal to be sure this agrees with comparisons */
    if timestamp_cmp_internal(dt1, dt2) < 0 {
        result = dt1;
    } else {
        result = dt2;
    }
    TimestampGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_larger(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);
    let result: Timestamp;

    if timestamp_cmp_internal(dt1, dt2) > 0 {
        result = dt1;
    } else {
        result = dt2;
    }
    TimestampGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_mi(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamp_mi);
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);
    let mut result: *mut Interval;

    result = palloc_object::<Interval>();

    /*
     * Handle infinities.
     *
     * We treat anything that amounts to "infinity - infinity" as an error,
     * since the interval type has nothing equivalent to NaN.
     */
    if TIMESTAMP_NOT_FINITE(dt1) || TIMESTAMP_NOT_FINITE(dt2) {
        if TIMESTAMP_IS_NOBEGIN(dt1) {
            if TIMESTAMP_IS_NOBEGIN(dt2) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("interval out of range")
                );
            } else {
                INTERVAL_NOBEGIN(result);
            }
        } else if TIMESTAMP_IS_NOEND(dt1) {
            if TIMESTAMP_IS_NOEND(dt2) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("interval out of range")
                );
            } else {
                INTERVAL_NOEND(result);
            }
        } else if TIMESTAMP_IS_NOBEGIN(dt2) {
            INTERVAL_NOEND(result);
        } else {
            /* TIMESTAMP_IS_NOEND(dt2) */
            INTERVAL_NOBEGIN(result);
        }

        return IntervalPGetDatum(result);
    }

    if pg_sub_s64_overflow(dt1, dt2, &raw mut (*result).time) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("interval out of range")
        );
    }

    (*result).month = 0;
    (*result).day = 0;

    /*----------
     *	This is wrong, but removing it breaks a lot of regression tests.
     *	For example:
     *
     *	test=> SET timezone = 'EST5EDT';
     *	test=> SELECT
     *	test-> ('2005-10-30 13:22:00-05'::timestamptz -
     *	test(>	'2005-10-29 13:22:00-04'::timestamptz);
     *	?column?
     *	----------------
     *	 1 day 01:00:00
     *	 (1 row)
     *
     *	so adding that to the first timestamp gets:
     *
     *	 test=> SELECT
     *	 test-> ('2005-10-29 13:22:00-04'::timestamptz +
     *	 test(> ('2005-10-30 13:22:00-05'::timestamptz -
     *	 test(>  '2005-10-29 13:22:00-04'::timestamptz)) at time zone 'EST';
     *		timezone
     *	--------------------
     *	2005-10-30 14:22:00
     *	(1 row)
     *----------
     */
    result = DatumGetIntervalP(DirectFunctionCall1(
        interval_justify_hours,
        IntervalPGetDatum(result),
    ));

    IntervalPGetDatum(result)
}

/*
 *	interval_justify_interval()
 *
 *	Adjust interval so 'month', 'day', and 'time' portions are within
 *	customary bounds.  Specifically:
 *
 *		0 <= abs(time) < 24 hours
 *		0 <= abs(day)  < 30 days
 *
 *	Also, the sign bit on all three fields is made equal, so either
 *	all three fields are negative or all are positive.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_justify_interval(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(interval_justify_interval);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let result: *mut Interval;
    let mut wholeday: TimeOffset = 0;
    let mut wholemonth: int32;

    result = palloc_object::<Interval>();
    (*result).month = (*span).month;
    (*result).day = (*span).day;
    (*result).time = (*span).time;

    /* do nothing for infinite intervals */
    if INTERVAL_NOT_FINITE(result) {
        return IntervalPGetDatum(result);
    }

    /* pre-justify days if it might prevent overflow */
    if ((*result).day > 0 && (*result).time > 0) || ((*result).day < 0 && (*result).time < 0) {
        wholemonth = (*result).day / DAYS_PER_MONTH;
        (*result).day = (*result)
            .day
            .wrapping_sub(wholemonth.wrapping_mul(DAYS_PER_MONTH));
        if pg_add_s32_overflow((*result).month, wholemonth, &raw mut (*result).month) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("interval out of range")
            );
        }
    }

    /*
     * Since TimeOffset is int64, abs(wholeday) can't exceed about 1.07e8.  If
     * we pre-justified then abs(result->day) is less than DAYS_PER_MONTH, so
     * this addition can't overflow.  If we didn't pre-justify, then day and
     * time are of different signs, so it still can't overflow.
     */
    TMODULO(&raw mut (*result).time, &raw mut wholeday, USECS_PER_DAY);
    /* int32 += int64: computed in int64, converted back to int32 */
    (*result).day = ((*result).day as int64).wrapping_add(wholeday) as int32;

    wholemonth = (*result).day / DAYS_PER_MONTH;
    (*result).day = (*result)
        .day
        .wrapping_sub(wholemonth.wrapping_mul(DAYS_PER_MONTH));
    if pg_add_s32_overflow((*result).month, wholemonth, &raw mut (*result).month) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("interval out of range")
        );
    }

    if (*result).month > 0 && ((*result).day < 0 || ((*result).day == 0 && (*result).time < 0)) {
        (*result).day = (*result).day.wrapping_add(DAYS_PER_MONTH);
        (*result).month = (*result).month.wrapping_sub(1);
    } else if (*result).month < 0
        && ((*result).day > 0 || ((*result).day == 0 && (*result).time > 0))
    {
        (*result).day = (*result).day.wrapping_sub(DAYS_PER_MONTH);
        (*result).month = (*result).month.wrapping_add(1);
    }

    if (*result).day > 0 && (*result).time < 0 {
        (*result).time = (*result).time.wrapping_add(USECS_PER_DAY);
        (*result).day = (*result).day.wrapping_sub(1);
    } else if (*result).day < 0 && (*result).time > 0 {
        (*result).time = (*result).time.wrapping_sub(USECS_PER_DAY);
        (*result).day = (*result).day.wrapping_add(1);
    }

    IntervalPGetDatum(result)
}

/*
 *	interval_justify_hours()
 *
 *	Adjust interval so 'time' contains less than a whole day, adding
 *	the excess to 'day'.  This is useful for
 *	situations (such as non-TZ) where '1 day' = '24 hours' is valid,
 *	e.g. interval subtraction and division.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_justify_hours(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(interval_justify_hours);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let result: *mut Interval;
    let mut wholeday: TimeOffset = 0;

    result = palloc_object::<Interval>();
    (*result).month = (*span).month;
    (*result).day = (*span).day;
    (*result).time = (*span).time;

    /* do nothing for infinite intervals */
    if INTERVAL_NOT_FINITE(result) {
        return IntervalPGetDatum(result);
    }

    TMODULO(&raw mut (*result).time, &raw mut wholeday, USECS_PER_DAY);
    /*
     * The int64 wholeday is passed to an int32 parameter; abs(wholeday) is at
     * most PG_INT64_MAX / USECS_PER_DAY, about 1.07e8, so it fits.
     */
    if pg_add_s32_overflow((*result).day, wholeday as int32, &raw mut (*result).day) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("interval out of range")
        );
    }

    if (*result).day > 0 && (*result).time < 0 {
        (*result).time = (*result).time.wrapping_add(USECS_PER_DAY);
        (*result).day = (*result).day.wrapping_sub(1);
    } else if (*result).day < 0 && (*result).time > 0 {
        (*result).time = (*result).time.wrapping_sub(USECS_PER_DAY);
        (*result).day = (*result).day.wrapping_add(1);
    }

    IntervalPGetDatum(result)
}

/*
 *	interval_justify_days()
 *
 *	Adjust interval so 'day' contains less than 30 days, adding
 *	the excess to 'month'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_justify_days(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(interval_justify_days);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let result: *mut Interval;
    let wholemonth: int32;

    result = palloc_object::<Interval>();
    (*result).month = (*span).month;
    (*result).day = (*span).day;
    (*result).time = (*span).time;

    /* do nothing for infinite intervals */
    if INTERVAL_NOT_FINITE(result) {
        return IntervalPGetDatum(result);
    }

    wholemonth = (*result).day / DAYS_PER_MONTH;
    (*result).day = (*result)
        .day
        .wrapping_sub(wholemonth.wrapping_mul(DAYS_PER_MONTH));
    if pg_add_s32_overflow((*result).month, wholemonth, &raw mut (*result).month) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("interval out of range")
        );
    }

    if (*result).month > 0 && (*result).day < 0 {
        (*result).day = (*result).day.wrapping_add(DAYS_PER_MONTH);
        (*result).month = (*result).month.wrapping_sub(1);
    } else if (*result).month < 0 && (*result).day > 0 {
        (*result).day = (*result).day.wrapping_sub(DAYS_PER_MONTH);
        (*result).month = (*result).month.wrapping_add(1);
    }

    IntervalPGetDatum(result)
}

/*
 * timestamp_pl_interval()
 * Add an interval to a timestamp data type.
 * Note that interval has provisions for qualitative year/month and day
 *	units, so try to do the right thing with them.
 * To add a month, increment the month, and use the same day of month.
 * Then, if the next month has fewer days, set the day of month
 *	to the last day of month.
 * To add a day, increment the mday, and use the same time of day.
 * Lastly, add in the "quantitative time".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_pl_interval(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamp_pl_interval);
    let mut timestamp: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let mut result: Timestamp = 0;

    /*
     * Handle infinities.
     *
     * We treat anything that amounts to "infinity - infinity" as an error,
     * since the timestamp type has nothing equivalent to NaN.
     */
    if INTERVAL_IS_NOBEGIN(span) {
        if TIMESTAMP_IS_NOEND(timestamp) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        } else {
            TIMESTAMP_NOBEGIN(&raw mut result);
        }
    } else if INTERVAL_IS_NOEND(span) {
        if TIMESTAMP_IS_NOBEGIN(timestamp) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        } else {
            TIMESTAMP_NOEND(&raw mut result);
        }
    } else if TIMESTAMP_NOT_FINITE(timestamp) {
        result = timestamp;
    } else {
        if (*span).month != 0 {
            let mut tt = MaybeUninit::<pg_tm>::uninit();
            let tm: *mut pg_tm = tt.as_mut_ptr();
            let mut fsec: fsec_t = 0;

            if timestamp2tm(
                timestamp,
                null_mut(),
                tm,
                &raw mut fsec,
                null_mut(),
                null_mut(),
            ) != 0
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range")
                );
            }

            if pg_add_s32_overflow((*tm).tm_mon, (*span).month, &raw mut (*tm).tm_mon) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range")
                );
            }
            if (*tm).tm_mon > MONTHS_PER_YEAR {
                (*tm).tm_year = (*tm)
                    .tm_year
                    .wrapping_add((*tm).tm_mon.wrapping_sub(1) / MONTHS_PER_YEAR);
                (*tm).tm_mon = ((*tm).tm_mon.wrapping_sub(1) % MONTHS_PER_YEAR).wrapping_add(1);
            } else if (*tm).tm_mon < 1 {
                (*tm).tm_year = (*tm)
                    .tm_year
                    .wrapping_add(((*tm).tm_mon / MONTHS_PER_YEAR).wrapping_sub(1));
                (*tm).tm_mon = ((*tm).tm_mon % MONTHS_PER_YEAR).wrapping_add(MONTHS_PER_YEAR);
            }

            /* adjust for end of month boundary problems... */
            /* tm_mon is in [1, MONTHS_PER_YEAR] here, so the index is in range */
            if (*tm).tm_mday > day_tab[isleap((*tm).tm_year) as usize][((*tm).tm_mon - 1) as usize]
            {
                (*tm).tm_mday =
                    day_tab[isleap((*tm).tm_year) as usize][((*tm).tm_mon - 1) as usize];
            }

            if tm2timestamp(tm, fsec, null_mut(), &raw mut timestamp) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range")
                );
            }
        }

        if (*span).day != 0 {
            let mut tt = MaybeUninit::<pg_tm>::uninit();
            let tm: *mut pg_tm = tt.as_mut_ptr();
            let mut fsec: fsec_t = 0;
            let mut julian: c_int;

            if timestamp2tm(
                timestamp,
                null_mut(),
                tm,
                &raw mut fsec,
                null_mut(),
                null_mut(),
            ) != 0
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range")
                );
            }

            /*
             * Add days by converting to and from Julian.  We need an overflow
             * check here since j2date expects a non-negative integer input.
             */
            julian = date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday);
            if pg_add_s32_overflow(julian, (*span).day, &raw mut julian) || julian < 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range")
                );
            }
            j2date(
                julian,
                &raw mut (*tm).tm_year,
                &raw mut (*tm).tm_mon,
                &raw mut (*tm).tm_mday,
            );

            if tm2timestamp(tm, fsec, null_mut(), &raw mut timestamp) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range")
                );
            }
        }

        if pg_add_s64_overflow(timestamp, (*span).time, &raw mut timestamp) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }

        if !IS_VALID_TIMESTAMP(timestamp) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }

        result = timestamp;
    }

    TimestampGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_mi_interval(fcinfo: FunctionCallInfo) -> Datum {
    let timestamp: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let mut tspan = MaybeUninit::<Interval>::uninit();

    interval_um_internal(span, tspan.as_mut_ptr());

    DirectFunctionCall2(
        timestamp_pl_interval,
        TimestampGetDatum(timestamp),
        PointerGetDatum(tspan.as_ptr()),
    )
}

/*
 * timestamptz_pl_interval_internal()
 * Add an interval to a timestamptz, in the given (or session) timezone.
 *
 * Note that interval has provisions for qualitative year/month and day
 *	units, so try to do the right thing with them.
 * To add a month, increment the month, and use the same day of month.
 * Then, if the next month has fewer days, set the day of month
 *	to the last day of month.
 * To add a day, increment the mday, and use the same time of day.
 * Lastly, add in the "quantitative time".
 */
unsafe fn timestamptz_pl_interval_internal(
    mut timestamp: TimestampTz,
    span: *mut Interval,
    mut attimezone: *mut pg_tz,
) -> TimestampTz {
    pg_func!(timestamptz_pl_interval_internal);
    let mut result: TimestampTz = 0;
    let mut tz: c_int = 0;

    /*
     * Handle infinities.
     *
     * We treat anything that amounts to "infinity - infinity" as an error,
     * since the timestamptz type has nothing equivalent to NaN.
     */
    if INTERVAL_IS_NOBEGIN(span) {
        if TIMESTAMP_IS_NOEND(timestamp) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        } else {
            TIMESTAMP_NOBEGIN(&raw mut result);
        }
    } else if INTERVAL_IS_NOEND(span) {
        if TIMESTAMP_IS_NOBEGIN(timestamp) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        } else {
            TIMESTAMP_NOEND(&raw mut result);
        }
    } else if TIMESTAMP_NOT_FINITE(timestamp) {
        result = timestamp;
    } else {
        /* Use session timezone if caller asks for default */
        if attimezone.is_null() {
            attimezone = session_timezone;
        }

        if (*span).month != 0 {
            let mut tt = MaybeUninit::<pg_tm>::uninit();
            let tm: *mut pg_tm = tt.as_mut_ptr();
            let mut fsec: fsec_t = 0;

            if timestamp2tm(
                timestamp,
                &raw mut tz,
                tm,
                &raw mut fsec,
                null_mut(),
                attimezone,
            ) != 0
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range")
                );
            }

            if pg_add_s32_overflow((*tm).tm_mon, (*span).month, &raw mut (*tm).tm_mon) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range")
                );
            }
            if (*tm).tm_mon > MONTHS_PER_YEAR {
                (*tm).tm_year = (*tm)
                    .tm_year
                    .wrapping_add((*tm).tm_mon.wrapping_sub(1) / MONTHS_PER_YEAR);
                (*tm).tm_mon = ((*tm).tm_mon.wrapping_sub(1) % MONTHS_PER_YEAR).wrapping_add(1);
            } else if (*tm).tm_mon < 1 {
                (*tm).tm_year = (*tm)
                    .tm_year
                    .wrapping_add(((*tm).tm_mon / MONTHS_PER_YEAR).wrapping_sub(1));
                (*tm).tm_mon = ((*tm).tm_mon % MONTHS_PER_YEAR).wrapping_add(MONTHS_PER_YEAR);
            }

            /* adjust for end of month boundary problems... */
            /* tm_mon is in [1, MONTHS_PER_YEAR] here, so the index is in range */
            if (*tm).tm_mday > day_tab[isleap((*tm).tm_year) as usize][((*tm).tm_mon - 1) as usize]
            {
                (*tm).tm_mday =
                    day_tab[isleap((*tm).tm_year) as usize][((*tm).tm_mon - 1) as usize];
            }

            tz = DetermineTimeZoneOffset(tm, attimezone);

            if tm2timestamp(tm, fsec, &raw mut tz, &raw mut timestamp) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range")
                );
            }
        }

        if (*span).day != 0 {
            let mut tt = MaybeUninit::<pg_tm>::uninit();
            let tm: *mut pg_tm = tt.as_mut_ptr();
            let mut fsec: fsec_t = 0;
            let mut julian: c_int;

            if timestamp2tm(
                timestamp,
                &raw mut tz,
                tm,
                &raw mut fsec,
                null_mut(),
                attimezone,
            ) != 0
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range")
                );
            }

            /*
             * Add days by converting to and from Julian.  We need an overflow
             * check here since j2date expects a non-negative integer input.
             * In practice though, it will give correct answers for small
             * negative Julian dates; we should allow -1 to avoid
             * timezone-dependent failures, as discussed in timestamp.h.
             */
            julian = date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday);
            if pg_add_s32_overflow(julian, (*span).day, &raw mut julian) || julian < -1 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range")
                );
            }
            j2date(
                julian,
                &raw mut (*tm).tm_year,
                &raw mut (*tm).tm_mon,
                &raw mut (*tm).tm_mday,
            );

            tz = DetermineTimeZoneOffset(tm, attimezone);

            if tm2timestamp(tm, fsec, &raw mut tz, &raw mut timestamp) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range")
                );
            }
        }

        if pg_add_s64_overflow(timestamp, (*span).time, &raw mut timestamp) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }

        if !IS_VALID_TIMESTAMP(timestamp) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }

        result = timestamp;
    }

    result
}

/*
 * timestamptz_mi_interval_internal()
 * As above, but subtract the interval.
 */
unsafe fn timestamptz_mi_interval_internal(
    timestamp: TimestampTz,
    span: *mut Interval,
    attimezone: *mut pg_tz,
) -> TimestampTz {
    let mut tspan = MaybeUninit::<Interval>::uninit();

    interval_um_internal(span, tspan.as_mut_ptr());

    timestamptz_pl_interval_internal(timestamp, tspan.as_mut_ptr(), attimezone)
}

/*
 * timestamptz_pl_interval()
 * Add an interval to a timestamptz, in the session timezone.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_pl_interval(fcinfo: FunctionCallInfo) -> Datum {
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);

    TimestampGetDatum(timestamptz_pl_interval_internal(
        timestamp,
        span,
        null_mut(),
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_mi_interval(fcinfo: FunctionCallInfo) -> Datum {
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);

    TimestampGetDatum(timestamptz_mi_interval_internal(
        timestamp,
        span,
        null_mut(),
    ))
}

/*
 * timestamptz_pl_interval_at_zone()
 * Add an interval to a timestamptz, in the specified timezone.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_pl_interval_at_zone(fcinfo: FunctionCallInfo) -> Datum {
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let zone: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let attimezone: *mut pg_tz = lookup_timezone(zone);

    TimestampGetDatum(timestamptz_pl_interval_internal(
        timestamp, span, attimezone,
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_mi_interval_at_zone(fcinfo: FunctionCallInfo) -> Datum {
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let zone: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let attimezone: *mut pg_tz = lookup_timezone(zone);

    TimestampGetDatum(timestamptz_mi_interval_internal(
        timestamp, span, attimezone,
    ))
}

/*
 * interval_um_internal()
 * Negate an interval.
 */
unsafe fn interval_um_internal(interval: *const Interval, result: *mut Interval) {
    pg_func!(interval_um_internal);
    if INTERVAL_IS_NOBEGIN(interval) {
        INTERVAL_NOEND(result);
    } else if INTERVAL_IS_NOEND(interval) {
        INTERVAL_NOBEGIN(result);
    } else {
        /* Negate each field, guarding against overflow */
        if pg_sub_s64_overflow(0i64, (*interval).time, &raw mut (*result).time)
            || pg_sub_s32_overflow(0, (*interval).day, &raw mut (*result).day)
            || pg_sub_s32_overflow(0, (*interval).month, &raw mut (*result).month)
            || INTERVAL_NOT_FINITE(result)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("interval out of range")
            );
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_um(fcinfo: FunctionCallInfo) -> Datum {
    let interval: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let result: *mut Interval;

    result = palloc_object::<Interval>();
    interval_um_internal(interval, result);

    IntervalPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_smaller(fcinfo: FunctionCallInfo) -> Datum {
    let interval1: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let interval2: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let result: *mut Interval;

    /* use interval_cmp_internal to be sure this agrees with comparisons */
    if interval_cmp_internal(interval1, interval2) < 0 {
        result = interval1;
    } else {
        result = interval2;
    }
    IntervalPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_larger(fcinfo: FunctionCallInfo) -> Datum {
    let interval1: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let interval2: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let result: *mut Interval;

    if interval_cmp_internal(interval1, interval2) > 0 {
        result = interval1;
    } else {
        result = interval2;
    }
    IntervalPGetDatum(result)
}

/*
 * span1 and result may be the same Interval (do_interval_accum and
 * interval_avg_combine pass the state's sumX as both); each field of span1 is
 * read before the same field of result is written, as in the C.
 */
unsafe fn finite_interval_pl(
    span1: *const Interval,
    span2: *const Interval,
    result: *mut Interval,
) {
    pg_func!(finite_interval_pl);
    Assert!(!INTERVAL_NOT_FINITE(span1));
    Assert!(!INTERVAL_NOT_FINITE(span2));

    if pg_add_s32_overflow((*span1).month, (*span2).month, &raw mut (*result).month)
        || pg_add_s32_overflow((*span1).day, (*span2).day, &raw mut (*result).day)
        || pg_add_s64_overflow((*span1).time, (*span2).time, &raw mut (*result).time)
        || INTERVAL_NOT_FINITE(result)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("interval out of range")
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_pl(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(interval_pl);
    let span1: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let span2: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let result: *mut Interval;

    result = palloc_object::<Interval>();

    /*
     * Handle infinities.
     *
     * We treat anything that amounts to "infinity - infinity" as an error,
     * since the interval type has nothing equivalent to NaN.
     */
    if INTERVAL_IS_NOBEGIN(span1) {
        if INTERVAL_IS_NOEND(span2) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("interval out of range")
            );
        } else {
            INTERVAL_NOBEGIN(result);
        }
    } else if INTERVAL_IS_NOEND(span1) {
        if INTERVAL_IS_NOBEGIN(span2) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("interval out of range")
            );
        } else {
            INTERVAL_NOEND(result);
        }
    } else if INTERVAL_NOT_FINITE(span2) {
        memcpy(
            result as *mut c_void,
            span2 as *const c_void,
            size_of::<Interval>(),
        );
    } else {
        finite_interval_pl(span1, span2, result);
    }

    IntervalPGetDatum(result)
}

/* span1 and result may be the same Interval (do_interval_discard); see finite_interval_pl */
unsafe fn finite_interval_mi(
    span1: *const Interval,
    span2: *const Interval,
    result: *mut Interval,
) {
    pg_func!(finite_interval_mi);
    Assert!(!INTERVAL_NOT_FINITE(span1));
    Assert!(!INTERVAL_NOT_FINITE(span2));

    if pg_sub_s32_overflow((*span1).month, (*span2).month, &raw mut (*result).month)
        || pg_sub_s32_overflow((*span1).day, (*span2).day, &raw mut (*result).day)
        || pg_sub_s64_overflow((*span1).time, (*span2).time, &raw mut (*result).time)
        || INTERVAL_NOT_FINITE(result)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("interval out of range")
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_mi(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(interval_mi);
    let span1: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let span2: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let result: *mut Interval;

    result = palloc_object::<Interval>();

    /*
     * Handle infinities.
     *
     * We treat anything that amounts to "infinity - infinity" as an error,
     * since the interval type has nothing equivalent to NaN.
     */
    if INTERVAL_IS_NOBEGIN(span1) {
        if INTERVAL_IS_NOBEGIN(span2) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("interval out of range")
            );
        } else {
            INTERVAL_NOBEGIN(result);
        }
    } else if INTERVAL_IS_NOEND(span1) {
        if INTERVAL_IS_NOEND(span2) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("interval out of range")
            );
        } else {
            INTERVAL_NOEND(result);
        }
    } else if INTERVAL_IS_NOBEGIN(span2) {
        INTERVAL_NOEND(result);
    } else if INTERVAL_IS_NOEND(span2) {
        INTERVAL_NOBEGIN(result);
    } else {
        finite_interval_mi(span1, span2, result);
    }

    IntervalPGetDatum(result)
}

/*
 *	There is no interval_abs():  it is unclear what value to return:
 *	  http://archives.postgresql.org/pgsql-general/2009-10/msg01031.php
 *	  http://archives.postgresql.org/pgsql-general/2009-11/msg00041.php
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_mul(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(interval_mul);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let factor: float8 = PG_GETARG_FLOAT8(fcinfo, 1);
    let mut month_remainder_days: f64;
    let mut sec_remainder: f64;
    let mut result_double: f64;
    let orig_month: int32 = (*span).month;
    let orig_day: int32 = (*span).day;
    let result: *mut Interval;

    result = palloc_object::<Interval>();

    /* Each "goto out_of_range" of the C is a "break 'out_of_range". */
    'out_of_range: {
        /*
         * Handle NaN and infinities.
         *
         * We treat "0 * infinity" and "infinity * 0" as errors, since the
         * interval type has nothing equivalent to NaN.
         */
        if isnan(factor) != 0 {
            break 'out_of_range;
        }

        if INTERVAL_NOT_FINITE(span) {
            if factor == 0.0 {
                break 'out_of_range;
            }

            if factor < 0.0 {
                interval_um_internal(span, result);
            } else {
                memcpy(
                    result as *mut c_void,
                    span as *const c_void,
                    size_of::<Interval>(),
                );
            }

            return IntervalPGetDatum(result);
        }
        if isinf(factor) != 0 {
            let isign: c_int = interval_sign(span);

            if isign == 0 {
                break 'out_of_range;
            }

            if factor * (isign as f64) < 0.0 {
                INTERVAL_NOBEGIN(result);
            } else {
                INTERVAL_NOEND(result);
            }

            return IntervalPGetDatum(result);
        }

        result_double = (*span).month as f64 * factor;
        if isnan(result_double) != 0 || !FLOAT8_FITS_IN_INT32(result_double) {
            break 'out_of_range;
        }
        /* FLOAT8_FITS_IN_INT32 is tested first, so the (int32) conversion is defined */
        (*result).month = result_double as int32;

        result_double = (*span).day as f64 * factor;
        if isnan(result_double) != 0 || !FLOAT8_FITS_IN_INT32(result_double) {
            break 'out_of_range;
        }
        /* FLOAT8_FITS_IN_INT32 is tested first, so the (int32) conversion is defined */
        (*result).day = result_double as int32;

        /*
         * The above correctly handles the whole-number part of the month and day
         * products, but we have to do something with any fractional part
         * resulting when the factor is non-integral.  We cascade the fractions
         * down to lower units using the conversion factors DAYS_PER_MONTH and
         * SECS_PER_DAY.  Note we do NOT cascade up, since we are not forced to do
         * so by the representation.  The user can choose to cascade up later,
         * using justify_hours and/or justify_days.
         */

        /*
         * Fractional months full days into days.
         *
         * Floating point calculation are inherently imprecise, so these
         * calculations are crafted to produce the most reliable result possible.
         * TSROUND() is needed to more accurately produce whole numbers where
         * appropriate.
         */
        month_remainder_days =
            (orig_month as f64 * factor - (*result).month as f64) * DAYS_PER_MONTH as f64;
        month_remainder_days = TSROUND(month_remainder_days);
        /*
         * orig_month * factor and result->month differ by less than 1 (the
         * product passed the int32 test above and was truncated), so
         * abs(month_remainder_days) is at most DAYS_PER_MONTH and the (int)
         * conversions of it here and below are defined.
         */
        sec_remainder = (orig_day as f64 * factor - (*result).day as f64 + month_remainder_days
            - (month_remainder_days as c_int) as f64)
            * SECS_PER_DAY as f64;
        sec_remainder = TSROUND(sec_remainder);

        /*
         * Might have 24:00:00 hours due to rounding, or >24 hours because of time
         * cascade from months and days.  It might still be >24 if the combination
         * of cascade and the seconds factor operation itself.
         */
        if fabs(sec_remainder) >= SECS_PER_DAY as f64 {
            /*
             * abs(sec_remainder) is below 2 * SECS_PER_DAY (two fractions
             * below 1, times SECS_PER_DAY), so the (int) conversions are
             * defined.
             */
            if pg_add_s32_overflow(
                (*result).day,
                (sec_remainder / SECS_PER_DAY as f64) as c_int,
                &raw mut (*result).day,
            ) {
                break 'out_of_range;
            }
            sec_remainder -=
                ((sec_remainder / SECS_PER_DAY as f64) as c_int).wrapping_mul(SECS_PER_DAY) as f64;
        }

        /* cascade units down */
        if pg_add_s32_overflow(
            (*result).day,
            month_remainder_days as int32,
            &raw mut (*result).day,
        ) {
            break 'out_of_range;
        }
        result_double = rint((*span).time as f64 * factor + sec_remainder * USECS_PER_SEC as f64);
        if isnan(result_double) != 0 || !FLOAT8_FITS_IN_INT64(result_double) {
            break 'out_of_range;
        }
        /* FLOAT8_FITS_IN_INT64 is tested first, so the (int64) conversion is defined */
        (*result).time = result_double as int64;

        if INTERVAL_NOT_FINITE(result) {
            break 'out_of_range;
        }

        return IntervalPGetDatum(result);
    }

    /* out_of_range: */
    ereport!(
        ERROR,
        errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
        errmsg!("interval out of range")
    );

    /* PG_RETURN_NULL(); keep compiler quiet: unreachable here */
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mul_d_interval(fcinfo: FunctionCallInfo) -> Datum {
    /* Args are float8 and Interval *, but leave them as generic Datum */
    let factor: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let span: Datum = PG_GETARG_DATUM(fcinfo, 1);

    DirectFunctionCall2(interval_mul, span, factor)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_div(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(interval_div);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let factor: float8 = PG_GETARG_FLOAT8(fcinfo, 1);
    let mut month_remainder_days: f64;
    let mut sec_remainder: f64;
    let mut result_double: f64;
    let orig_month: int32 = (*span).month;
    let orig_day: int32 = (*span).day;
    let result: *mut Interval;

    result = palloc_object::<Interval>();

    if factor == 0.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DIVISION_BY_ZERO),
            errmsg!("division by zero")
        );
    }

    /* Each "goto out_of_range" of the C is a "break 'out_of_range". */
    'out_of_range: {
        /*
         * Handle NaN and infinities.
         *
         * We treat "infinity / infinity" as an error, since the interval type has
         * nothing equivalent to NaN.  Otherwise, dividing by infinity is handled
         * by the regular division code, causing all fields to be set to zero.
         */
        if isnan(factor) != 0 {
            break 'out_of_range;
        }

        if INTERVAL_NOT_FINITE(span) {
            if isinf(factor) != 0 {
                break 'out_of_range;
            }

            if factor < 0.0 {
                interval_um_internal(span, result);
            } else {
                memcpy(
                    result as *mut c_void,
                    span as *const c_void,
                    size_of::<Interval>(),
                );
            }

            return IntervalPGetDatum(result);
        }

        result_double = (*span).month as f64 / factor;
        if isnan(result_double) != 0 || !FLOAT8_FITS_IN_INT32(result_double) {
            break 'out_of_range;
        }
        /* FLOAT8_FITS_IN_INT32 is tested first, so the (int32) conversion is defined */
        (*result).month = result_double as int32;

        result_double = (*span).day as f64 / factor;
        if isnan(result_double) != 0 || !FLOAT8_FITS_IN_INT32(result_double) {
            break 'out_of_range;
        }
        /* FLOAT8_FITS_IN_INT32 is tested first, so the (int32) conversion is defined */
        (*result).day = result_double as int32;

        /*
         * Fractional months full days into days.  See comment in interval_mul().
         */
        month_remainder_days =
            (orig_month as f64 / factor - (*result).month as f64) * DAYS_PER_MONTH as f64;
        month_remainder_days = TSROUND(month_remainder_days);
        /*
         * As in interval_mul(), abs(month_remainder_days) is at most
         * DAYS_PER_MONTH, so the (int) conversions of it are defined.
         */
        sec_remainder = (orig_day as f64 / factor - (*result).day as f64 + month_remainder_days
            - (month_remainder_days as c_int) as f64)
            * SECS_PER_DAY as f64;
        sec_remainder = TSROUND(sec_remainder);
        if fabs(sec_remainder) >= SECS_PER_DAY as f64 {
            /* As in interval_mul(), the (int) conversions are defined */
            if pg_add_s32_overflow(
                (*result).day,
                (sec_remainder / SECS_PER_DAY as f64) as c_int,
                &raw mut (*result).day,
            ) {
                break 'out_of_range;
            }
            sec_remainder -=
                ((sec_remainder / SECS_PER_DAY as f64) as c_int).wrapping_mul(SECS_PER_DAY) as f64;
        }

        /* cascade units down */
        if pg_add_s32_overflow(
            (*result).day,
            month_remainder_days as int32,
            &raw mut (*result).day,
        ) {
            break 'out_of_range;
        }
        result_double = rint((*span).time as f64 / factor + sec_remainder * USECS_PER_SEC as f64);
        if isnan(result_double) != 0 || !FLOAT8_FITS_IN_INT64(result_double) {
            break 'out_of_range;
        }
        /* FLOAT8_FITS_IN_INT64 is tested first, so the (int64) conversion is defined */
        (*result).time = result_double as int64;

        if INTERVAL_NOT_FINITE(result) {
            break 'out_of_range;
        }

        return IntervalPGetDatum(result);
    }

    /* out_of_range: */
    ereport!(
        ERROR,
        errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
        errmsg!("interval out of range")
    );

    /* PG_RETURN_NULL(); keep compiler quiet: unreachable here */
}

/*
 * in_range support functions for timestamps and intervals.
 *
 * Per SQL spec, we support these with interval as the offset type.
 * The spec's restriction that the offset not be negative is a bit hard to
 * decipher for intervals, but we choose to interpret it the same as our
 * interval comparison operators would.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_timestamptz_interval(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(in_range_timestamptz_interval);
    let val: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let base: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);
    let offset: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 2);
    let sub: bool = PG_GETARG_BOOL(fcinfo, 3);
    let less: bool = PG_GETARG_BOOL(fcinfo, 4);
    let sum: TimestampTz;

    if interval_sign(offset) < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PRECEDING_OR_FOLLOWING_SIZE),
            errmsg!("invalid preceding or following size in window function")
        );
    }

    /*
     * Deal with cases where both base and offset are infinite, and computing
     * base +/- offset would cause an error.  As for float and numeric types,
     * we assume that all values infinitely precede +infinity and infinitely
     * follow -infinity.  See in_range_float8_float8() for reasoning.
     */
    if INTERVAL_IS_NOEND(offset)
        && (if sub {
            TIMESTAMP_IS_NOEND(base)
        } else {
            TIMESTAMP_IS_NOBEGIN(base)
        })
    {
        return BoolGetDatum(true);
    }

    /* We don't currently bother to avoid overflow hazards here */
    if sub {
        sum = timestamptz_mi_interval_internal(base, offset, null_mut());
    } else {
        sum = timestamptz_pl_interval_internal(base, offset, null_mut());
    }

    if less {
        BoolGetDatum(val <= sum)
    } else {
        BoolGetDatum(val >= sum)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_timestamp_interval(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(in_range_timestamp_interval);
    let val: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let base: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);
    let offset: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 2);
    let sub: bool = PG_GETARG_BOOL(fcinfo, 3);
    let less: bool = PG_GETARG_BOOL(fcinfo, 4);
    let sum: Timestamp;

    if interval_sign(offset) < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PRECEDING_OR_FOLLOWING_SIZE),
            errmsg!("invalid preceding or following size in window function")
        );
    }

    /*
     * Deal with cases where both base and offset are infinite, and computing
     * base +/- offset would cause an error.  As for float and numeric types,
     * we assume that all values infinitely precede +infinity and infinitely
     * follow -infinity.  See in_range_float8_float8() for reasoning.
     */
    if INTERVAL_IS_NOEND(offset)
        && (if sub {
            TIMESTAMP_IS_NOEND(base)
        } else {
            TIMESTAMP_IS_NOBEGIN(base)
        })
    {
        return BoolGetDatum(true);
    }

    /* We don't currently bother to avoid overflow hazards here */
    if sub {
        sum = DatumGetTimestamp(DirectFunctionCall2(
            timestamp_mi_interval,
            TimestampGetDatum(base),
            IntervalPGetDatum(offset),
        ));
    } else {
        sum = DatumGetTimestamp(DirectFunctionCall2(
            timestamp_pl_interval,
            TimestampGetDatum(base),
            IntervalPGetDatum(offset),
        ));
    }

    if less {
        BoolGetDatum(val <= sum)
    } else {
        BoolGetDatum(val >= sum)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_interval_interval(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(in_range_interval_interval);
    let val: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let base: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let offset: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 2);
    let sub: bool = PG_GETARG_BOOL(fcinfo, 3);
    let less: bool = PG_GETARG_BOOL(fcinfo, 4);
    let sum: *mut Interval;

    if interval_sign(offset) < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PRECEDING_OR_FOLLOWING_SIZE),
            errmsg!("invalid preceding or following size in window function")
        );
    }

    /*
     * Deal with cases where both base and offset are infinite, and computing
     * base +/- offset would cause an error.  As for float and numeric types,
     * we assume that all values infinitely precede +infinity and infinitely
     * follow -infinity.  See in_range_float8_float8() for reasoning.
     */
    if INTERVAL_IS_NOEND(offset)
        && (if sub {
            INTERVAL_IS_NOEND(base)
        } else {
            INTERVAL_IS_NOBEGIN(base)
        })
    {
        return BoolGetDatum(true);
    }

    /* We don't currently bother to avoid overflow hazards here */
    if sub {
        sum = DatumGetIntervalP(DirectFunctionCall2(
            interval_mi,
            IntervalPGetDatum(base),
            IntervalPGetDatum(offset),
        ));
    } else {
        sum = DatumGetIntervalP(DirectFunctionCall2(
            interval_pl,
            IntervalPGetDatum(base),
            IntervalPGetDatum(offset),
        ));
    }

    if less {
        BoolGetDatum(interval_cmp_internal(val, sum) <= 0)
    } else {
        BoolGetDatum(interval_cmp_internal(val, sum) >= 0)
    }
}

/*
 * Prepare state data for an interval aggregate function, that needs to compute
 * sum and count, in the aggregate's memory context.
 *
 * The function is used when the state data needs to be allocated in aggregate's
 * context. When the state data needs to be allocated in the current memory
 * context, we use palloc0 directly e.g. interval_avg_deserialize().
 */
unsafe fn makeIntervalAggState(fcinfo: FunctionCallInfo) -> *mut IntervalAggState {
    pg_func!(makeIntervalAggState);
    let state: *mut IntervalAggState;
    let mut agg_context: MemoryContext = null_mut();
    let old_context: MemoryContext;

    if AggCheckCallContext(fcinfo, &raw mut agg_context) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    old_context = MemoryContextSwitchTo(agg_context);

    state = palloc0_object::<IntervalAggState>();

    MemoryContextSwitchTo(old_context);

    state
}

/*
 * Accumulate a new input value for interval aggregate functions.
 */
unsafe fn do_interval_accum(state: *mut IntervalAggState, newval: *mut Interval) {
    /* Infinite inputs are counted separately, and do not affect "N" */
    if INTERVAL_IS_NOBEGIN(newval) {
        (*state).nInfcount = (*state).nInfcount.wrapping_add(1);
        return;
    }

    if INTERVAL_IS_NOEND(newval) {
        (*state).pInfcount = (*state).pInfcount.wrapping_add(1);
        return;
    }

    finite_interval_pl(&raw const (*state).sumX, newval, &raw mut (*state).sumX);
    (*state).N = (*state).N.wrapping_add(1);
}

/*
 * Remove the given interval value from the aggregated state.
 */
unsafe fn do_interval_discard(state: *mut IntervalAggState, newval: *mut Interval) {
    /* Infinite inputs are counted separately, and do not affect "N" */
    if INTERVAL_IS_NOBEGIN(newval) {
        (*state).nInfcount = (*state).nInfcount.wrapping_sub(1);
        return;
    }

    if INTERVAL_IS_NOEND(newval) {
        (*state).pInfcount = (*state).pInfcount.wrapping_sub(1);
        return;
    }

    /* Handle the to-be-discarded finite value. */
    (*state).N = (*state).N.wrapping_sub(1);
    if (*state).N > 0 {
        finite_interval_mi(&raw const (*state).sumX, newval, &raw mut (*state).sumX);
    } else {
        /* All values discarded, reset the state */
        Assert!((*state).N == 0);
        memset(
            &raw mut (*state).sumX as *mut c_void,
            0,
            size_of::<Interval>(),
        );
    }
}

/*
 * Transition function for sum() and avg() interval aggregates.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_avg_accum(fcinfo: FunctionCallInfo) -> Datum {
    let mut state: *mut IntervalAggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut IntervalAggState
    };

    /* Create the state data on the first call */
    if state.is_null() {
        state = makeIntervalAggState(fcinfo);
    }

    if !PG_ARGISNULL(fcinfo, 1) {
        do_interval_accum(state, PG_GETARG_INTERVAL_P(fcinfo, 1));
    }

    PointerGetDatum(state)
}

/*
 * Combine function for sum() and avg() interval aggregates.
 *
 * Combine the given internal aggregate states and place the combination in
 * the first argument.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_avg_combine(fcinfo: FunctionCallInfo) -> Datum {
    let mut state1: *mut IntervalAggState;
    let state2: *mut IntervalAggState;

    state1 = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut IntervalAggState
    };
    state2 = if PG_ARGISNULL(fcinfo, 1) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 1) as *mut IntervalAggState
    };

    if state2.is_null() {
        /*
         * NULL state2 is easy, just return state1, which we know is already
         * in the agg_context
         */
        if state1.is_null() {
            PG_RETURN_NULL!(fcinfo);
        }
        return PointerGetDatum(state1);
    }

    if state1.is_null() {
        /* manually copy all fields from state2 to state1 */
        state1 = makeIntervalAggState(fcinfo);

        (*state1).N = (*state2).N;
        (*state1).pInfcount = (*state2).pInfcount;
        (*state1).nInfcount = (*state2).nInfcount;

        (*state1).sumX.day = (*state2).sumX.day;
        (*state1).sumX.month = (*state2).sumX.month;
        (*state1).sumX.time = (*state2).sumX.time;

        return PointerGetDatum(state1);
    }

    (*state1).N = (*state1).N.wrapping_add((*state2).N);
    (*state1).pInfcount = (*state1).pInfcount.wrapping_add((*state2).pInfcount);
    (*state1).nInfcount = (*state1).nInfcount.wrapping_add((*state2).nInfcount);

    /* Accumulate finite interval values, if any. */
    if (*state2).N > 0 {
        finite_interval_pl(
            &raw const (*state1).sumX,
            &raw const (*state2).sumX,
            &raw mut (*state1).sumX,
        );
    }

    PointerGetDatum(state1)
}

/*
 * interval_avg_serialize
 *		Serialize IntervalAggState for interval aggregates.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_avg_serialize(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(interval_avg_serialize);
    let state: *mut IntervalAggState;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let result: *mut bytea;

    /* Ensure we disallow calling when not in aggregate context */
    if AggCheckCallContext(fcinfo, null_mut()) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    state = PG_GETARG_POINTER(fcinfo, 0) as *mut IntervalAggState;

    pq_begintypsend(buf.as_mut_ptr());

    /* N */
    pq_sendint64(buf.as_mut_ptr(), (*state).N as uint64);

    /* sumX */
    pq_sendint64(buf.as_mut_ptr(), (*state).sumX.time as uint64);
    pq_sendint32(buf.as_mut_ptr(), (*state).sumX.day as uint32);
    pq_sendint32(buf.as_mut_ptr(), (*state).sumX.month as uint32);

    /* pInfcount */
    pq_sendint64(buf.as_mut_ptr(), (*state).pInfcount as uint64);

    /* nInfcount */
    pq_sendint64(buf.as_mut_ptr(), (*state).nInfcount as uint64);

    result = pq_endtypsend(buf.as_mut_ptr());

    PointerGetDatum(result)
}

/*
 * interval_avg_deserialize
 *		Deserialize bytea into IntervalAggState for interval aggregates.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_avg_deserialize(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(interval_avg_deserialize);
    let sstate: *mut bytea;
    let result: *mut IntervalAggState;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    if AggCheckCallContext(fcinfo, null_mut()) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    sstate = PG_GETARG_BYTEA_PP(fcinfo, 0);

    /*
     * Initialize a StringInfo so that we can "receive" it using the standard
     * recv-function infrastructure.
     */
    initReadOnlyStringInfo(
        buf.as_mut_ptr(),
        VARDATA_ANY(sstate),
        VARSIZE_ANY_EXHDR(sstate) as c_int,
    );

    result = palloc0_object::<IntervalAggState>();

    /* N */
    (*result).N = pq_getmsgint64(buf.as_mut_ptr());

    /* sumX */
    (*result).sumX.time = pq_getmsgint64(buf.as_mut_ptr());
    (*result).sumX.day = pq_getmsgint(buf.as_mut_ptr(), 4) as int32;
    (*result).sumX.month = pq_getmsgint(buf.as_mut_ptr(), 4) as int32;

    /* pInfcount */
    (*result).pInfcount = pq_getmsgint64(buf.as_mut_ptr());

    /* nInfcount */
    (*result).nInfcount = pq_getmsgint64(buf.as_mut_ptr());

    pq_getmsgend(buf.as_mut_ptr());

    PointerGetDatum(result)
}

/*
 * Inverse transition function for sum() and avg() interval aggregates.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_avg_accum_inv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(interval_avg_accum_inv);
    let state: *mut IntervalAggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut IntervalAggState
    };

    /* Should not get here with no state */
    if state.is_null() {
        elog!(ERROR, "interval_avg_accum_inv called with NULL state");
    }

    if !PG_ARGISNULL(fcinfo, 1) {
        do_interval_discard(state, PG_GETARG_INTERVAL_P(fcinfo, 1));
    }

    PointerGetDatum(state)
}

/* avg(interval) aggregate final function */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_avg(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(interval_avg);
    let state: *mut IntervalAggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut IntervalAggState
    };

    /* If there were no non-null inputs, return NULL */
    if state.is_null() || IA_TOTAL_COUNT(state) == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /*
     * Aggregating infinities that all have the same sign produces infinity
     * with that sign.  Aggregating infinities with different signs results in
     * an error.
     */
    if (*state).pInfcount > 0 || (*state).nInfcount > 0 {
        let result: *mut Interval;

        if (*state).pInfcount > 0 && (*state).nInfcount > 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("interval out of range")
            );
        }

        result = palloc_object::<Interval>();
        if (*state).pInfcount > 0 {
            INTERVAL_NOEND(result);
        } else {
            INTERVAL_NOBEGIN(result);
        }

        return IntervalPGetDatum(result);
    }

    DirectFunctionCall2(
        interval_div,
        IntervalPGetDatum(&raw const (*state).sumX),
        Float8GetDatum((*state).N as f64),
    )
}

/* sum(interval) aggregate final function */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_sum(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(interval_sum);
    let state: *mut IntervalAggState;
    let result: *mut Interval;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut IntervalAggState
    };

    /* If there were no non-null inputs, return NULL */
    if state.is_null() || IA_TOTAL_COUNT(state) == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /*
     * Aggregating infinities that all have the same sign produces infinity
     * with that sign.  Aggregating infinities with different signs results in
     * an error.
     */
    if (*state).pInfcount > 0 && (*state).nInfcount > 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("interval out of range")
        );
    }

    result = palloc_object::<Interval>();

    if (*state).pInfcount > 0 {
        INTERVAL_NOEND(result);
    } else if (*state).nInfcount > 0 {
        INTERVAL_NOBEGIN(result);
    } else {
        memcpy(
            result as *mut c_void,
            &raw const (*state).sumX as *const c_void,
            size_of::<Interval>(),
        );
    }

    IntervalPGetDatum(result)
}

/*
 * timestamp_age()
 * Calculate time difference while retaining year/month fields.
 * Note that this does not result in an accurate absolute time span
 *	since year and month are out of context once the arithmetic
 *	is done.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_age(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamp_age);
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);
    let result: *mut Interval;
    let mut fsec1: fsec_t = 0;
    let mut fsec2: fsec_t = 0;
    let mut tt = MaybeUninit::<pg_itm>::uninit();
    let tm: *mut pg_itm = tt.as_mut_ptr();
    let mut tt1 = MaybeUninit::<pg_tm>::uninit();
    let tm1: *mut pg_tm = tt1.as_mut_ptr();
    let mut tt2 = MaybeUninit::<pg_tm>::uninit();
    let tm2: *mut pg_tm = tt2.as_mut_ptr();

    result = palloc_object::<Interval>();

    /*
     * Handle infinities.
     *
     * We treat anything that amounts to "infinity - infinity" as an error,
     * since the interval type has nothing equivalent to NaN.
     */
    if TIMESTAMP_IS_NOBEGIN(dt1) {
        if TIMESTAMP_IS_NOBEGIN(dt2) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("interval out of range")
            );
        } else {
            INTERVAL_NOBEGIN(result);
        }
    } else if TIMESTAMP_IS_NOEND(dt1) {
        if TIMESTAMP_IS_NOEND(dt2) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("interval out of range")
            );
        } else {
            INTERVAL_NOEND(result);
        }
    } else if TIMESTAMP_IS_NOBEGIN(dt2) {
        INTERVAL_NOEND(result);
    } else if TIMESTAMP_IS_NOEND(dt2) {
        INTERVAL_NOBEGIN(result);
    } else if timestamp2tm(dt1, null_mut(), tm1, &raw mut fsec1, null_mut(), null_mut()) == 0
        && timestamp2tm(dt2, null_mut(), tm2, &raw mut fsec2, null_mut(), null_mut()) == 0
    {
        /* form the symbolic difference */
        (*tm).tm_usec = fsec1.wrapping_sub(fsec2);
        (*tm).tm_sec = (*tm1).tm_sec.wrapping_sub((*tm2).tm_sec);
        (*tm).tm_min = (*tm1).tm_min.wrapping_sub((*tm2).tm_min);
        /* computed in int, then widened to the int64 tm_hour */
        (*tm).tm_hour = (*tm1).tm_hour.wrapping_sub((*tm2).tm_hour) as int64;
        (*tm).tm_mday = (*tm1).tm_mday.wrapping_sub((*tm2).tm_mday);
        (*tm).tm_mon = (*tm1).tm_mon.wrapping_sub((*tm2).tm_mon);
        (*tm).tm_year = (*tm1).tm_year.wrapping_sub((*tm2).tm_year);

        /* flip sign if necessary... */
        if dt1 < dt2 {
            (*tm).tm_usec = (*tm).tm_usec.wrapping_neg();
            (*tm).tm_sec = (*tm).tm_sec.wrapping_neg();
            (*tm).tm_min = (*tm).tm_min.wrapping_neg();
            (*tm).tm_hour = (*tm).tm_hour.wrapping_neg();
            (*tm).tm_mday = (*tm).tm_mday.wrapping_neg();
            (*tm).tm_mon = (*tm).tm_mon.wrapping_neg();
            (*tm).tm_year = (*tm).tm_year.wrapping_neg();
        }

        /* propagate any negative fields into the next higher field */
        while (*tm).tm_usec < 0 {
            /* USECS_PER_SEC is int64: the sum is computed in int64 */
            (*tm).tm_usec = ((*tm).tm_usec as int64).wrapping_add(USECS_PER_SEC) as c_int;
            (*tm).tm_sec = (*tm).tm_sec.wrapping_sub(1);
        }

        while (*tm).tm_sec < 0 {
            (*tm).tm_sec = (*tm).tm_sec.wrapping_add(SECS_PER_MINUTE);
            (*tm).tm_min = (*tm).tm_min.wrapping_sub(1);
        }

        while (*tm).tm_min < 0 {
            (*tm).tm_min = (*tm).tm_min.wrapping_add(MINS_PER_HOUR);
            (*tm).tm_hour = (*tm).tm_hour.wrapping_sub(1);
        }

        while (*tm).tm_hour < 0 {
            (*tm).tm_hour = (*tm).tm_hour.wrapping_add(HOURS_PER_DAY as int64);
            (*tm).tm_mday = (*tm).tm_mday.wrapping_sub(1);
        }

        while (*tm).tm_mday < 0 {
            /* tm_mon of a pg_tm filled by timestamp2tm is in [1, 12] */
            if dt1 < dt2 {
                (*tm).tm_mday = (*tm).tm_mday.wrapping_add(
                    day_tab[isleap((*tm1).tm_year) as usize][((*tm1).tm_mon - 1) as usize],
                );
                (*tm).tm_mon = (*tm).tm_mon.wrapping_sub(1);
            } else {
                (*tm).tm_mday = (*tm).tm_mday.wrapping_add(
                    day_tab[isleap((*tm2).tm_year) as usize][((*tm2).tm_mon - 1) as usize],
                );
                (*tm).tm_mon = (*tm).tm_mon.wrapping_sub(1);
            }
        }

        while (*tm).tm_mon < 0 {
            (*tm).tm_mon = (*tm).tm_mon.wrapping_add(MONTHS_PER_YEAR);
            (*tm).tm_year = (*tm).tm_year.wrapping_sub(1);
        }

        /* recover sign if necessary... */
        if dt1 < dt2 {
            (*tm).tm_usec = (*tm).tm_usec.wrapping_neg();
            (*tm).tm_sec = (*tm).tm_sec.wrapping_neg();
            (*tm).tm_min = (*tm).tm_min.wrapping_neg();
            (*tm).tm_hour = (*tm).tm_hour.wrapping_neg();
            (*tm).tm_mday = (*tm).tm_mday.wrapping_neg();
            (*tm).tm_mon = (*tm).tm_mon.wrapping_neg();
            (*tm).tm_year = (*tm).tm_year.wrapping_neg();
        }

        if itm2interval(tm, result) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("interval out of range")
            );
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    IntervalPGetDatum(result)
}

/*
 * timestamptz_age()
 * Calculate time difference while retaining year/month fields.
 * Note that this does not result in an accurate absolute time span
 *	since year and month are out of context once the arithmetic
 *	is done.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_age(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamptz_age);
    let dt1: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let dt2: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);
    let result: *mut Interval;
    let mut fsec1: fsec_t = 0;
    let mut fsec2: fsec_t = 0;
    let mut tt = MaybeUninit::<pg_itm>::uninit();
    let tm: *mut pg_itm = tt.as_mut_ptr();
    let mut tt1 = MaybeUninit::<pg_tm>::uninit();
    let tm1: *mut pg_tm = tt1.as_mut_ptr();
    let mut tt2 = MaybeUninit::<pg_tm>::uninit();
    let tm2: *mut pg_tm = tt2.as_mut_ptr();
    let mut tz1: c_int = 0;
    let mut tz2: c_int = 0;

    result = palloc_object::<Interval>();

    /*
     * Handle infinities.
     *
     * We treat anything that amounts to "infinity - infinity" as an error,
     * since the interval type has nothing equivalent to NaN.
     */
    if TIMESTAMP_IS_NOBEGIN(dt1) {
        if TIMESTAMP_IS_NOBEGIN(dt2) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("interval out of range")
            );
        } else {
            INTERVAL_NOBEGIN(result);
        }
    } else if TIMESTAMP_IS_NOEND(dt1) {
        if TIMESTAMP_IS_NOEND(dt2) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("interval out of range")
            );
        } else {
            INTERVAL_NOEND(result);
        }
    } else if TIMESTAMP_IS_NOBEGIN(dt2) {
        INTERVAL_NOEND(result);
    } else if TIMESTAMP_IS_NOEND(dt2) {
        INTERVAL_NOBEGIN(result);
    } else if timestamp2tm(
        dt1,
        &raw mut tz1,
        tm1,
        &raw mut fsec1,
        null_mut(),
        null_mut(),
    ) == 0
        && timestamp2tm(
            dt2,
            &raw mut tz2,
            tm2,
            &raw mut fsec2,
            null_mut(),
            null_mut(),
        ) == 0
    {
        /* form the symbolic difference */
        (*tm).tm_usec = fsec1.wrapping_sub(fsec2);
        (*tm).tm_sec = (*tm1).tm_sec.wrapping_sub((*tm2).tm_sec);
        (*tm).tm_min = (*tm1).tm_min.wrapping_sub((*tm2).tm_min);
        /* computed in int, then widened to the int64 tm_hour */
        (*tm).tm_hour = (*tm1).tm_hour.wrapping_sub((*tm2).tm_hour) as int64;
        (*tm).tm_mday = (*tm1).tm_mday.wrapping_sub((*tm2).tm_mday);
        (*tm).tm_mon = (*tm1).tm_mon.wrapping_sub((*tm2).tm_mon);
        (*tm).tm_year = (*tm1).tm_year.wrapping_sub((*tm2).tm_year);

        /* flip sign if necessary... */
        if dt1 < dt2 {
            (*tm).tm_usec = (*tm).tm_usec.wrapping_neg();
            (*tm).tm_sec = (*tm).tm_sec.wrapping_neg();
            (*tm).tm_min = (*tm).tm_min.wrapping_neg();
            (*tm).tm_hour = (*tm).tm_hour.wrapping_neg();
            (*tm).tm_mday = (*tm).tm_mday.wrapping_neg();
            (*tm).tm_mon = (*tm).tm_mon.wrapping_neg();
            (*tm).tm_year = (*tm).tm_year.wrapping_neg();
        }

        /* propagate any negative fields into the next higher field */
        while (*tm).tm_usec < 0 {
            /* USECS_PER_SEC is int64: the sum is computed in int64 */
            (*tm).tm_usec = ((*tm).tm_usec as int64).wrapping_add(USECS_PER_SEC) as c_int;
            (*tm).tm_sec = (*tm).tm_sec.wrapping_sub(1);
        }

        while (*tm).tm_sec < 0 {
            (*tm).tm_sec = (*tm).tm_sec.wrapping_add(SECS_PER_MINUTE);
            (*tm).tm_min = (*tm).tm_min.wrapping_sub(1);
        }

        while (*tm).tm_min < 0 {
            (*tm).tm_min = (*tm).tm_min.wrapping_add(MINS_PER_HOUR);
            (*tm).tm_hour = (*tm).tm_hour.wrapping_sub(1);
        }

        while (*tm).tm_hour < 0 {
            (*tm).tm_hour = (*tm).tm_hour.wrapping_add(HOURS_PER_DAY as int64);
            (*tm).tm_mday = (*tm).tm_mday.wrapping_sub(1);
        }

        while (*tm).tm_mday < 0 {
            /* tm_mon of a pg_tm filled by timestamp2tm is in [1, 12] */
            if dt1 < dt2 {
                (*tm).tm_mday = (*tm).tm_mday.wrapping_add(
                    day_tab[isleap((*tm1).tm_year) as usize][((*tm1).tm_mon - 1) as usize],
                );
                (*tm).tm_mon = (*tm).tm_mon.wrapping_sub(1);
            } else {
                (*tm).tm_mday = (*tm).tm_mday.wrapping_add(
                    day_tab[isleap((*tm2).tm_year) as usize][((*tm2).tm_mon - 1) as usize],
                );
                (*tm).tm_mon = (*tm).tm_mon.wrapping_sub(1);
            }
        }

        while (*tm).tm_mon < 0 {
            (*tm).tm_mon = (*tm).tm_mon.wrapping_add(MONTHS_PER_YEAR);
            (*tm).tm_year = (*tm).tm_year.wrapping_sub(1);
        }

        /*
         * Note: we deliberately ignore any difference between tz1 and tz2.
         */

        /* recover sign if necessary... */
        if dt1 < dt2 {
            (*tm).tm_usec = (*tm).tm_usec.wrapping_neg();
            (*tm).tm_sec = (*tm).tm_sec.wrapping_neg();
            (*tm).tm_min = (*tm).tm_min.wrapping_neg();
            (*tm).tm_hour = (*tm).tm_hour.wrapping_neg();
            (*tm).tm_mday = (*tm).tm_mday.wrapping_neg();
            (*tm).tm_mon = (*tm).tm_mon.wrapping_neg();
            (*tm).tm_year = (*tm).tm_year.wrapping_neg();
        }

        if itm2interval(tm, result) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("interval out of range")
            );
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    IntervalPGetDatum(result)
}

/*----------------------------------------------------------
 *	Conversion operators.
 *---------------------------------------------------------*/

/*
 * timestamp_bin()
 * Bin timestamp into specified interval.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_bin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamp_bin);
    let stride: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let timestamp: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);
    let origin: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 2);
    let mut result: Timestamp;
    let mut stride_usecs: Timestamp = 0;
    let mut tm_diff: Timestamp = 0;
    let tm_modulo: Timestamp;
    let tm_delta: Timestamp;

    if TIMESTAMP_NOT_FINITE(timestamp) {
        return TimestampGetDatum(timestamp);
    }

    if TIMESTAMP_NOT_FINITE(origin) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("origin out of range")
        );
    }

    if INTERVAL_NOT_FINITE(stride) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamps cannot be binned into infinite intervals")
        );
    }

    if (*stride).month != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("timestamps cannot be binned into intervals containing months or years")
        );
    }

    if pg_mul_s64_overflow((*stride).day as int64, USECS_PER_DAY, &raw mut stride_usecs)
        || pg_add_s64_overflow(stride_usecs, (*stride).time, &raw mut stride_usecs)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("interval out of range")
        );
    }

    if stride_usecs <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("stride must be greater than zero")
        );
    }

    if pg_sub_s64_overflow(timestamp, origin, &raw mut tm_diff) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("interval out of range")
        );
    }

    /* These calculations cannot overflow */
    /* stride_usecs > 0 here, so the % cannot trap */
    tm_modulo = tm_diff % stride_usecs;
    tm_delta = tm_diff.wrapping_sub(tm_modulo);
    result = origin.wrapping_add(tm_delta);

    /*
     * We want to round towards -infinity, not 0, when tm_diff is negative and
     * not a multiple of stride_usecs.  This adjustment *can* cause overflow,
     * since the result might now be out of the range origin .. timestamp.
     */
    if tm_modulo < 0 {
        if pg_sub_s64_overflow(result, stride_usecs, &raw mut result) || !IS_VALID_TIMESTAMP(result)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }
    }

    TimestampGetDatum(result)
}

/*
 * timestamp_trunc()
 * Truncate timestamp to specified units.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_trunc(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamp_trunc);
    let units: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let timestamp: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);
    let mut result: Timestamp = 0;
    let type_: c_int;
    let mut val: c_int = 0;
    let lowunits: *mut c_char;
    let mut fsec: fsec_t = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();

    lowunits =
        downcase_truncate_identifier(VARDATA_ANY(units), VARSIZE_ANY_EXHDR(units) as c_int, false);

    type_ = DecodeUnits(0, lowunits, &raw mut val);

    if type_ == UNITS {
        if TIMESTAMP_NOT_FINITE(timestamp) {
            /*
             * Errors thrown here for invalid units should exactly match those
             * below, else there will be unexpected discrepancies between
             * finite- and infinite-input cases.
             */
            match val {
                DTK_WEEK | DTK_MILLENNIUM | DTK_CENTURY | DTK_DECADE | DTK_YEAR | DTK_QUARTER
                | DTK_MONTH | DTK_DAY | DTK_HOUR | DTK_MINUTE | DTK_SECOND | DTK_MILLISEC
                | DTK_MICROSEC => {
                    return TimestampGetDatum(timestamp);
                }
                _ => {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "unit \"%s\" not supported for type %s",
                            lowunits,
                            format_type_be(TIMESTAMPOID as Oid)
                        )
                    );
                    /* result = 0; unreachable after ERROR */
                }
            }
        }

        if timestamp2tm(
            timestamp,
            null_mut(),
            tm,
            &raw mut fsec,
            null_mut(),
            null_mut(),
        ) != 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }

        match val {
            DTK_WEEK => {
                let woy: c_int;

                woy = date2isoweek((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday);

                /*
                 * If it is week 52/53 and the month is January, then the
                 * week must belong to the previous year. Also, some
                 * December dates belong to the next year.
                 */
                if woy >= 52 && (*tm).tm_mon == 1 {
                    (*tm).tm_year = (*tm).tm_year.wrapping_sub(1);
                }
                if woy <= 1 && (*tm).tm_mon == MONTHS_PER_YEAR {
                    (*tm).tm_year = (*tm).tm_year.wrapping_add(1);
                }
                isoweek2date(
                    woy,
                    &raw mut (*tm).tm_year,
                    &raw mut (*tm).tm_mon,
                    &raw mut (*tm).tm_mday,
                );
                (*tm).tm_hour = 0;
                (*tm).tm_min = 0;
                (*tm).tm_sec = 0;
                fsec = 0;
            }
            DTK_MILLENNIUM | DTK_CENTURY | DTK_DECADE | DTK_YEAR | DTK_QUARTER | DTK_MONTH
            | DTK_DAY | DTK_HOUR | DTK_MINUTE | DTK_SECOND => {
                /*
                 * In the C these cases fall through, from DTK_MILLENNIUM
                 * down to DTK_SECOND (pg_fallthrough): the code of each case
                 * runs for its own unit and for every unit above it.
                 * "entry" numbers the case the C enters; the code of case n
                 * runs when entry <= n.
                 */
                let entry: c_int = match val {
                    DTK_MILLENNIUM => 0,
                    DTK_CENTURY => 1,
                    DTK_DECADE => 2,
                    DTK_YEAR => 3,
                    DTK_QUARTER => 4,
                    DTK_MONTH => 5,
                    DTK_DAY => 6,
                    DTK_HOUR => 7,
                    DTK_MINUTE => 8,
                    _ => 9, /* DTK_SECOND */
                };

                /* case DTK_MILLENNIUM: */
                if entry <= 0 {
                    /* see comments in timestamptz_trunc */
                    if (*tm).tm_year > 0 {
                        (*tm).tm_year = ((*tm).tm_year.wrapping_add(999) / 1000)
                            .wrapping_mul(1000)
                            .wrapping_sub(999);
                    } else {
                        (*tm).tm_year = (999i32.wrapping_sub((*tm).tm_year.wrapping_sub(1)) / 1000)
                            .wrapping_neg()
                            .wrapping_mul(1000)
                            .wrapping_add(1);
                    }
                }
                /* case DTK_CENTURY: */
                if entry <= 1 {
                    /* see comments in timestamptz_trunc */
                    if (*tm).tm_year > 0 {
                        (*tm).tm_year = ((*tm).tm_year.wrapping_add(99) / 100)
                            .wrapping_mul(100)
                            .wrapping_sub(99);
                    } else {
                        (*tm).tm_year = (99i32.wrapping_sub((*tm).tm_year.wrapping_sub(1)) / 100)
                            .wrapping_neg()
                            .wrapping_mul(100)
                            .wrapping_add(1);
                    }
                }
                /* case DTK_DECADE: */
                if entry <= 2 {
                    /* see comments in timestamptz_trunc */
                    if val != DTK_MILLENNIUM && val != DTK_CENTURY {
                        if (*tm).tm_year > 0 {
                            (*tm).tm_year = ((*tm).tm_year / 10).wrapping_mul(10);
                        } else {
                            (*tm).tm_year = (8i32.wrapping_sub((*tm).tm_year.wrapping_sub(1)) / 10)
                                .wrapping_neg()
                                .wrapping_mul(10);
                        }
                    }
                }
                /* case DTK_YEAR: */
                if entry <= 3 {
                    (*tm).tm_mon = 1;
                }
                /* case DTK_QUARTER: */
                if entry <= 4 {
                    (*tm).tm_mon = (3 * (((*tm).tm_mon.wrapping_sub(1)) / 3)).wrapping_add(1);
                }
                /* case DTK_MONTH: */
                if entry <= 5 {
                    (*tm).tm_mday = 1;
                }
                /* case DTK_DAY: */
                if entry <= 6 {
                    (*tm).tm_hour = 0;
                }
                /* case DTK_HOUR: */
                if entry <= 7 {
                    (*tm).tm_min = 0;
                }
                /* case DTK_MINUTE: */
                if entry <= 8 {
                    (*tm).tm_sec = 0;
                }
                /* case DTK_SECOND: */
                fsec = 0;
            }

            DTK_MILLISEC => {
                fsec = (fsec / 1000) * 1000;
            }

            DTK_MICROSEC => {}

            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unit \"%s\" not supported for type %s",
                        lowunits,
                        format_type_be(TIMESTAMPOID as Oid)
                    )
                );
                /* result = 0; unreachable after ERROR */
            }
        }

        if tm2timestamp(tm, fsec, null_mut(), &raw mut result) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "unit \"%s\" not recognized for type %s",
                lowunits,
                format_type_be(TIMESTAMPOID as Oid)
            )
        );
        /* result = 0; unreachable after ERROR */
    }

    TimestampGetDatum(result)
}

/*
 * timestamptz_bin()
 * Bin timestamptz into specified interval using specified origin.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_bin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamptz_bin);
    let stride: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);
    let origin: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 2);
    let mut result: TimestampTz;
    let mut stride_usecs: TimestampTz = 0;
    let mut tm_diff: TimestampTz = 0;
    let tm_modulo: TimestampTz;
    let tm_delta: TimestampTz;

    if TIMESTAMP_NOT_FINITE(timestamp) {
        return TimestampTzGetDatum(timestamp);
    }

    if TIMESTAMP_NOT_FINITE(origin) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("origin out of range")
        );
    }

    if INTERVAL_NOT_FINITE(stride) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamps cannot be binned into infinite intervals")
        );
    }

    if (*stride).month != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("timestamps cannot be binned into intervals containing months or years")
        );
    }

    if pg_mul_s64_overflow((*stride).day as int64, USECS_PER_DAY, &raw mut stride_usecs)
        || pg_add_s64_overflow(stride_usecs, (*stride).time, &raw mut stride_usecs)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("interval out of range")
        );
    }

    if stride_usecs <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("stride must be greater than zero")
        );
    }

    if pg_sub_s64_overflow(timestamp, origin, &raw mut tm_diff) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("interval out of range")
        );
    }

    /* These calculations cannot overflow */
    /* stride_usecs > 0 here, so the % cannot trap */
    tm_modulo = tm_diff % stride_usecs;
    tm_delta = tm_diff.wrapping_sub(tm_modulo);
    result = origin.wrapping_add(tm_delta);

    /*
     * We want to round towards -infinity, not 0, when tm_diff is negative and
     * not a multiple of stride_usecs.  This adjustment *can* cause overflow,
     * since the result might now be out of the range origin .. timestamp.
     */
    if tm_modulo < 0 {
        if pg_sub_s64_overflow(result, stride_usecs, &raw mut result) || !IS_VALID_TIMESTAMP(result)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }
    }

    TimestampTzGetDatum(result)
}

/*
 * Common code for timestamptz_trunc() and timestamptz_trunc_zone().
 *
 * tzp identifies the zone to truncate with respect to.  We assume
 * infinite timestamps have already been rejected.
 */
unsafe fn timestamptz_trunc_internal(
    units: *mut text,
    timestamp: TimestampTz,
    tzp: *mut pg_tz,
) -> TimestampTz {
    pg_func!(timestamptz_trunc_internal);
    let mut result: TimestampTz = 0;
    let mut tz: c_int = 0;
    let type_: c_int;
    let mut val: c_int = 0;
    let mut redotz: bool = false;
    let lowunits: *mut c_char;
    let mut fsec: fsec_t = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();

    lowunits =
        downcase_truncate_identifier(VARDATA_ANY(units), VARSIZE_ANY_EXHDR(units) as c_int, false);

    type_ = DecodeUnits(0, lowunits, &raw mut val);

    if type_ == UNITS {
        if TIMESTAMP_NOT_FINITE(timestamp) {
            /*
             * Errors thrown here for invalid units should exactly match those
             * below, else there will be unexpected discrepancies between
             * finite- and infinite-input cases.
             */
            match val {
                DTK_WEEK | DTK_MILLENNIUM | DTK_CENTURY | DTK_DECADE | DTK_YEAR | DTK_QUARTER
                | DTK_MONTH | DTK_DAY | DTK_HOUR | DTK_MINUTE | DTK_SECOND | DTK_MILLISEC
                | DTK_MICROSEC => {
                    return timestamp;
                }

                _ => {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "unit \"%s\" not supported for type %s",
                            lowunits,
                            format_type_be(TIMESTAMPTZOID as Oid)
                        )
                    );
                    /* result = 0; unreachable after ERROR */
                }
            }
        }

        if timestamp2tm(timestamp, &raw mut tz, tm, &raw mut fsec, null_mut(), tzp) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }

        match val {
            DTK_WEEK => {
                let woy: c_int;

                woy = date2isoweek((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday);

                /*
                 * If it is week 52/53 and the month is January, then the
                 * week must belong to the previous year. Also, some
                 * December dates belong to the next year.
                 */
                if woy >= 52 && (*tm).tm_mon == 1 {
                    (*tm).tm_year = (*tm).tm_year.wrapping_sub(1);
                }
                if woy <= 1 && (*tm).tm_mon == MONTHS_PER_YEAR {
                    (*tm).tm_year = (*tm).tm_year.wrapping_add(1);
                }
                isoweek2date(
                    woy,
                    &raw mut (*tm).tm_year,
                    &raw mut (*tm).tm_mon,
                    &raw mut (*tm).tm_mday,
                );
                (*tm).tm_hour = 0;
                (*tm).tm_min = 0;
                (*tm).tm_sec = 0;
                fsec = 0;
                redotz = true;
            }
            /* one may consider DTK_THOUSAND and DTK_HUNDRED... */
            DTK_MILLENNIUM | DTK_CENTURY | DTK_DECADE | DTK_YEAR | DTK_QUARTER | DTK_MONTH
            | DTK_DAY | DTK_HOUR | DTK_MINUTE | DTK_SECOND => {
                /*
                 * In the C these cases fall through, from DTK_MILLENNIUM
                 * down to DTK_SECOND (pg_fallthrough): the code of each case
                 * runs for its own unit and for every unit above it.
                 * "entry" numbers the case the C enters; the code of case n
                 * runs when entry <= n.
                 */
                let entry: c_int = match val {
                    DTK_MILLENNIUM => 0,
                    DTK_CENTURY => 1,
                    DTK_DECADE => 2,
                    DTK_YEAR => 3,
                    DTK_QUARTER => 4,
                    DTK_MONTH => 5,
                    DTK_DAY => 6,
                    DTK_HOUR => 7,
                    DTK_MINUTE => 8,
                    _ => 9, /* DTK_SECOND */
                };

                /* case DTK_MILLENNIUM: */
                if entry <= 0 {
                    /*
                     * truncating to the millennium? what is this supposed to
                     * mean? let us put the first year of the millennium...
                     * i.e. -1000, 1, 1001, 2001...
                     */
                    if (*tm).tm_year > 0 {
                        (*tm).tm_year = ((*tm).tm_year.wrapping_add(999) / 1000)
                            .wrapping_mul(1000)
                            .wrapping_sub(999);
                    } else {
                        (*tm).tm_year = (999i32.wrapping_sub((*tm).tm_year.wrapping_sub(1)) / 1000)
                            .wrapping_neg()
                            .wrapping_mul(1000)
                            .wrapping_add(1);
                    }
                }
                /* case DTK_CENTURY: */
                if entry <= 1 {
                    /* truncating to the century? as above: -100, 1, 101... */
                    if (*tm).tm_year > 0 {
                        (*tm).tm_year = ((*tm).tm_year.wrapping_add(99) / 100)
                            .wrapping_mul(100)
                            .wrapping_sub(99);
                    } else {
                        (*tm).tm_year = (99i32.wrapping_sub((*tm).tm_year.wrapping_sub(1)) / 100)
                            .wrapping_neg()
                            .wrapping_mul(100)
                            .wrapping_add(1);
                    }
                }
                /* case DTK_DECADE: */
                if entry <= 2 {
                    /*
                     * truncating to the decade? first year of the decade.
                     * must not be applied if year was truncated before!
                     */
                    if val != DTK_MILLENNIUM && val != DTK_CENTURY {
                        if (*tm).tm_year > 0 {
                            (*tm).tm_year = ((*tm).tm_year / 10).wrapping_mul(10);
                        } else {
                            (*tm).tm_year = (8i32.wrapping_sub((*tm).tm_year.wrapping_sub(1)) / 10)
                                .wrapping_neg()
                                .wrapping_mul(10);
                        }
                    }
                }
                /* case DTK_YEAR: */
                if entry <= 3 {
                    (*tm).tm_mon = 1;
                }
                /* case DTK_QUARTER: */
                if entry <= 4 {
                    (*tm).tm_mon = (3 * (((*tm).tm_mon.wrapping_sub(1)) / 3)).wrapping_add(1);
                }
                /* case DTK_MONTH: */
                if entry <= 5 {
                    (*tm).tm_mday = 1;
                }
                /* case DTK_DAY: */
                if entry <= 6 {
                    (*tm).tm_hour = 0;
                    redotz = true; /* for all cases >= DAY */
                }
                /* case DTK_HOUR: */
                if entry <= 7 {
                    (*tm).tm_min = 0;
                }
                /* case DTK_MINUTE: */
                if entry <= 8 {
                    (*tm).tm_sec = 0;
                }
                /* case DTK_SECOND: */
                fsec = 0;
            }
            DTK_MILLISEC => {
                fsec = (fsec / 1000) * 1000;
            }
            DTK_MICROSEC => {}

            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unit \"%s\" not supported for type %s",
                        lowunits,
                        format_type_be(TIMESTAMPTZOID as Oid)
                    )
                );
                /* result = 0; unreachable after ERROR */
            }
        }

        if redotz {
            tz = DetermineTimeZoneOffset(tm, tzp);
        }

        if tm2timestamp(tm, fsec, &raw mut tz, &raw mut result) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "unit \"%s\" not recognized for type %s",
                lowunits,
                format_type_be(TIMESTAMPTZOID as Oid)
            )
        );
        /* result = 0; unreachable after ERROR */
    }

    result
}

/*
 * timestamptz_trunc()
 * Truncate timestamptz to specified units in session timezone.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_trunc(fcinfo: FunctionCallInfo) -> Datum {
    let units: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);
    let result: TimestampTz;

    result = timestamptz_trunc_internal(units, timestamp, session_timezone);

    TimestampTzGetDatum(result)
}

/*
 * timestamptz_trunc_zone()
 * Truncate timestamptz to specified units in specified timezone.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_trunc_zone(fcinfo: FunctionCallInfo) -> Datum {
    let units: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);
    let zone: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let result: TimestampTz;
    let tzp: *mut pg_tz;

    /*
     * Look up the requested timezone.
     */
    tzp = lookup_timezone(zone);

    result = timestamptz_trunc_internal(units, timestamp, tzp);

    TimestampTzGetDatum(result)
}

/*
 * interval_trunc()
 * Extract specified field from interval.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_trunc(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(interval_trunc);
    let units: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let interval: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let result: *mut Interval;
    let type_: c_int;
    let mut val: c_int = 0;
    let lowunits: *mut c_char;
    let mut tt = MaybeUninit::<pg_itm>::uninit();
    let tm: *mut pg_itm = tt.as_mut_ptr();

    result = palloc_object::<Interval>();

    lowunits =
        downcase_truncate_identifier(VARDATA_ANY(units), VARSIZE_ANY_EXHDR(units) as c_int, false);

    type_ = DecodeUnits(0, lowunits, &raw mut val);

    if type_ == UNITS {
        if INTERVAL_NOT_FINITE(interval) {
            /*
             * Errors thrown here for invalid units should exactly match those
             * below, else there will be unexpected discrepancies between
             * finite- and infinite-input cases.
             */
            match val {
                DTK_MILLENNIUM | DTK_CENTURY | DTK_DECADE | DTK_YEAR | DTK_QUARTER | DTK_MONTH
                | DTK_DAY | DTK_HOUR | DTK_MINUTE | DTK_SECOND | DTK_MILLISEC | DTK_MICROSEC => {
                    memcpy(
                        result as *mut c_void,
                        interval as *const c_void,
                        size_of::<Interval>(),
                    );
                    return IntervalPGetDatum(result);
                }

                _ => {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "unit \"%s\" not supported for type %s",
                            lowunits,
                            format_type_be(INTERVALOID as Oid)
                        ),
                        if val == DTK_WEEK {
                            errdetail!("Months usually have fractional weeks.")
                        } else {
                            0
                        }
                    );
                    /* result = NULL; unreachable after ERROR */
                }
            }
        }

        interval2itm(*interval, tm);
        match val {
            DTK_MILLENNIUM | DTK_CENTURY | DTK_DECADE | DTK_YEAR | DTK_QUARTER | DTK_MONTH
            | DTK_DAY | DTK_HOUR | DTK_MINUTE | DTK_SECOND => {
                /*
                 * In the C these cases fall through, from DTK_MILLENNIUM
                 * down to DTK_SECOND (pg_fallthrough): the code of each case
                 * runs for its own unit and for every unit above it.
                 * "entry" numbers the case the C enters; the code of case n
                 * runs when entry <= n.
                 */
                let entry: c_int = match val {
                    DTK_MILLENNIUM => 0,
                    DTK_CENTURY => 1,
                    DTK_DECADE => 2,
                    DTK_YEAR => 3,
                    DTK_QUARTER => 4,
                    DTK_MONTH => 5,
                    DTK_DAY => 6,
                    DTK_HOUR => 7,
                    DTK_MINUTE => 8,
                    _ => 9, /* DTK_SECOND */
                };

                /* case DTK_MILLENNIUM: */
                if entry <= 0 {
                    /* caution: C division may have negative remainder */
                    (*tm).tm_year = ((*tm).tm_year / 1000).wrapping_mul(1000);
                }
                /* case DTK_CENTURY: */
                if entry <= 1 {
                    /* caution: C division may have negative remainder */
                    (*tm).tm_year = ((*tm).tm_year / 100).wrapping_mul(100);
                }
                /* case DTK_DECADE: */
                if entry <= 2 {
                    /* caution: C division may have negative remainder */
                    (*tm).tm_year = ((*tm).tm_year / 10).wrapping_mul(10);
                }
                /* case DTK_YEAR: */
                if entry <= 3 {
                    (*tm).tm_mon = 0;
                }
                /* case DTK_QUARTER: */
                if entry <= 4 {
                    (*tm).tm_mon = 3 * ((*tm).tm_mon / 3);
                }
                /* case DTK_MONTH: */
                if entry <= 5 {
                    (*tm).tm_mday = 0;
                }
                /* case DTK_DAY: */
                if entry <= 6 {
                    (*tm).tm_hour = 0;
                }
                /* case DTK_HOUR: */
                if entry <= 7 {
                    (*tm).tm_min = 0;
                }
                /* case DTK_MINUTE: */
                if entry <= 8 {
                    (*tm).tm_sec = 0;
                }
                /* case DTK_SECOND: */
                (*tm).tm_usec = 0;
            }
            DTK_MILLISEC => {
                (*tm).tm_usec = ((*tm).tm_usec / 1000) * 1000;
            }
            DTK_MICROSEC => {}

            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unit \"%s\" not supported for type %s",
                        lowunits,
                        format_type_be(INTERVALOID as Oid)
                    ),
                    if val == DTK_WEEK {
                        errdetail!("Months usually have fractional weeks.")
                    } else {
                        0
                    }
                );
            }
        }

        if itm2interval(tm, result) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("interval out of range")
            );
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "unit \"%s\" not recognized for type %s",
                lowunits,
                format_type_be(INTERVALOID as Oid)
            )
        );
    }

    IntervalPGetDatum(result)
}

/*
 * isoweek2j()
 *
 *	Return the Julian day which corresponds to the first day (Monday) of the given ISO 8601 year and week.
 *	Julian days are used to convert between ISO week dates and Gregorian dates.
 *
 *	XXX: This function has integer overflow hazards, but restructuring it to
 *	work with the soft-error handling that its callers do is likely more
 *	trouble than it's worth.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn isoweek2j(year: c_int, week: c_int) -> c_int {
    let day0: c_int;
    let day4: c_int;

    /* fourth day of current year */
    day4 = date2j(year, 1, 4);

    /* day0 == offset to first day of week (Monday) */
    day0 = j2day(day4.wrapping_sub(1));

    (week.wrapping_sub(1).wrapping_mul(7)).wrapping_add(day4.wrapping_sub(day0))
}

/*
 * isoweek2date()
 * Convert ISO week of year number to date.
 * The year field must be specified with the ISO year!
 * karel 2000/08/07
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn isoweek2date(
    woy: c_int,
    year: *mut c_int,
    mon: *mut c_int,
    mday: *mut c_int,
) {
    j2date(isoweek2j(*year, woy), year, mon, mday);
}

/*
 * isoweekdate2date()
 *
 *	Convert an ISO 8601 week date (ISO year, ISO week) into a Gregorian date.
 *	Gregorian day of week sent so weekday strings can be supplied.
 *	Populates year, mon, and mday with the correct Gregorian values.
 *	year must be passed in as the ISO year.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn isoweekdate2date(
    isoweek: c_int,
    wday: c_int,
    year: *mut c_int,
    mon: *mut c_int,
    mday: *mut c_int,
) {
    let mut jday: c_int;

    jday = isoweek2j(*year, isoweek);
    /* convert Gregorian week start (Sunday=1) to ISO week start (Monday=1) */
    if wday > 1 {
        jday = jday.wrapping_add(wday.wrapping_sub(2));
    } else {
        jday = jday.wrapping_add(6);
    }
    j2date(jday, year, mon, mday);
}

/*
 * date2isoweek()
 *
 *	Returns ISO week number of year.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date2isoweek(year: c_int, mon: c_int, mday: c_int) -> c_int {
    let mut day0: c_int;
    let mut day4: c_int;
    let dayn: c_int;
    let mut week: c_int;

    /* current day */
    dayn = date2j(year, mon, mday);

    /* fourth day of current year */
    day4 = date2j(year, 1, 4);

    /* day0 == offset to first day of week (Monday) */
    day0 = j2day(day4.wrapping_sub(1));

    /*
     * We need the first week containing a Thursday, otherwise this day falls
     * into the previous year for purposes of counting weeks
     */
    if dayn < day4.wrapping_sub(day0) {
        day4 = date2j(year.wrapping_sub(1), 1, 4);

        /* day0 == offset to first day of week (Monday) */
        day0 = j2day(day4.wrapping_sub(1));
    }

    week = (dayn.wrapping_sub(day4.wrapping_sub(day0)) / 7).wrapping_add(1);

    /*
     * Sometimes the last few days in a year will fall into the first week of
     * the next year, so check for this.
     */
    if week >= 52 {
        day4 = date2j(year.wrapping_add(1), 1, 4);

        /* day0 == offset to first day of week (Monday) */
        day0 = j2day(day4.wrapping_sub(1));

        if dayn >= day4.wrapping_sub(day0) {
            week = (dayn.wrapping_sub(day4.wrapping_sub(day0)) / 7).wrapping_add(1);
        }
    }

    week
}

/*
 * date2isoyear()
 *
 *	Returns ISO 8601 year number.
 *	Note: zero or negative results follow the year-zero-exists convention.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date2isoyear(mut year: c_int, mon: c_int, mday: c_int) -> c_int {
    let mut day0: c_int;
    let mut day4: c_int;
    let dayn: c_int;
    let week: c_int;

    /* current day */
    dayn = date2j(year, mon, mday);

    /* fourth day of current year */
    day4 = date2j(year, 1, 4);

    /* day0 == offset to first day of week (Monday) */
    day0 = j2day(day4.wrapping_sub(1));

    /*
     * We need the first week containing a Thursday, otherwise this day falls
     * into the previous year for purposes of counting weeks
     */
    if dayn < day4.wrapping_sub(day0) {
        day4 = date2j(year.wrapping_sub(1), 1, 4);

        /* day0 == offset to first day of week (Monday) */
        day0 = j2day(day4.wrapping_sub(1));

        year = year.wrapping_sub(1);
    }

    week = (dayn.wrapping_sub(day4.wrapping_sub(day0)) / 7).wrapping_add(1);

    /*
     * Sometimes the last few days in a year will fall into the first week of
     * the next year, so check for this.
     */
    if week >= 52 {
        day4 = date2j(year.wrapping_add(1), 1, 4);

        /* day0 == offset to first day of week (Monday) */
        day0 = j2day(day4.wrapping_sub(1));

        if dayn >= day4.wrapping_sub(day0) {
            year = year.wrapping_add(1);
        }
    }

    year
}

/*
 * date2isoyearday()
 *
 *	Returns the ISO 8601 day-of-year, given a Gregorian year, month and day.
 *	Possible return values are 1 through 371 (364 in non-leap years).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date2isoyearday(year: c_int, mon: c_int, mday: c_int) -> c_int {
    date2j(year, mon, mday)
        .wrapping_sub(isoweek2j(date2isoyear(year, mon, mday), 1))
        .wrapping_add(1)
}

/*
 * NonFiniteTimestampTzPart
 *
 *	Used by timestamp_part and timestamptz_part when extracting from infinite
 *	timestamp[tz].  Returns +/-Infinity if that is the appropriate result,
 *	otherwise returns zero (which should be taken as meaning to return NULL).
 *
 *	Errors thrown here for invalid units should exactly match those that
 *	would be thrown in the calling functions, else there will be unexpected
 *	discrepancies between finite- and infinite-input cases.
 */
unsafe fn NonFiniteTimestampTzPart(
    type_: c_int,
    unit: c_int,
    lowunits: *mut c_char,
    isNegative: bool,
    isTz: bool,
) -> float8 {
    pg_func!(NonFiniteTimestampTzPart);
    if (type_ != UNITS) && (type_ != RESERV) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "unit \"%s\" not recognized for type %s",
                lowunits,
                format_type_be(if isTz {
                    TIMESTAMPTZOID as Oid
                } else {
                    TIMESTAMPOID as Oid
                })
            )
        );
    }

    match unit {
        /* Oscillating units */
        DTK_MICROSEC | DTK_MILLISEC | DTK_SECOND | DTK_MINUTE | DTK_HOUR | DTK_DAY | DTK_MONTH
        | DTK_QUARTER | DTK_WEEK | DTK_DOW | DTK_ISODOW | DTK_DOY | DTK_TZ | DTK_TZ_MINUTE
        | DTK_TZ_HOUR => 0.0,

        /* Monotonically-increasing units */
        DTK_YEAR | DTK_DECADE | DTK_CENTURY | DTK_MILLENNIUM | DTK_JULIAN | DTK_ISOYEAR
        | DTK_EPOCH => {
            if isNegative {
                -get_float8_infinity()
            } else {
                get_float8_infinity()
            }
        }

        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "unit \"%s\" not supported for type %s",
                    lowunits,
                    format_type_be(if isTz {
                        TIMESTAMPTZOID as Oid
                    } else {
                        TIMESTAMPOID as Oid
                    })
                )
            );
            /* return 0.0; keep compiler quiet: unreachable after ERROR */
        }
    }
}

/*
 * timestamp_part() and extract_timestamp()
 * Extract specified field from timestamp.
 */
unsafe fn timestamp_part_common(fcinfo: FunctionCallInfo, retnumeric: bool) -> Datum {
    pg_func!(timestamp_part_common);
    let units: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let timestamp: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);
    let mut intresult: int64;
    let epoch: Timestamp;
    let mut type_: c_int;
    let mut val: c_int = 0;
    let lowunits: *mut c_char;
    let mut fsec: fsec_t = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();

    lowunits =
        downcase_truncate_identifier(VARDATA_ANY(units), VARSIZE_ANY_EXHDR(units) as c_int, false);

    type_ = DecodeUnits(0, lowunits, &raw mut val);
    if type_ == UNKNOWN_FIELD {
        type_ = DecodeSpecial(0, lowunits, &raw mut val);
    }

    if TIMESTAMP_NOT_FINITE(timestamp) {
        let r: f64 =
            NonFiniteTimestampTzPart(type_, val, lowunits, TIMESTAMP_IS_NOBEGIN(timestamp), false);

        if r != 0.0 {
            if retnumeric {
                if r < 0.0 {
                    return DirectFunctionCall3(
                        numeric_in,
                        CStringGetDatum(c"-Infinity".as_ptr()),
                        ObjectIdGetDatum(InvalidOid),
                        Int32GetDatum(-1),
                    );
                } else if r > 0.0 {
                    return DirectFunctionCall3(
                        numeric_in,
                        CStringGetDatum(c"Infinity".as_ptr()),
                        ObjectIdGetDatum(InvalidOid),
                        Int32GetDatum(-1),
                    );
                }
            } else {
                return Float8GetDatum(r);
            }
        } else {
            PG_RETURN_NULL!(fcinfo);
        }
    }

    if type_ == UNITS {
        if timestamp2tm(
            timestamp,
            null_mut(),
            tm,
            &raw mut fsec,
            null_mut(),
            null_mut(),
        ) != 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }

        match val {
            DTK_MICROSEC => {
                intresult = ((*tm).tm_sec as int64)
                    .wrapping_mul(1000000i64)
                    .wrapping_add(fsec as int64);
            }

            DTK_MILLISEC => {
                if retnumeric {
                    /*---
                     * tm->tm_sec * 1000 + fsec / 1000
                     * = (tm->tm_sec * 1'000'000 + fsec) / 1000
                     */
                    return NumericGetDatum(int64_div_fast_to_numeric(
                        ((*tm).tm_sec as int64)
                            .wrapping_mul(1000000i64)
                            .wrapping_add(fsec as int64),
                        3,
                    ));
                } else {
                    return Float8GetDatum((*tm).tm_sec as f64 * 1000.0 + fsec as f64 / 1000.0);
                }
            }

            DTK_SECOND => {
                if retnumeric {
                    /*---
                     * tm->tm_sec + fsec / 1'000'000
                     * = (tm->tm_sec * 1'000'000 + fsec) / 1'000'000
                     */
                    return NumericGetDatum(int64_div_fast_to_numeric(
                        ((*tm).tm_sec as int64)
                            .wrapping_mul(1000000i64)
                            .wrapping_add(fsec as int64),
                        6,
                    ));
                } else {
                    return Float8GetDatum((*tm).tm_sec as f64 + fsec as f64 / 1000000.0);
                }
            }

            DTK_MINUTE => {
                intresult = (*tm).tm_min as int64;
            }

            DTK_HOUR => {
                intresult = (*tm).tm_hour as int64;
            }

            DTK_DAY => {
                intresult = (*tm).tm_mday as int64;
            }

            DTK_MONTH => {
                intresult = (*tm).tm_mon as int64;
            }

            DTK_QUARTER => {
                intresult = ((*tm).tm_mon.wrapping_sub(1) / 3).wrapping_add(1) as int64;
            }

            DTK_WEEK => {
                intresult = date2isoweek((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday) as int64;
            }

            DTK_YEAR => {
                if (*tm).tm_year > 0 {
                    intresult = (*tm).tm_year as int64;
                } else {
                    /* there is no year 0, just 1 BC and 1 AD */
                    intresult = (*tm).tm_year.wrapping_sub(1) as int64;
                }
            }

            DTK_DECADE => {
                /*
                 * what is a decade wrt dates? let us assume that decade 199
                 * is 1990 thru 1999... decade 0 starts on year 1 BC, and -1
                 * is 11 BC thru 2 BC...
                 */
                if (*tm).tm_year >= 0 {
                    intresult = ((*tm).tm_year / 10) as int64;
                } else {
                    intresult = (8i32.wrapping_sub((*tm).tm_year.wrapping_sub(1)) / 10)
                        .wrapping_neg() as int64;
                }
            }

            DTK_CENTURY => {
                /* ----
                 * centuries AD, c>0: year in [ (c-1)* 100 + 1 : c*100 ]
                 * centuries BC, c<0: year in [ c*100 : (c+1) * 100 - 1]
                 * there is no number 0 century.
                 * ----
                 */
                if (*tm).tm_year > 0 {
                    intresult = ((*tm).tm_year.wrapping_add(99) / 100) as int64;
                } else {
                    /* caution: C division may have negative remainder */
                    intresult = (99i32.wrapping_sub((*tm).tm_year.wrapping_sub(1)) / 100)
                        .wrapping_neg() as int64;
                }
            }

            DTK_MILLENNIUM => {
                /* see comments above. */
                if (*tm).tm_year > 0 {
                    intresult = ((*tm).tm_year.wrapping_add(999) / 1000) as int64;
                } else {
                    intresult = (999i32.wrapping_sub((*tm).tm_year.wrapping_sub(1)) / 1000)
                        .wrapping_neg() as int64;
                }
            }

            DTK_JULIAN => {
                if retnumeric {
                    return NumericGetDatum(numeric_add_safe(
                        int64_to_numeric(
                            date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday) as int64
                        ),
                        numeric_div_safe(
                            int64_to_numeric(
                                ((((((*tm).tm_hour.wrapping_mul(MINS_PER_HOUR))
                                    .wrapping_add((*tm).tm_min))
                                .wrapping_mul(SECS_PER_MINUTE))
                                .wrapping_add((*tm).tm_sec)
                                    as int64)
                                    .wrapping_mul(1000000i64))
                                .wrapping_add(fsec as int64),
                            ),
                            int64_to_numeric((SECS_PER_DAY as int64).wrapping_mul(1000000i64)),
                            null_mut(),
                        ),
                        null_mut(),
                    ));
                } else {
                    return Float8GetDatum(
                        date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday) as f64
                            + ((((((*tm).tm_hour.wrapping_mul(MINS_PER_HOUR))
                                .wrapping_add((*tm).tm_min))
                            .wrapping_mul(SECS_PER_MINUTE))
                            .wrapping_add((*tm).tm_sec)) as f64
                                + (fsec as f64 / 1000000.0))
                                / SECS_PER_DAY as f64,
                    );
                }
            }

            DTK_ISOYEAR => {
                intresult = date2isoyear((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday) as int64;
                /* Adjust BC years */
                if intresult <= 0 {
                    intresult = intresult.wrapping_sub(1);
                }
            }

            /* DTK_DOW falls through to DTK_ISODOW: an or-pattern */
            DTK_DOW | DTK_ISODOW => {
                intresult = j2day(date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday)) as int64;
                if val == DTK_ISODOW && intresult == 0 {
                    intresult = 7;
                }
            }

            DTK_DOY => {
                intresult = date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday)
                    .wrapping_sub(date2j((*tm).tm_year, 1, 1))
                    .wrapping_add(1) as int64;
            }

            /* DTK_TZ, DTK_TZ_MINUTE, DTK_TZ_HOUR and default */
            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unit \"%s\" not supported for type %s",
                        lowunits,
                        format_type_be(TIMESTAMPOID as Oid)
                    )
                );
                /* intresult = 0; unreachable after ERROR */
            }
        }
    } else if type_ == RESERV {
        match val {
            DTK_EPOCH => {
                epoch = SetEpochTimestamp();
                /* (timestamp - epoch) / 1000000 */
                if retnumeric {
                    let mut result: Numeric;

                    if timestamp < PG_INT64_MAX.wrapping_add(epoch) {
                        result = int64_div_fast_to_numeric(timestamp.wrapping_sub(epoch), 6);
                    } else {
                        result = numeric_div_safe(
                            numeric_sub_safe(
                                int64_to_numeric(timestamp),
                                int64_to_numeric(epoch),
                                null_mut(),
                            ),
                            int64_to_numeric(1000000),
                            null_mut(),
                        );
                        result = DatumGetNumeric(DirectFunctionCall2(
                            numeric_round,
                            NumericGetDatum(result),
                            Int32GetDatum(6),
                        ));
                    }
                    return NumericGetDatum(result);
                } else {
                    let result: float8;

                    /* try to avoid precision loss in subtraction */
                    if timestamp < PG_INT64_MAX.wrapping_add(epoch) {
                        result = timestamp.wrapping_sub(epoch) as f64 / 1000000.0;
                    } else {
                        result = (timestamp as float8 - epoch as f64) / 1000000.0;
                    }
                    return Float8GetDatum(result);
                }
            }

            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unit \"%s\" not supported for type %s",
                        lowunits,
                        format_type_be(TIMESTAMPOID as Oid)
                    )
                );
                /* intresult = 0; unreachable after ERROR */
            }
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "unit \"%s\" not recognized for type %s",
                lowunits,
                format_type_be(TIMESTAMPOID as Oid)
            )
        );
        /* intresult = 0; unreachable after ERROR */
    }

    if retnumeric {
        NumericGetDatum(int64_to_numeric(intresult))
    } else {
        Float8GetDatum(intresult as f64)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_part(fcinfo: FunctionCallInfo) -> Datum {
    timestamp_part_common(fcinfo, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extract_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    timestamp_part_common(fcinfo, true)
}

/*
 * timestamptz_part() and extract_timestamptz()
 * Extract specified field from timestamp with time zone.
 */
unsafe fn timestamptz_part_common(fcinfo: FunctionCallInfo, retnumeric: bool) -> Datum {
    pg_func!(timestamptz_part_common);
    let units: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);
    let mut intresult: int64;
    let epoch: Timestamp;
    let mut tz: c_int = 0;
    let mut type_: c_int;
    let mut val: c_int = 0;
    let lowunits: *mut c_char;
    let mut fsec: fsec_t = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();

    lowunits =
        downcase_truncate_identifier(VARDATA_ANY(units), VARSIZE_ANY_EXHDR(units) as c_int, false);

    type_ = DecodeUnits(0, lowunits, &raw mut val);
    if type_ == UNKNOWN_FIELD {
        type_ = DecodeSpecial(0, lowunits, &raw mut val);
    }

    if TIMESTAMP_NOT_FINITE(timestamp) {
        let r: f64 =
            NonFiniteTimestampTzPart(type_, val, lowunits, TIMESTAMP_IS_NOBEGIN(timestamp), true);

        if r != 0.0 {
            if retnumeric {
                if r < 0.0 {
                    return DirectFunctionCall3(
                        numeric_in,
                        CStringGetDatum(c"-Infinity".as_ptr()),
                        ObjectIdGetDatum(InvalidOid),
                        Int32GetDatum(-1),
                    );
                } else if r > 0.0 {
                    return DirectFunctionCall3(
                        numeric_in,
                        CStringGetDatum(c"Infinity".as_ptr()),
                        ObjectIdGetDatum(InvalidOid),
                        Int32GetDatum(-1),
                    );
                }
            } else {
                return Float8GetDatum(r);
            }
        } else {
            PG_RETURN_NULL!(fcinfo);
        }
    }

    if type_ == UNITS {
        if timestamp2tm(
            timestamp,
            &raw mut tz,
            tm,
            &raw mut fsec,
            null_mut(),
            null_mut(),
        ) != 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }

        match val {
            DTK_TZ => {
                intresult = tz.wrapping_neg() as int64;
            }

            DTK_TZ_MINUTE => {
                intresult = ((tz.wrapping_neg() / SECS_PER_MINUTE) % MINS_PER_HOUR) as int64;
            }

            DTK_TZ_HOUR => {
                intresult = (tz.wrapping_neg() / SECS_PER_HOUR) as int64;
            }

            DTK_MICROSEC => {
                intresult = ((*tm).tm_sec as int64)
                    .wrapping_mul(1000000i64)
                    .wrapping_add(fsec as int64);
            }

            DTK_MILLISEC => {
                if retnumeric {
                    /*---
                     * tm->tm_sec * 1000 + fsec / 1000
                     * = (tm->tm_sec * 1'000'000 + fsec) / 1000
                     */
                    return NumericGetDatum(int64_div_fast_to_numeric(
                        ((*tm).tm_sec as int64)
                            .wrapping_mul(1000000i64)
                            .wrapping_add(fsec as int64),
                        3,
                    ));
                } else {
                    return Float8GetDatum((*tm).tm_sec as f64 * 1000.0 + fsec as f64 / 1000.0);
                }
            }

            DTK_SECOND => {
                if retnumeric {
                    /*---
                     * tm->tm_sec + fsec / 1'000'000
                     * = (tm->tm_sec * 1'000'000 + fsec) / 1'000'000
                     */
                    return NumericGetDatum(int64_div_fast_to_numeric(
                        ((*tm).tm_sec as int64)
                            .wrapping_mul(1000000i64)
                            .wrapping_add(fsec as int64),
                        6,
                    ));
                } else {
                    return Float8GetDatum((*tm).tm_sec as f64 + fsec as f64 / 1000000.0);
                }
            }

            DTK_MINUTE => {
                intresult = (*tm).tm_min as int64;
            }

            DTK_HOUR => {
                intresult = (*tm).tm_hour as int64;
            }

            DTK_DAY => {
                intresult = (*tm).tm_mday as int64;
            }

            DTK_MONTH => {
                intresult = (*tm).tm_mon as int64;
            }

            DTK_QUARTER => {
                intresult = ((*tm).tm_mon.wrapping_sub(1) / 3).wrapping_add(1) as int64;
            }

            DTK_WEEK => {
                intresult = date2isoweek((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday) as int64;
            }

            DTK_YEAR => {
                if (*tm).tm_year > 0 {
                    intresult = (*tm).tm_year as int64;
                } else {
                    /* there is no year 0, just 1 BC and 1 AD */
                    intresult = (*tm).tm_year.wrapping_sub(1) as int64;
                }
            }

            DTK_DECADE => {
                /* see comments in timestamp_part */
                if (*tm).tm_year > 0 {
                    intresult = ((*tm).tm_year / 10) as int64;
                } else {
                    intresult = (8i32.wrapping_sub((*tm).tm_year.wrapping_sub(1)) / 10)
                        .wrapping_neg() as int64;
                }
            }

            DTK_CENTURY => {
                /* see comments in timestamp_part */
                if (*tm).tm_year > 0 {
                    intresult = ((*tm).tm_year.wrapping_add(99) / 100) as int64;
                } else {
                    intresult = (99i32.wrapping_sub((*tm).tm_year.wrapping_sub(1)) / 100)
                        .wrapping_neg() as int64;
                }
            }

            DTK_MILLENNIUM => {
                /* see comments in timestamp_part */
                if (*tm).tm_year > 0 {
                    intresult = ((*tm).tm_year.wrapping_add(999) / 1000) as int64;
                } else {
                    intresult = (999i32.wrapping_sub((*tm).tm_year.wrapping_sub(1)) / 1000)
                        .wrapping_neg() as int64;
                }
            }

            DTK_JULIAN => {
                if retnumeric {
                    return NumericGetDatum(numeric_add_safe(
                        int64_to_numeric(
                            date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday) as int64
                        ),
                        numeric_div_safe(
                            int64_to_numeric(
                                ((((((*tm).tm_hour.wrapping_mul(MINS_PER_HOUR))
                                    .wrapping_add((*tm).tm_min))
                                .wrapping_mul(SECS_PER_MINUTE))
                                .wrapping_add((*tm).tm_sec)
                                    as int64)
                                    .wrapping_mul(1000000i64))
                                .wrapping_add(fsec as int64),
                            ),
                            int64_to_numeric((SECS_PER_DAY as int64).wrapping_mul(1000000i64)),
                            null_mut(),
                        ),
                        null_mut(),
                    ));
                } else {
                    return Float8GetDatum(
                        date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday) as f64
                            + ((((((*tm).tm_hour.wrapping_mul(MINS_PER_HOUR))
                                .wrapping_add((*tm).tm_min))
                            .wrapping_mul(SECS_PER_MINUTE))
                            .wrapping_add((*tm).tm_sec)) as f64
                                + (fsec as f64 / 1000000.0))
                                / SECS_PER_DAY as f64,
                    );
                }
            }

            DTK_ISOYEAR => {
                intresult = date2isoyear((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday) as int64;
                /* Adjust BC years */
                if intresult <= 0 {
                    intresult = intresult.wrapping_sub(1);
                }
            }

            /* DTK_DOW falls through to DTK_ISODOW: an or-pattern */
            DTK_DOW | DTK_ISODOW => {
                intresult = j2day(date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday)) as int64;
                if val == DTK_ISODOW && intresult == 0 {
                    intresult = 7;
                }
            }

            DTK_DOY => {
                intresult = date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday)
                    .wrapping_sub(date2j((*tm).tm_year, 1, 1))
                    .wrapping_add(1) as int64;
            }

            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unit \"%s\" not supported for type %s",
                        lowunits,
                        format_type_be(TIMESTAMPTZOID as Oid)
                    )
                );
                /* intresult = 0; unreachable after ERROR */
            }
        }
    } else if type_ == RESERV {
        match val {
            DTK_EPOCH => {
                epoch = SetEpochTimestamp();
                /* (timestamp - epoch) / 1000000 */
                if retnumeric {
                    let mut result: Numeric;

                    if timestamp < PG_INT64_MAX.wrapping_add(epoch) {
                        result = int64_div_fast_to_numeric(timestamp.wrapping_sub(epoch), 6);
                    } else {
                        result = numeric_div_safe(
                            numeric_sub_safe(
                                int64_to_numeric(timestamp),
                                int64_to_numeric(epoch),
                                null_mut(),
                            ),
                            int64_to_numeric(1000000),
                            null_mut(),
                        );
                        result = DatumGetNumeric(DirectFunctionCall2(
                            numeric_round,
                            NumericGetDatum(result),
                            Int32GetDatum(6),
                        ));
                    }
                    return NumericGetDatum(result);
                } else {
                    let result: float8;

                    /* try to avoid precision loss in subtraction */
                    if timestamp < PG_INT64_MAX.wrapping_add(epoch) {
                        result = timestamp.wrapping_sub(epoch) as f64 / 1000000.0;
                    } else {
                        result = (timestamp as float8 - epoch as f64) / 1000000.0;
                    }
                    return Float8GetDatum(result);
                }
            }

            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unit \"%s\" not supported for type %s",
                        lowunits,
                        format_type_be(TIMESTAMPTZOID as Oid)
                    )
                );
                /* intresult = 0; unreachable after ERROR */
            }
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "unit \"%s\" not recognized for type %s",
                lowunits,
                format_type_be(TIMESTAMPTZOID as Oid)
            )
        );

        /* intresult = 0; unreachable after ERROR */
    }

    if retnumeric {
        NumericGetDatum(int64_to_numeric(intresult))
    } else {
        Float8GetDatum(intresult as f64)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_part(fcinfo: FunctionCallInfo) -> Datum {
    timestamptz_part_common(fcinfo, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extract_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    timestamptz_part_common(fcinfo, true)
}

/*
 * NonFiniteIntervalPart
 *
 *	Used by interval_part when extracting from infinite interval.  Returns
 *	+/-Infinity if that is the appropriate result, otherwise returns zero
 *	(which should be taken as meaning to return NULL).
 *
 *	Errors thrown here for invalid units should exactly match those that
 *	would be thrown in the calling functions, else there will be unexpected
 *	discrepancies between finite- and infinite-input cases.
 */
unsafe fn NonFiniteIntervalPart(
    type_: c_int,
    unit: c_int,
    lowunits: *mut c_char,
    isNegative: bool,
) -> float8 {
    pg_func!(NonFiniteIntervalPart);
    if (type_ != UNITS) && (type_ != RESERV) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "unit \"%s\" not recognized for type %s",
                lowunits,
                format_type_be(INTERVALOID as Oid)
            )
        );
    }

    match unit {
        /* Oscillating units */
        DTK_MICROSEC | DTK_MILLISEC | DTK_SECOND | DTK_MINUTE | DTK_WEEK | DTK_MONTH
        | DTK_QUARTER => 0.0,

        /* Monotonically-increasing units */
        DTK_HOUR | DTK_DAY | DTK_YEAR | DTK_DECADE | DTK_CENTURY | DTK_MILLENNIUM | DTK_EPOCH => {
            if isNegative {
                -get_float8_infinity()
            } else {
                get_float8_infinity()
            }
        }

        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "unit \"%s\" not supported for type %s",
                    lowunits,
                    format_type_be(INTERVALOID as Oid)
                )
            );
            /* return 0.0; keep compiler quiet: unreachable after ERROR */
        }
    }
}

/*
 * interval_part() and extract_interval()
 * Extract specified field from interval.
 */
unsafe fn interval_part_common(fcinfo: FunctionCallInfo, retnumeric: bool) -> Datum {
    pg_func!(interval_part_common);
    let units: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let interval: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let intresult: int64;
    let mut type_: c_int;
    let mut val: c_int = 0;
    let lowunits: *mut c_char;
    let mut tt = MaybeUninit::<pg_itm>::uninit();
    let tm: *mut pg_itm = tt.as_mut_ptr();

    lowunits =
        downcase_truncate_identifier(VARDATA_ANY(units), VARSIZE_ANY_EXHDR(units) as c_int, false);

    type_ = DecodeUnits(0, lowunits, &raw mut val);
    if type_ == UNKNOWN_FIELD {
        type_ = DecodeSpecial(0, lowunits, &raw mut val);
    }

    if INTERVAL_NOT_FINITE(interval) {
        let r: f64 = NonFiniteIntervalPart(type_, val, lowunits, INTERVAL_IS_NOBEGIN(interval));

        if r != 0.0 {
            if retnumeric {
                if r < 0.0 {
                    return DirectFunctionCall3(
                        numeric_in,
                        CStringGetDatum(c"-Infinity".as_ptr()),
                        ObjectIdGetDatum(InvalidOid),
                        Int32GetDatum(-1),
                    );
                } else if r > 0.0 {
                    return DirectFunctionCall3(
                        numeric_in,
                        CStringGetDatum(c"Infinity".as_ptr()),
                        ObjectIdGetDatum(InvalidOid),
                        Int32GetDatum(-1),
                    );
                }
            } else {
                return Float8GetDatum(r);
            }
        } else {
            PG_RETURN_NULL!(fcinfo);
        }
    }

    if type_ == UNITS {
        interval2itm(*interval, tm);
        match val {
            DTK_MICROSEC => {
                intresult = ((*tm).tm_sec as int64)
                    .wrapping_mul(1000000i64)
                    .wrapping_add((*tm).tm_usec as int64);
            }

            DTK_MILLISEC => {
                if retnumeric {
                    /*---
                     * tm->tm_sec * 1000 + fsec / 1000
                     * = (tm->tm_sec * 1'000'000 + fsec) / 1000
                     */
                    return NumericGetDatum(int64_div_fast_to_numeric(
                        ((*tm).tm_sec as int64)
                            .wrapping_mul(1000000i64)
                            .wrapping_add((*tm).tm_usec as int64),
                        3,
                    ));
                } else {
                    return Float8GetDatum(
                        (*tm).tm_sec as f64 * 1000.0 + (*tm).tm_usec as f64 / 1000.0,
                    );
                }
            }

            DTK_SECOND => {
                if retnumeric {
                    /*---
                     * tm->tm_sec + fsec / 1'000'000
                     * = (tm->tm_sec * 1'000'000 + fsec) / 1'000'000
                     */
                    return NumericGetDatum(int64_div_fast_to_numeric(
                        ((*tm).tm_sec as int64)
                            .wrapping_mul(1000000i64)
                            .wrapping_add((*tm).tm_usec as int64),
                        6,
                    ));
                } else {
                    return Float8GetDatum((*tm).tm_sec as f64 + (*tm).tm_usec as f64 / 1000000.0);
                }
            }

            DTK_MINUTE => {
                intresult = (*tm).tm_min as int64;
            }

            DTK_HOUR => {
                intresult = (*tm).tm_hour;
            }

            DTK_DAY => {
                intresult = (*tm).tm_mday as int64;
            }

            DTK_WEEK => {
                intresult = ((*tm).tm_mday / 7) as int64;
            }

            DTK_MONTH => {
                intresult = (*tm).tm_mon as int64;
            }

            DTK_QUARTER => {
                /*
                 * We want to maintain the rule that a field extracted from a
                 * negative interval is the negative of the field's value for
                 * the sign-reversed interval.  The broken-down tm_year and
                 * tm_mon aren't very helpful for that, so work from
                 * interval->month.
                 */
                if (*interval).month >= 0 {
                    intresult = (((*tm).tm_mon / 3) + 1) as int64;
                } else {
                    intresult = ((((*interval).month.wrapping_neg() % MONTHS_PER_YEAR) / 3) + 1)
                        .wrapping_neg() as int64;
                }
            }

            DTK_YEAR => {
                intresult = (*tm).tm_year as int64;
            }

            DTK_DECADE => {
                /* caution: C division may have negative remainder */
                intresult = ((*tm).tm_year / 10) as int64;
            }

            DTK_CENTURY => {
                /* caution: C division may have negative remainder */
                intresult = ((*tm).tm_year / 100) as int64;
            }

            DTK_MILLENNIUM => {
                /* caution: C division may have negative remainder */
                intresult = ((*tm).tm_year / 1000) as int64;
            }

            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unit \"%s\" not supported for type %s",
                        lowunits,
                        format_type_be(INTERVALOID as Oid)
                    )
                );
                /* intresult = 0; unreachable after ERROR */
            }
        }
    } else if type_ == RESERV && val == DTK_EPOCH {
        if retnumeric {
            let result: Numeric;
            let secs_from_day_month: int64;
            let mut val: int64 = 0;

            /*
             * To do this calculation in integer arithmetic even though
             * DAYS_PER_YEAR is fractional, multiply everything by 4 and then
             * divide by 4 again at the end.  This relies on DAYS_PER_YEAR
             * being a multiple of 0.25 and on SECS_PER_DAY being a multiple
             * of 4.
             */
            /* (int64) (4 * DAYS_PER_YEAR) is 1461: 4 * 365.25 is exact */
            secs_from_day_month = (((4.0 * DAYS_PER_YEAR) as int64)
                .wrapping_mul(((*interval).month / MONTHS_PER_YEAR) as int64)
                .wrapping_add(
                    ((4 * DAYS_PER_MONTH) as int64)
                        .wrapping_mul(((*interval).month % MONTHS_PER_YEAR) as int64),
                )
                .wrapping_add(4i64.wrapping_mul((*interval).day as int64)))
            .wrapping_mul((SECS_PER_DAY / 4) as int64);

            /*---
             * result = secs_from_day_month + interval->time / 1'000'000
             * = (secs_from_day_month * 1'000'000 + interval->time) / 1'000'000
             */

            /*
             * Try the computation inside int64; if it overflows, do it in
             * numeric (slower).  This overflow happens around 10^9 days, so
             * not common in practice.
             */
            if !pg_mul_s64_overflow(secs_from_day_month, 1000000, &raw mut val)
                && !pg_add_s64_overflow(val, (*interval).time, &raw mut val)
            {
                result = int64_div_fast_to_numeric(val, 6);
            } else {
                result = numeric_add_safe(
                    int64_div_fast_to_numeric((*interval).time, 6),
                    int64_to_numeric(secs_from_day_month),
                    null_mut(),
                );
            }

            return NumericGetDatum(result);
        } else {
            let mut result: float8;

            result = (*interval).time as f64 / 1000000.0;
            result += (DAYS_PER_YEAR * SECS_PER_DAY as f64)
                * ((*interval).month / MONTHS_PER_YEAR) as f64;
            result += (DAYS_PER_MONTH as f64 * SECS_PER_DAY as f64)
                * ((*interval).month % MONTHS_PER_YEAR) as f64;
            result += (SECS_PER_DAY as f64) * (*interval).day as f64;

            return Float8GetDatum(result);
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "unit \"%s\" not recognized for type %s",
                lowunits,
                format_type_be(INTERVALOID as Oid)
            )
        );
        /* intresult = 0; unreachable after ERROR */
    }

    if retnumeric {
        NumericGetDatum(int64_to_numeric(intresult))
    } else {
        Float8GetDatum(intresult as f64)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_part(fcinfo: FunctionCallInfo) -> Datum {
    interval_part_common(fcinfo, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extract_interval(fcinfo: FunctionCallInfo) -> Datum {
    interval_part_common(fcinfo, true)
}

/*
 * timestamp_zone()
 *	Encode timestamp type with specified time zone.
 *	This function is just timestamp2timestamptz() except instead of
 *	shifting to the global timezone, we shift to the specified timezone.
 *	This is different from the other AT TIME ZONE cases because instead
 *	of shifting _to_ a new time zone, it sets the time to _be_ the
 *	specified timezone.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_zone(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamp_zone);
    let zone: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let timestamp: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);
    let mut result: TimestampTz = 0;
    let mut tz: c_int;
    let mut tzname: [c_char; (TZ_STRLEN_MAX + 1) as usize] = [0; (TZ_STRLEN_MAX + 1) as usize];
    let type_: c_int;
    let mut val: c_int = 0;
    let mut tzp: *mut pg_tz = null_mut();
    let mut tm = MaybeUninit::<pg_tm>::uninit();
    let mut fsec: fsec_t = 0;

    if TIMESTAMP_NOT_FINITE(timestamp) {
        return TimestampTzGetDatum(timestamp);
    }

    /*
     * Look up the requested timezone.
     */
    text_to_cstring_buffer(
        zone,
        tzname.as_mut_ptr(),
        size_of::<[c_char; (TZ_STRLEN_MAX + 1) as usize]>(),
    );

    type_ = DecodeTimezoneName(tzname.as_ptr(), &raw mut val, &raw mut tzp);

    if type_ == TZNAME_FIXED_OFFSET {
        /* fixed-offset abbreviation */
        tz = val;
        result = dt2local(timestamp, tz);
    } else if type_ == TZNAME_DYNTZ {
        /* dynamic-offset abbreviation, resolve using specified time */
        if timestamp2tm(
            timestamp,
            null_mut(),
            tm.as_mut_ptr(),
            &raw mut fsec,
            null_mut(),
            tzp,
        ) != 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }
        tz = DetermineTimeZoneAbbrevOffset(tm.as_mut_ptr(), tzname.as_ptr(), tzp).wrapping_neg();
        result = dt2local(timestamp, tz);
    } else {
        /* full zone name, rotate to that zone */
        if timestamp2tm(
            timestamp,
            null_mut(),
            tm.as_mut_ptr(),
            &raw mut fsec,
            null_mut(),
            tzp,
        ) != 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }
        tz = DetermineTimeZoneOffset(tm.as_mut_ptr(), tzp);
        if tm2timestamp(tm.as_mut_ptr(), fsec, &raw mut tz, &raw mut result) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }
    }

    if !IS_VALID_TIMESTAMP(result) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    TimestampTzGetDatum(result)
}

/*
 * timestamp_izone()
 * Encode timestamp type with specified time interval as time zone.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_izone(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamp_izone);
    let zone: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let timestamp: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);
    let result: TimestampTz;
    let tz: c_int;

    if TIMESTAMP_NOT_FINITE(timestamp) {
        return TimestampTzGetDatum(timestamp);
    }

    if INTERVAL_NOT_FINITE(zone) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "interval time zone \"%s\" must be finite",
                DatumGetCString(DirectFunctionCall1(interval_out, PointerGetDatum(zone)))
            )
        );
    }

    if (*zone).month != 0 || (*zone).day != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "interval time zone \"%s\" must not include months or days",
                DatumGetCString(DirectFunctionCall1(interval_out, PointerGetDatum(zone)))
            )
        );
    }

    /* int64 quotient truncated to int on assignment, as in the C */
    tz = ((*zone).time / USECS_PER_SEC) as c_int;

    result = dt2local(timestamp, tz);

    if !IS_VALID_TIMESTAMP(result) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    TimestampTzGetDatum(result)
} /* timestamp_izone() */

/*
 * TimestampTimestampTzRequiresRewrite()
 *
 * Returns false if the TimeZone GUC setting causes timestamp_timestamptz and
 * timestamptz_timestamp to be no-ops, where the return value has the same
 * bits as the argument.  Since project convention is to assume a GUC changes
 * no more often than STABLE functions change, the answer is valid that long.
 */
#[allow(clippy::needless_bool)] /* the if is the C's */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TimestampTimestampTzRequiresRewrite() -> bool {
    let mut offset: c_long = 0;

    if pg_get_timezone_offset(session_timezone, &raw mut offset) && offset == 0 {
        return false;
    }
    true
}

/*
 * timestamp_timestamptz()
 * Convert local timestamp to timestamp at GMT
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let timestamp: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let result: TimestampTz;

    result = timestamp2timestamptz_safe(timestamp, (*fcinfo).context);
    if SOFT_ERROR_OCCURRED((*fcinfo).context) {
        PG_RETURN_NULL!(fcinfo);
    }

    TimestampTzGetDatum(result)
}

/*
 * Convert timestamp to timestamp with time zone.
 *
 * If the timestamp is finite but out of the valid range for timestamptz,
 * error handling proceeds based on escontext.
 *
 * If escontext is NULL, we throw an out-of-range error (hard error).
 * If escontext is not NULL, we return NOBEGIN or NOEND for lower bound or
 * upper bound overflow, respectively, and record a soft error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp2timestamptz_safe(
    timestamp: Timestamp,
    escontext: *mut Node,
) -> TimestampTz {
    pg_func!(timestamp2timestamptz_safe);
    let mut result: TimestampTz = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut fsec: fsec_t = 0;
    let tz: c_int;

    if TIMESTAMP_NOT_FINITE(timestamp) {
        return timestamp;
    }

    /* timestamp2tm should not fail on valid timestamps, but cope */
    if timestamp2tm(
        timestamp,
        null_mut(),
        tm,
        &raw mut fsec,
        null_mut(),
        null_mut(),
    ) == 0
    {
        tz = DetermineTimeZoneOffset(tm, session_timezone);

        result = dt2local(timestamp, tz.wrapping_neg());

        if IS_VALID_TIMESTAMP(result) {
            return result;
        }
    }

    if timestamp < 0 {
        TIMESTAMP_NOBEGIN(&raw mut result);
    } else {
        TIMESTAMP_NOEND(&raw mut result);
    }

    ereturn!(
        escontext,
        result,
        errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
        errmsg!("timestamp out of range")
    );
}

/*
 * Promote timestamp to timestamptz, throwing error for overflow.
 */
unsafe fn timestamp2timestamptz(timestamp: Timestamp) -> TimestampTz {
    timestamp2timestamptz_safe(timestamp, null_mut())
}

/*
 * timestamptz_timestamp()
 * Convert timestamp at GMT to local timestamp
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let result: Timestamp;

    result = timestamptz2timestamp_safe(timestamp, (*fcinfo).context);
    if SOFT_ERROR_OCCURRED((*fcinfo).context) {
        PG_RETURN_NULL!(fcinfo);
    }

    TimestampGetDatum(result)
}

/*
 * Convert timestamptz to timestamp, throwing error for overflow.
 */
unsafe fn timestamptz2timestamp(timestamp: TimestampTz) -> Timestamp {
    timestamptz2timestamp_safe(timestamp, null_mut())
}

/*
 * Convert timestamp with time zone to timestamp.
 *
 * If the timestamptz is finite but out of the valid range for timestamp,
 * error handling proceeds based on escontext.
 *
 * If escontext is NULL, we throw an out-of-range error (hard error).
 * If escontext is not NULL, we return NOBEGIN or NOEND for lower bound or
 * upper bound overflow, respectively, and record a soft error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz2timestamp_safe(
    timestamp: TimestampTz,
    escontext: *mut Node,
) -> Timestamp {
    pg_func!(timestamptz2timestamp_safe);
    let mut result: Timestamp = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut fsec: fsec_t = 0;
    let mut tz: c_int = 0;

    if TIMESTAMP_NOT_FINITE(timestamp) {
        result = timestamp;
    } else {
        if timestamp2tm(
            timestamp,
            &raw mut tz,
            tm,
            &raw mut fsec,
            null_mut(),
            null_mut(),
        ) != 0
        {
            if timestamp < 0 {
                TIMESTAMP_NOBEGIN(&raw mut result);
            } else {
                TIMESTAMP_NOEND(&raw mut result);
            }

            ereturn!(
                escontext,
                result,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }
        if tm2timestamp(tm, fsec, null_mut(), &raw mut result) != 0 {
            if timestamp < 0 {
                TIMESTAMP_NOBEGIN(&raw mut result);
            } else {
                TIMESTAMP_NOEND(&raw mut result);
            }

            ereturn!(
                escontext,
                result,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }
    }
    result
}

/*
 * timestamptz_zone()
 * Evaluate timestamp with time zone type at the specified time zone.
 * Returns a timestamp without time zone.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_zone(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamptz_zone);
    let zone: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);
    let mut result: Timestamp = 0;
    let mut tz: c_int = 0;
    let mut tzname: [c_char; (TZ_STRLEN_MAX + 1) as usize] = [0; (TZ_STRLEN_MAX + 1) as usize];
    let type_: c_int;
    let mut val: c_int = 0;
    let mut tzp: *mut pg_tz = null_mut();

    if TIMESTAMP_NOT_FINITE(timestamp) {
        return TimestampGetDatum(timestamp);
    }

    /*
     * Look up the requested timezone.
     */
    text_to_cstring_buffer(
        zone,
        tzname.as_mut_ptr(),
        size_of::<[c_char; (TZ_STRLEN_MAX + 1) as usize]>(),
    );

    type_ = DecodeTimezoneName(tzname.as_ptr(), &raw mut val, &raw mut tzp);

    if type_ == TZNAME_FIXED_OFFSET {
        /* fixed-offset abbreviation */
        tz = val.wrapping_neg();
        result = dt2local(timestamp, tz);
    } else if type_ == TZNAME_DYNTZ {
        /* dynamic-offset abbreviation, resolve using specified time */
        let mut isdst: c_int = 0;

        tz = DetermineTimeZoneAbbrevOffsetTS(timestamp, tzname.as_ptr(), tzp, &raw mut isdst);
        result = dt2local(timestamp, tz);
    } else {
        /* full zone name, rotate from that zone */
        let mut tm = MaybeUninit::<pg_tm>::uninit();
        let mut fsec: fsec_t = 0;

        if timestamp2tm(
            timestamp,
            &raw mut tz,
            tm.as_mut_ptr(),
            &raw mut fsec,
            null_mut(),
            tzp,
        ) != 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }
        if tm2timestamp(tm.as_mut_ptr(), fsec, null_mut(), &raw mut result) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }
    }

    if !IS_VALID_TIMESTAMP(result) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    TimestampGetDatum(result)
}

/*
 * timestamptz_izone()
 * Encode timestamp with time zone type with specified time interval as time zone.
 * Returns a timestamp without time zone.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_izone(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamptz_izone);
    let zone: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);
    let result: Timestamp;
    let tz: c_int;

    if TIMESTAMP_NOT_FINITE(timestamp) {
        return TimestampGetDatum(timestamp);
    }

    if INTERVAL_NOT_FINITE(zone) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "interval time zone \"%s\" must be finite",
                DatumGetCString(DirectFunctionCall1(interval_out, PointerGetDatum(zone)))
            )
        );
    }

    if (*zone).month != 0 || (*zone).day != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "interval time zone \"%s\" must not include months or days",
                DatumGetCString(DirectFunctionCall1(interval_out, PointerGetDatum(zone)))
            )
        );
    }

    /* negated in int64, then truncated to int on assignment, as in the C */
    tz = ((*zone).time / USECS_PER_SEC).wrapping_neg() as c_int;

    result = dt2local(timestamp, tz);

    if !IS_VALID_TIMESTAMP(result) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    TimestampGetDatum(result)
}

/*
 * generate_series_timestamp()
 * Generate the set of timestamps from start to finish by step
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_series_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(generate_series_timestamp);
    let mut funcctx: *mut FuncCallContext;
    let mut fctx: *mut generate_series_timestamp_fctx;
    let result: Timestamp;

    /* stuff done only on the first call of the function */
    if SRF_IS_FIRSTCALL(fcinfo) {
        let start: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
        let finish: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);
        let step: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 2);
        let oldcontext: MemoryContext;

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /*
         * switch to memory context appropriate for multiple function calls
         */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /* allocate memory for user context */
        fctx = palloc_object::<generate_series_timestamp_fctx>();

        /*
         * Use fctx to keep state from call to call. Seed current with the
         * original start value
         */
        (*fctx).current = start;
        (*fctx).finish = finish;
        (*fctx).step = *step;

        /* Determine sign of the interval */
        (*fctx).step_sign = interval_sign(&raw const (*fctx).step);

        if (*fctx).step_sign == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("step size cannot equal zero")
            );
        }

        if INTERVAL_NOT_FINITE(&raw const (*fctx).step) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("step size cannot be infinite")
            );
        }

        (*funcctx).user_fctx = fctx as *mut c_void;
        MemoryContextSwitchTo(oldcontext);
    }

    /* stuff done on every call of the function */
    funcctx = SRF_PERCALL_SETUP(fcinfo);

    /*
     * get the saved state and use current as the result for this iteration
     */
    fctx = (*funcctx).user_fctx as *mut generate_series_timestamp_fctx;
    result = (*fctx).current;

    if if (*fctx).step_sign > 0 {
        timestamp_cmp_internal(result, (*fctx).finish) <= 0
    } else {
        timestamp_cmp_internal(result, (*fctx).finish) >= 0
    } {
        /* increment current in preparation for next iteration */
        (*fctx).current = DatumGetTimestamp(DirectFunctionCall2(
            timestamp_pl_interval,
            TimestampGetDatum((*fctx).current),
            PointerGetDatum(&raw const (*fctx).step),
        ));

        /* do when there is more left to send */
        SRF_RETURN_NEXT!(fcinfo, funcctx, TimestampGetDatum(result));
    } else {
        /* do when there is no more left */
        SRF_RETURN_DONE!(fcinfo, funcctx);
    }
}

/*
 * generate_series_timestamptz()
 * Generate the set of timestamps from start to finish by step,
 * doing arithmetic in the specified or session timezone.
 */
unsafe fn generate_series_timestamptz_internal(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(generate_series_timestamptz_internal);
    let mut funcctx: *mut FuncCallContext;
    let mut fctx: *mut generate_series_timestamptz_fctx;
    let result: TimestampTz;

    /* stuff done only on the first call of the function */
    if SRF_IS_FIRSTCALL(fcinfo) {
        let start: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
        let finish: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);
        let step: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 2);
        let zone: *mut text = if PG_NARGS(fcinfo) == 4 {
            PG_GETARG_TEXT_PP(fcinfo, 3)
        } else {
            null_mut()
        };
        let oldcontext: MemoryContext;

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /*
         * switch to memory context appropriate for multiple function calls
         */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /* allocate memory for user context */
        fctx = palloc_object::<generate_series_timestamptz_fctx>();

        /*
         * Use fctx to keep state from call to call. Seed current with the
         * original start value
         */
        (*fctx).current = start;
        (*fctx).finish = finish;
        (*fctx).step = *step;
        (*fctx).attimezone = if !zone.is_null() {
            lookup_timezone(zone)
        } else {
            session_timezone
        };

        /* Determine sign of the interval */
        (*fctx).step_sign = interval_sign(&raw const (*fctx).step);

        if (*fctx).step_sign == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("step size cannot equal zero")
            );
        }

        if INTERVAL_NOT_FINITE(&raw const (*fctx).step) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("step size cannot be infinite")
            );
        }

        (*funcctx).user_fctx = fctx as *mut c_void;
        MemoryContextSwitchTo(oldcontext);
    }

    /* stuff done on every call of the function */
    funcctx = SRF_PERCALL_SETUP(fcinfo);

    /*
     * get the saved state and use current as the result for this iteration
     */
    fctx = (*funcctx).user_fctx as *mut generate_series_timestamptz_fctx;
    result = (*fctx).current;

    if if (*fctx).step_sign > 0 {
        timestamp_cmp_internal(result, (*fctx).finish) <= 0
    } else {
        timestamp_cmp_internal(result, (*fctx).finish) >= 0
    } {
        /* increment current in preparation for next iteration */
        (*fctx).current = timestamptz_pl_interval_internal(
            (*fctx).current,
            &raw mut (*fctx).step,
            (*fctx).attimezone,
        );

        /* do when there is more left to send */
        SRF_RETURN_NEXT!(fcinfo, funcctx, TimestampTzGetDatum(result));
    } else {
        /* do when there is no more left */
        SRF_RETURN_DONE!(fcinfo, funcctx);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_series_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    generate_series_timestamptz_internal(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_series_timestamptz_at_zone(fcinfo: FunctionCallInfo) -> Datum {
    generate_series_timestamptz_internal(fcinfo)
}

/*
 * Planner support function for generate_series(timestamp, timestamp, interval)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_series_timestamp_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestRows) {
        /* Try to estimate the number of rows returned */
        let req: *mut SupportRequestRows = rawreq as *mut SupportRequestRows;

        if is_funcclause((*req).node) {
            /* be paranoid */
            let args: *mut List = (*((*req).node as *mut FuncExpr)).args;
            let arg1: *mut Node;
            let arg2: *mut Node;
            let arg3: *mut Node;

            /* We can use estimated argument values here */
            arg1 = estimate_expression_value((*req).root, *linitial(args) as *mut Node);
            arg2 = estimate_expression_value((*req).root, *lsecond(args) as *mut Node);
            arg3 = estimate_expression_value((*req).root, *lthird(args) as *mut Node);

            /*
             * If any argument is constant NULL, we can safely assume that
             * zero rows are returned.  Otherwise, if they're all non-NULL
             * constants, we can calculate the number of rows that will be
             * returned.
             */
            if (IsA(arg1, T_Const) && (*(arg1 as *mut Const)).constisnull)
                || (IsA(arg2, T_Const) && (*(arg2 as *mut Const)).constisnull)
                || (IsA(arg3, T_Const) && (*(arg3 as *mut Const)).constisnull)
            {
                (*req).rows = 0 as f64;
                ret = req as *mut Node;
            } else if IsA(arg1, T_Const) && IsA(arg2, T_Const) && IsA(arg3, T_Const) {
                let start: Timestamp;
                let finish: Timestamp;
                let step: *mut Interval;
                let diff: Datum;
                let dstep: f64;
                let mut dummy: int64 = 0;

                start = DatumGetTimestamp((*(arg1 as *mut Const)).constvalue);
                finish = DatumGetTimestamp((*(arg2 as *mut Const)).constvalue);
                step = DatumGetIntervalP((*(arg3 as *mut Const)).constvalue);

                /*
                 * Perform some prechecks which could cause timestamp_mi to
                 * raise an ERROR.  It's much better to just return some
                 * default estimate than error out in a support function.
                 */
                if !TIMESTAMP_NOT_FINITE(start)
                    && !TIMESTAMP_NOT_FINITE(finish)
                    && !pg_sub_s64_overflow(finish, start, &raw mut dummy)
                {
                    diff = DirectFunctionCall2(
                        timestamp_mi,
                        TimestampGetDatum(finish),
                        TimestampGetDatum(start),
                    );

                    /*
                     * #define INTERVAL_TO_MICROSECONDS(i) ((((double) (i)->month * DAYS_PER_MONTH + (i)->day)) * USECS_PER_DAY + (i)->time)
                     */
                    unsafe fn INTERVAL_TO_MICROSECONDS(i: *const Interval) -> f64 {
                        ((*i).month as f64 * DAYS_PER_MONTH as f64 + (*i).day as f64)
                            * USECS_PER_DAY as f64
                            + (*i).time as f64
                    }

                    dstep = INTERVAL_TO_MICROSECONDS(step);

                    /* This equation works for either sign of step */
                    if dstep != 0.0 {
                        let idiff: *mut Interval = DatumGetIntervalP(diff);
                        let ddiff: f64 = INTERVAL_TO_MICROSECONDS(idiff);

                        (*req).rows = floor(ddiff / dstep + 1.0);
                        ret = req as *mut Node;
                    }
                    /* #undef INTERVAL_TO_MICROSECONDS */
                }
            }
        }
    }

    PointerGetDatum(ret)
}

/*
 * timestamp_at_local()
 * timestamptz_at_local()
 *
 * The regression tests do not like two functions with the same proargs and
 * prosrc but different proname, but the grammar for AT LOCAL needs an
 * overloaded name to handle both types of timestamp, so we make simple
 * wrappers for it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_at_local(fcinfo: FunctionCallInfo) -> Datum {
    timestamp_timestamptz(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_at_local(fcinfo: FunctionCallInfo) -> Datum {
    timestamptz_timestamp(fcinfo)
}

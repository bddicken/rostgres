/*-------------------------------------------------------------------------
 *
 * date.rs
 *	  implements DATE and TIME data types specified in SQL standard
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994-5, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/date.rs
 *
 * Ported from date.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::{MaybeUninit, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{DBL_MAX, isnan, rint, strcpy};
use pg_sys::*;

pg_check_decl!(anytime_typmod_check(_, _));
pg_check_decl!(date_in(_));
pg_check_decl!(date_out(_));
pg_check_decl!(date_recv(_));
pg_check_decl!(date_send(_));
pg_check_decl!(make_date(_));
pg_check_decl!(EncodeSpecialDate(_, _));
pg_check_decl!(GetSQLCurrentDate());
pg_check_decl!(GetSQLCurrentTime(_));
pg_check_decl!(GetSQLLocalTime(_));
pg_check_decl!(date_eq(_));
pg_check_decl!(date_ne(_));
pg_check_decl!(date_lt(_));
pg_check_decl!(date_le(_));
pg_check_decl!(date_gt(_));
pg_check_decl!(date_ge(_));
pg_check_decl!(date_cmp(_));
pg_check_decl!(date_sortsupport(_));
pg_check_decl!(date_skipsupport(_));
pg_check_decl!(hashdate(_));
pg_check_decl!(hashdateextended(_));
pg_check_decl!(date_finite(_));
pg_check_decl!(date_larger(_));
pg_check_decl!(date_smaller(_));
pg_check_decl!(date_mi(_));
pg_check_decl!(date_pli(_));
pg_check_decl!(date_mii(_));
pg_check_decl!(date2timestamp_safe(_, _));
pg_check_decl!(date2timestamptz_safe(_, _));
pg_check_decl!(date2timestamp_no_overflow(_));
pg_check_decl!(date_cmp_timestamp_internal(_, _));
pg_check_decl!(date_eq_timestamp(_));
pg_check_decl!(date_ne_timestamp(_));
pg_check_decl!(date_lt_timestamp(_));
pg_check_decl!(date_gt_timestamp(_));
pg_check_decl!(date_le_timestamp(_));
pg_check_decl!(date_ge_timestamp(_));
pg_check_decl!(date_cmp_timestamp(_));
pg_check_decl!(date_cmp_timestamptz_internal(_, _));
pg_check_decl!(date_eq_timestamptz(_));
pg_check_decl!(date_ne_timestamptz(_));
pg_check_decl!(date_lt_timestamptz(_));
pg_check_decl!(date_gt_timestamptz(_));
pg_check_decl!(date_le_timestamptz(_));
pg_check_decl!(date_ge_timestamptz(_));
pg_check_decl!(date_cmp_timestamptz(_));
pg_check_decl!(timestamp_eq_date(_));
pg_check_decl!(timestamp_ne_date(_));
pg_check_decl!(timestamp_lt_date(_));
pg_check_decl!(timestamp_gt_date(_));
pg_check_decl!(timestamp_le_date(_));
pg_check_decl!(timestamp_ge_date(_));
pg_check_decl!(timestamp_cmp_date(_));
pg_check_decl!(timestamptz_eq_date(_));
pg_check_decl!(timestamptz_ne_date(_));
pg_check_decl!(timestamptz_lt_date(_));
pg_check_decl!(timestamptz_gt_date(_));
pg_check_decl!(timestamptz_le_date(_));
pg_check_decl!(timestamptz_ge_date(_));
pg_check_decl!(timestamptz_cmp_date(_));
pg_check_decl!(in_range_date_interval(_));
pg_check_decl!(extract_date(_));
pg_check_decl!(date_pl_interval(_));
pg_check_decl!(date_mi_interval(_));
pg_check_decl!(date_timestamp(_));
pg_check_decl!(timestamp_date(_));
pg_check_decl!(timestamp2date_safe(_, _));
pg_check_decl!(date_timestamptz(_));
pg_check_decl!(timestamptz_date(_));
pg_check_decl!(timestamptz2date_safe(_, _));
pg_check_decl!(time_in(_));
pg_check_decl!(tm2time(_, _, _));
pg_check_decl!(time_overflows(_, _, _, _));
pg_check_decl!(float_time_overflows(_, _, _));
pg_check_decl!(time2tm(_, _, _));
pg_check_decl!(time_out(_));
pg_check_decl!(time_recv(_));
pg_check_decl!(time_send(_));
pg_check_decl!(timetypmodin(_));
pg_check_decl!(timetypmodout(_));
pg_check_decl!(make_time(_));
pg_check_decl!(time_support(_));
pg_check_decl!(time_scale(_));
pg_check_decl!(AdjustTimeForTypmod(_, _));
pg_check_decl!(time_eq(_));
pg_check_decl!(time_ne(_));
pg_check_decl!(time_lt(_));
pg_check_decl!(time_le(_));
pg_check_decl!(time_gt(_));
pg_check_decl!(time_ge(_));
pg_check_decl!(time_cmp(_));
pg_check_decl!(time_hash(_));
pg_check_decl!(time_hash_extended(_));
pg_check_decl!(time_larger(_));
pg_check_decl!(time_smaller(_));
pg_check_decl!(overlaps_time(_));
pg_check_decl!(timestamp_time(_));
pg_check_decl!(timestamptz_time(_));
pg_check_decl!(datetime_timestamp(_));
pg_check_decl!(time_interval(_));
pg_check_decl!(interval_time(_));
pg_check_decl!(time_mi_time(_));
pg_check_decl!(time_pl_interval(_));
pg_check_decl!(time_mi_interval(_));
pg_check_decl!(in_range_time_interval(_));
pg_check_decl!(time_part(_));
pg_check_decl!(extract_time(_));
pg_check_decl!(tm2timetz(_, _, _, _));
pg_check_decl!(timetz_in(_));
pg_check_decl!(timetz_out(_));
pg_check_decl!(timetz_recv(_));
pg_check_decl!(timetz_send(_));
pg_check_decl!(timetztypmodin(_));
pg_check_decl!(timetztypmodout(_));
pg_check_decl!(timetz2tm(_, _, _, _));
pg_check_decl!(timetz_scale(_));
pg_check_decl!(timetz_eq(_));
pg_check_decl!(timetz_ne(_));
pg_check_decl!(timetz_lt(_));
pg_check_decl!(timetz_le(_));
pg_check_decl!(timetz_gt(_));
pg_check_decl!(timetz_ge(_));
pg_check_decl!(timetz_cmp(_));
pg_check_decl!(timetz_hash(_));
pg_check_decl!(timetz_hash_extended(_));
pg_check_decl!(timetz_larger(_));
pg_check_decl!(timetz_smaller(_));
pg_check_decl!(timetz_pl_interval(_));
pg_check_decl!(timetz_mi_interval(_));
pg_check_decl!(in_range_timetz_interval(_));
pg_check_decl!(overlaps_timetz(_));
pg_check_decl!(timetz_time(_));
pg_check_decl!(time_timetz(_));
pg_check_decl!(timestamptz_timetz(_));
pg_check_decl!(datetimetz_timestamptz(_));
pg_check_decl!(timetz_part(_));
pg_check_decl!(extract_timetz(_));
pg_check_decl!(timetz_zone(_));
pg_check_decl!(timetz_izone(_));
pg_check_decl!(timetz_at_local(_));

/* common code for timetypmodin and timetztypmodin */
unsafe fn anytime_typmodin(istz: bool, ta: *mut ArrayType) -> int32 {
    pg_func!(anytime_typmodin);
    let tl: *mut int32;
    let mut n: c_int = 0;

    tl = ArrayGetIntegerTypmods(ta, &raw mut n);

    /*
     * we're not too tense about good error message here because grammar
     * shouldn't allow wrong number of modifiers for TIME
     */
    if n != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid type modifier")
        );
    }

    anytime_typmod_check(istz, *tl.add(0))
}

/* exported so parse_expr.c can use it */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn anytime_typmod_check(istz: bool, mut typmod: int32) -> int32 {
    pg_func!(anytime_typmod_check);
    if typmod < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "TIME(%d)%s precision must not be negative",
                typmod,
                if istz {
                    c" WITH TIME ZONE".as_ptr()
                } else {
                    c"".as_ptr()
                }
            )
        );
    }
    if typmod > MAX_TIME_PRECISION {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "TIME(%d)%s precision reduced to maximum allowed, %d",
                typmod,
                if istz {
                    c" WITH TIME ZONE".as_ptr()
                } else {
                    c"".as_ptr()
                },
                MAX_TIME_PRECISION
            )
        );
        typmod = MAX_TIME_PRECISION;
    }

    typmod
}

/* common code for timetypmodout and timetztypmodout */
unsafe fn anytime_typmodout(istz: bool, typmod: int32) -> *mut c_char {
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
 *	 Date ADT
 *****************************************************************************/

/*
 * date_in()
 * Given date text string, convert to internal date format.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(date_in);
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut date: DateADT = 0;
    let mut fsec: fsec_t = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut tzp: c_int = 0;
    let mut dtype: c_int = 0;
    let mut nf: c_int = 0;
    let mut dterr: c_int;
    let mut field: [*mut c_char; MAXDATEFIELDS as usize] = [null_mut(); MAXDATEFIELDS as usize];
    let mut ftype: [c_int; MAXDATEFIELDS as usize] = [0; MAXDATEFIELDS as usize];
    let mut workbuf: [c_char; (MAXDATELEN + 1) as usize] = [0; (MAXDATELEN + 1) as usize];
    let mut extra = MaybeUninit::<DateTimeErrorExtra>::uninit();

    dterr = ParseDateTime(
        str,
        workbuf.as_mut_ptr(),
        size_of::<[c_char; (MAXDATELEN + 1) as usize]>(),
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
            &raw mut tzp,
            extra.as_mut_ptr(),
        );
    }
    if dterr != 0 {
        DateTimeParseError(dterr, extra.as_mut_ptr(), str, c"date".as_ptr(), escontext);
        PG_RETURN_NULL!(fcinfo);
    }

    match dtype {
        DTK_DATE => {}

        DTK_EPOCH => {
            GetEpochTime(tm);
        }

        DTK_LATE => {
            DATE_NOEND(&raw mut date);
            return DateADTGetDatum(date);
        }

        DTK_EARLY => {
            DATE_NOBEGIN(&raw mut date);
            return DateADTGetDatum(date);
        }

        _ => {
            DateTimeParseError(
                DTERR_BAD_FORMAT,
                extra.as_mut_ptr(),
                str,
                c"date".as_ptr(),
                escontext,
            );
            PG_RETURN_NULL!(fcinfo);
        }
    }

    /* Prevent overflow in Julian-day routines */
    if !IS_VALID_JULIAN((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday) {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("date out of range: \"%s\"", str)
        );
    }

    date = date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday).wrapping_sub(POSTGRES_EPOCH_JDATE);

    /* Now check for just-out-of-range dates */
    if !IS_VALID_DATE(date) {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("date out of range: \"%s\"", str)
        );
    }

    DateADTGetDatum(date)
}

/*
 * date_out()
 * Given internal format date, convert to text string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_out(fcinfo: FunctionCallInfo) -> Datum {
    let date: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let result: *mut c_char;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut buf: [c_char; (MAXDATELEN + 1) as usize] = [0; (MAXDATELEN + 1) as usize];

    if DATE_NOT_FINITE(date) {
        EncodeSpecialDate(date, buf.as_mut_ptr());
    } else {
        j2date(
            date.wrapping_add(POSTGRES_EPOCH_JDATE),
            &raw mut (*tm).tm_year,
            &raw mut (*tm).tm_mon,
            &raw mut (*tm).tm_mday,
        );
        EncodeDateOnly(tm, DateStyle, buf.as_mut_ptr());
    }

    result = pstrdup(buf.as_ptr());
    CStringGetDatum(result)
}

/*
 *		date_recv			- converts external binary format to date
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(date_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let result: DateADT;

    result = pq_getmsgint(buf, size_of::<DateADT>() as c_int) as DateADT;

    /* Limit to the same range that date_in() accepts. */
    if DATE_NOT_FINITE(result) {
        /* ok */
    } else if !IS_VALID_DATE(result) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("date out of range")
        );
    }

    DateADTGetDatum(result)
}

/*
 *		date_send			- converts date to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_send(fcinfo: FunctionCallInfo) -> Datum {
    let date: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint32(buf.as_mut_ptr(), date as uint32);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 *		make_date			- date constructor
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_date(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(make_date);
    let mut tm: pg_tm = zeroed();
    let date: DateADT;
    let dterr: c_int;
    let mut bc: bool = false;

    tm.tm_year = PG_GETARG_INT32(fcinfo, 0);
    tm.tm_mon = PG_GETARG_INT32(fcinfo, 1);
    tm.tm_mday = PG_GETARG_INT32(fcinfo, 2);

    /* Handle negative years as BC */
    if tm.tm_year < 0 {
        let mut year: c_int = tm.tm_year;

        bc = true;
        if pg_neg_s32_overflow(year, &raw mut year) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_FIELD_OVERFLOW),
                errmsg!(
                    "date field value out of range: %d-%02d-%02d",
                    tm.tm_year,
                    tm.tm_mon,
                    tm.tm_mday
                )
            );
        }
        tm.tm_year = year;
    }

    dterr = ValidateDate(DTK_DATE_M, false, false, bc, &raw mut tm);

    if dterr != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_FIELD_OVERFLOW),
            errmsg!(
                "date field value out of range: %d-%02d-%02d",
                tm.tm_year,
                tm.tm_mon,
                tm.tm_mday
            )
        );
    }

    /* Prevent overflow in Julian-day routines */
    if !IS_VALID_JULIAN(tm.tm_year, tm.tm_mon, tm.tm_mday) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!(
                "date out of range: %d-%02d-%02d",
                tm.tm_year,
                tm.tm_mon,
                tm.tm_mday
            )
        );
    }

    date = date2j(tm.tm_year, tm.tm_mon, tm.tm_mday).wrapping_sub(POSTGRES_EPOCH_JDATE);

    /* Now check for just-out-of-range dates */
    if !IS_VALID_DATE(date) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!(
                "date out of range: %d-%02d-%02d",
                tm.tm_year,
                tm.tm_mon,
                tm.tm_mday
            )
        );
    }

    DateADTGetDatum(date)
}

/*
 * Convert reserved date values to string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EncodeSpecialDate(dt: DateADT, str: *mut c_char) {
    pg_func!(EncodeSpecialDate);
    if DATE_IS_NOBEGIN(dt) {
        strcpy(str, EARLY.as_ptr());
    } else if DATE_IS_NOEND(dt) {
        strcpy(str, LATE.as_ptr());
    } else {
        /* shouldn't happen */
        elog!(ERROR, "invalid argument for EncodeSpecialDate");
    }
}

/*
 * GetSQLCurrentDate -- implements CURRENT_DATE
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSQLCurrentDate() -> DateADT {
    /* struct pg_tm tm, filled by GetCurrentDateTime(): reached through a pointer */
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();

    static mut cache_year: c_int = 0;
    static mut cache_mon: c_int = 0;
    static mut cache_mday: c_int = 0;
    static mut cache_date: DateADT = 0;

    GetCurrentDateTime(tm);

    /*
     * date2j involves several integer divisions; moreover, unless our session
     * lives across local midnight, we don't really have to do it more than
     * once.  So it seems worth having a separate cache here.
     */
    if (*tm).tm_year != cache_year || (*tm).tm_mon != cache_mon || (*tm).tm_mday != cache_mday {
        cache_date =
            date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday).wrapping_sub(POSTGRES_EPOCH_JDATE);
        cache_year = (*tm).tm_year;
        cache_mon = (*tm).tm_mon;
        cache_mday = (*tm).tm_mday;
    }

    cache_date
}

/*
 * GetSQLCurrentTime -- implements CURRENT_TIME, CURRENT_TIME(n)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSQLCurrentTime(typmod: int32) -> *mut TimeTzADT {
    let result: *mut TimeTzADT;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut fsec: fsec_t = 0;
    let mut tz: c_int = 0;

    GetCurrentTimeUsec(tm, &raw mut fsec, &raw mut tz);

    result = palloc_object::<TimeTzADT>();
    tm2timetz(tm, fsec, tz, result);
    AdjustTimeForTypmod(&raw mut (*result).time, typmod);
    result
}

/*
 * GetSQLLocalTime -- implements LOCALTIME, LOCALTIME(n)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSQLLocalTime(typmod: int32) -> TimeADT {
    let mut result: TimeADT = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut fsec: fsec_t = 0;
    let mut tz: c_int = 0;

    GetCurrentTimeUsec(tm, &raw mut fsec, &raw mut tz);

    tm2time(tm, fsec, &raw mut result);
    AdjustTimeForTypmod(&raw mut result, typmod);
    result
}

/*
 * Comparison functions for dates
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_eq(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal1: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dateVal2: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(dateVal1 == dateVal2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_ne(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal1: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dateVal2: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(dateVal1 != dateVal2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_lt(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal1: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dateVal2: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(dateVal1 < dateVal2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_le(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal1: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dateVal2: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(dateVal1 <= dateVal2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_gt(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal1: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dateVal2: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(dateVal1 > dateVal2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_ge(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal1: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dateVal2: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(dateVal1 >= dateVal2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal1: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dateVal2: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    if dateVal1 < dateVal2 {
        return Int32GetDatum(-1);
    } else if dateVal1 > dateVal2 {
        return Int32GetDatum(1);
    }
    Int32GetDatum(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;

    (*ssup).comparator = Some(ssup_datum_int32_cmp);
    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * date_decrement and date_increment are static in the C; they are reached
 * only through the SkipSupport function pointers, so they keep the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn date_decrement(rel: Relation, existing: Datum, underflow: *mut bool) -> Datum {
    let dexisting: DateADT = DatumGetDateADT(existing);

    if dexisting == DATEVAL_NOBEGIN {
        /* return value is undefined */
        *underflow = true;
        return 0 as Datum;
    }

    *underflow = false;
    DateADTGetDatum(dexisting.wrapping_sub(1))
}

#[allow(unused_variables)]
unsafe extern "C" fn date_increment(rel: Relation, existing: Datum, overflow: *mut bool) -> Datum {
    let dexisting: DateADT = DatumGetDateADT(existing);

    if dexisting == DATEVAL_NOEND {
        /* return value is undefined */
        *overflow = true;
        return 0 as Datum;
    }

    *overflow = false;
    DateADTGetDatum(dexisting.wrapping_add(1))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_skipsupport(fcinfo: FunctionCallInfo) -> Datum {
    let sksup: SkipSupport = PG_GETARG_POINTER(fcinfo, 0) as SkipSupport;

    (*sksup).decrement = Some(date_decrement);
    (*sksup).increment = Some(date_increment);
    (*sksup).low_elem = DateADTGetDatum(DATEVAL_NOBEGIN);
    (*sksup).high_elem = DateADTGetDatum(DATEVAL_NOEND);

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashdate(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32(PG_GETARG_DATEADT(fcinfo, 0) as uint32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashdateextended(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32_extended(
        PG_GETARG_DATEADT(fcinfo, 0) as uint32,
        PG_GETARG_INT64(fcinfo, 1) as uint64,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_finite(fcinfo: FunctionCallInfo) -> Datum {
    let date: DateADT = PG_GETARG_DATEADT(fcinfo, 0);

    BoolGetDatum(!DATE_NOT_FINITE(date))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_larger(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal1: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dateVal2: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    DateADTGetDatum(if dateVal1 > dateVal2 {
        dateVal1
    } else {
        dateVal2
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_smaller(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal1: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dateVal2: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    DateADTGetDatum(if dateVal1 < dateVal2 {
        dateVal1
    } else {
        dateVal2
    })
}

/*
 * Compute difference between two dates in days.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_mi(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(date_mi);
    let dateVal1: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dateVal2: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    if DATE_NOT_FINITE(dateVal1) || DATE_NOT_FINITE(dateVal2) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("cannot subtract infinite dates")
        );
    }

    Int32GetDatum(dateVal1.wrapping_sub(dateVal2) as int32)
}

/*
 * Add a number of days to a date, giving a new date.
 * Must handle both positive and negative numbers of days.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_pli(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(date_pli);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    /* days_: "days" would shadow the days[] array of utils/datetime.h */
    let days_: int32 = PG_GETARG_INT32(fcinfo, 1);
    let result: DateADT;

    if DATE_NOT_FINITE(dateVal) {
        return DateADTGetDatum(dateVal); /* can't change infinity */
    }

    result = dateVal.wrapping_add(days_);

    /* Check for integer overflow and out-of-allowed-range */
    if (if days_ >= 0 {
        result < dateVal
    } else {
        result > dateVal
    }) || !IS_VALID_DATE(result)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("date out of range")
        );
    }

    DateADTGetDatum(result)
}

/*
 * Subtract a number of days from a date, giving a new date.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_mii(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(date_mii);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    /* days_: "days" would shadow the days[] array of utils/datetime.h */
    let days_: int32 = PG_GETARG_INT32(fcinfo, 1);
    let result: DateADT;

    if DATE_NOT_FINITE(dateVal) {
        return DateADTGetDatum(dateVal); /* can't change infinity */
    }

    result = dateVal.wrapping_sub(days_);

    /* Check for integer overflow and out-of-allowed-range */
    if (if days_ >= 0 {
        result > dateVal
    } else {
        result < dateVal
    }) || !IS_VALID_DATE(result)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("date out of range")
        );
    }

    DateADTGetDatum(result)
}

/*
 * Promote date to timestamp.
 *
 * If the date falls out of the valid range for the timestamp type, error
 * handling proceeds based on escontext.
 *
 * If escontext is NULL, we throw an out-of-range error (hard error).
 * If escontext is not NULL, we return NOBEGIN or NOEND for lower bound or
 * upper bound overflow, respectively, and record a soft error.
 *
 * Note: Lower bound overflow is currently not possible, as both date and
 * timestamp datatypes share the same lower boundary: Julian day zero.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date2timestamp_safe(dateVal: DateADT, escontext: *mut Node) -> Timestamp {
    pg_func!(date2timestamp_safe);
    let mut result: Timestamp = 0;

    if DATE_IS_NOBEGIN(dateVal) {
        TIMESTAMP_NOBEGIN(&raw mut result);
    } else if DATE_IS_NOEND(dateVal) {
        TIMESTAMP_NOEND(&raw mut result);
    } else {
        /*
         * Since dates have the same minimum values as timestamps, only upper
         * boundary need be checked for overflow.
         */
        if dateVal >= (TIMESTAMP_END_JULIAN - POSTGRES_EPOCH_JDATE) {
            TIMESTAMP_NOEND(&raw mut result);
            ereturn!(
                escontext,
                result,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("date out of range for timestamp")
            );
        }

        /* date is days since 2000, timestamp is microseconds since same... */
        result = (dateVal as int64).wrapping_mul(USECS_PER_DAY);
    }

    result
}

/*
 * Promote date to timestamp, throwing error for overflow.
 */
unsafe fn date2timestamp(dateVal: DateADT) -> TimestampTz {
    date2timestamp_safe(dateVal, null_mut())
}

/*
 * Promote date to timestamp with time zone.
 *
 * If the date falls out of the valid range for the timestamp type, error
 * handling proceeds based on escontext.
 *
 * If escontext is NULL, we throw an out-of-range error (hard error).
 * If escontext is not NULL, we return NOBEGIN or NOEND for lower bound or
 * upper bound overflow, respectively, and record a soft error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date2timestamptz_safe(
    dateVal: DateADT,
    escontext: *mut Node,
) -> TimestampTz {
    pg_func!(date2timestamptz_safe);
    let mut result: TimestampTz = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let tz: c_int;

    if DATE_IS_NOBEGIN(dateVal) {
        TIMESTAMP_NOBEGIN(&raw mut result);
    } else if DATE_IS_NOEND(dateVal) {
        TIMESTAMP_NOEND(&raw mut result);
    } else {
        /*
         * Since dates have the same minimum values as timestamps, only upper
         * boundary need be checked for overflow.
         */
        if dateVal >= (TIMESTAMP_END_JULIAN - POSTGRES_EPOCH_JDATE) {
            TIMESTAMP_NOEND(&raw mut result);
            ereturn!(
                escontext,
                result,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("date out of range for timestamp")
            );
        }

        j2date(
            dateVal.wrapping_add(POSTGRES_EPOCH_JDATE),
            &raw mut (*tm).tm_year,
            &raw mut (*tm).tm_mon,
            &raw mut (*tm).tm_mday,
        );
        (*tm).tm_hour = 0;
        (*tm).tm_min = 0;
        (*tm).tm_sec = 0;
        tz = DetermineTimeZoneOffset(tm, session_timezone);

        result = (dateVal as int64)
            .wrapping_mul(USECS_PER_DAY)
            .wrapping_add((tz as int64).wrapping_mul(USECS_PER_SEC));

        /*
         * Since it is possible to go beyond allowed timestamptz range because
         * of time zone, check for allowed timestamp range after adding tz.
         */
        if !IS_VALID_TIMESTAMP(result) {
            if result < MIN_TIMESTAMP {
                TIMESTAMP_NOBEGIN(&raw mut result);
            } else {
                TIMESTAMP_NOEND(&raw mut result);
            }

            ereturn!(
                escontext,
                result,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("date out of range for timestamp")
            );
        }
    }

    result
}

/*
 * date2timestamp_no_overflow
 *
 * This is chartered to produce a double value that is numerically
 * equivalent to the corresponding Timestamp value, if the date is in the
 * valid range of Timestamps, but in any case not throw an overflow error.
 * We can do this since the numerical range of double is greater than
 * that of non-erroneous timestamps.  The results are currently only
 * used for statistical estimation purposes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date2timestamp_no_overflow(dateVal: DateADT) -> f64 {
    let result: f64;

    if DATE_IS_NOBEGIN(dateVal) {
        result = -DBL_MAX;
    } else if DATE_IS_NOEND(dateVal) {
        result = DBL_MAX;
    } else {
        /* date is days since 2000, timestamp is microseconds since same... */
        result = dateVal as f64 * USECS_PER_DAY as f64;
    }

    result
}

/*
 * Crosstype comparison functions for dates
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_cmp_timestamp_internal(dateVal: DateADT, dt2: Timestamp) -> int32 {
    let dt1: Timestamp;
    /* {T_ErrorSaveContext}: the other members are zero-initialized */
    let mut escontext: ErrorSaveContext = ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: false,
        error_data: null_mut(),
    };

    dt1 = date2timestamp_safe(dateVal, &raw mut escontext as *mut Node);
    if escontext.error_occurred {
        Assert!(TIMESTAMP_IS_NOEND(dt1)); /* NOBEGIN case cannot occur */

        /* dt1 is larger than any finite timestamp, but less than infinity */
        return if TIMESTAMP_IS_NOEND(dt2) { -1 } else { 1 };
    }

    timestamp_cmp_internal(dt1, dt2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_eq_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamp_internal(dateVal, dt2) == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_ne_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamp_internal(dateVal, dt2) != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_lt_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamp_internal(dateVal, dt2) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_gt_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamp_internal(dateVal, dt2) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_le_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamp_internal(dateVal, dt2) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_ge_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamp_internal(dateVal, dt2) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_cmp_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dt2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);

    Int32GetDatum(date_cmp_timestamp_internal(dateVal, dt2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_cmp_timestamptz_internal(
    dateVal: DateADT,
    dt2: TimestampTz,
) -> int32 {
    let dt1: TimestampTz;
    /* {T_ErrorSaveContext}: the other members are zero-initialized */
    let mut escontext: ErrorSaveContext = ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: false,
        error_data: null_mut(),
    };

    dt1 = date2timestamptz_safe(dateVal, &raw mut escontext as *mut Node);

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
pub unsafe extern "C" fn date_eq_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dt2: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamptz_internal(dateVal, dt2) == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_ne_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dt2: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamptz_internal(dateVal, dt2) != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_lt_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dt2: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamptz_internal(dateVal, dt2) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_gt_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dt2: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamptz_internal(dateVal, dt2) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_le_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dt2: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamptz_internal(dateVal, dt2) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_ge_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dt2: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamptz_internal(dateVal, dt2) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_cmp_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let dt2: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 1);

    Int32GetDatum(date_cmp_timestamptz_internal(dateVal, dt2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_eq_date(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamp_internal(dateVal, dt1) == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_ne_date(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamp_internal(dateVal, dt1) != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_lt_date(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamp_internal(dateVal, dt1) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_gt_date(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamp_internal(dateVal, dt1) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_le_date(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamp_internal(dateVal, dt1) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_ge_date(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamp_internal(dateVal, dt1) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_cmp_date(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    Int32GetDatum(date_cmp_timestamp_internal(dateVal, dt1).wrapping_neg())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_eq_date(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamptz_internal(dateVal, dt1) == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_ne_date(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamptz_internal(dateVal, dt1) != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_lt_date(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamptz_internal(dateVal, dt1) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_gt_date(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamptz_internal(dateVal, dt1) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_le_date(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamptz_internal(dateVal, dt1) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_ge_date(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    BoolGetDatum(date_cmp_timestamptz_internal(dateVal, dt1) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_cmp_date(fcinfo: FunctionCallInfo) -> Datum {
    let dt1: TimestampTz = PG_GETARG_TIMESTAMPTZ(fcinfo, 0);
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 1);

    Int32GetDatum(date_cmp_timestamptz_internal(dateVal, dt1).wrapping_neg())
}

/*
 * in_range support function for date.
 *
 * We implement this by promoting the dates to timestamp (without time zone)
 * and then using the timestamp-and-interval in_range function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_date_interval(fcinfo: FunctionCallInfo) -> Datum {
    let val: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let base: DateADT = PG_GETARG_DATEADT(fcinfo, 1);
    let offset: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 2);
    let sub: bool = PG_GETARG_BOOL(fcinfo, 3);
    let less: bool = PG_GETARG_BOOL(fcinfo, 4);
    let valStamp: Timestamp;
    let baseStamp: Timestamp;

    /* XXX we could support out-of-range cases here, perhaps */
    valStamp = date2timestamp(val);
    baseStamp = date2timestamp(base);

    DirectFunctionCall5(
        in_range_timestamp_interval,
        TimestampGetDatum(valStamp),
        TimestampGetDatum(baseStamp),
        IntervalPGetDatum(offset),
        BoolGetDatum(sub),
        BoolGetDatum(less),
    )
}

/*
 * extract_date()
 * Extract specified field from date type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn extract_date(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(extract_date);
    let units: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let date: DateADT = PG_GETARG_DATEADT(fcinfo, 1);
    let mut intresult: int64;
    let mut type_: c_int;
    let mut val: c_int = 0;
    let lowunits: *mut c_char;
    let mut year: c_int = 0;
    let mut mon: c_int = 0;
    let mut mday: c_int = 0;

    lowunits =
        downcase_truncate_identifier(VARDATA_ANY(units), VARSIZE_ANY_EXHDR(units) as c_int, false);

    type_ = DecodeUnits(0, lowunits, &raw mut val);
    if type_ == UNKNOWN_FIELD {
        type_ = DecodeSpecial(0, lowunits, &raw mut val);
    }

    if DATE_NOT_FINITE(date) && (type_ == UNITS || type_ == RESERV) {
        match val {
            /* Oscillating units */
            DTK_DAY | DTK_MONTH | DTK_QUARTER | DTK_WEEK | DTK_DOW | DTK_ISODOW | DTK_DOY => {
                PG_RETURN_NULL!(fcinfo);
            }

            /* Monotonically-increasing units */
            DTK_YEAR | DTK_DECADE | DTK_CENTURY | DTK_MILLENNIUM | DTK_JULIAN | DTK_ISOYEAR
            | DTK_EPOCH => {
                if DATE_IS_NOBEGIN(date) {
                    return NumericGetDatum(DatumGetNumeric(DirectFunctionCall3(
                        numeric_in,
                        CStringGetDatum(c"-Infinity".as_ptr()),
                        ObjectIdGetDatum(InvalidOid),
                        Int32GetDatum(-1),
                    )));
                } else {
                    return NumericGetDatum(DatumGetNumeric(DirectFunctionCall3(
                        numeric_in,
                        CStringGetDatum(c"Infinity".as_ptr()),
                        ObjectIdGetDatum(InvalidOid),
                        Int32GetDatum(-1),
                    )));
                }
            }
            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unit \"%s\" not supported for type %s",
                        lowunits,
                        format_type_be(DATEOID as Oid)
                    )
                );
            }
        }
    } else if type_ == UNITS {
        j2date(
            date.wrapping_add(POSTGRES_EPOCH_JDATE),
            &raw mut year,
            &raw mut mon,
            &raw mut mday,
        );

        match val {
            DTK_DAY => {
                intresult = mday as int64;
            }

            DTK_MONTH => {
                intresult = mon as int64;
            }

            DTK_QUARTER => {
                intresult = (mon.wrapping_sub(1) / 3).wrapping_add(1) as int64;
            }

            DTK_WEEK => {
                intresult = date2isoweek(year, mon, mday) as int64;
            }

            DTK_YEAR => {
                if year > 0 {
                    intresult = year as int64;
                } else {
                    /* there is no year 0, just 1 BC and 1 AD */
                    intresult = year.wrapping_sub(1) as int64;
                }
            }

            DTK_DECADE => {
                /* see comments in timestamp_part */
                if year >= 0 {
                    intresult = (year / 10) as int64;
                } else {
                    intresult =
                        (8i32.wrapping_sub(year.wrapping_sub(1)) / 10).wrapping_neg() as int64;
                }
            }

            DTK_CENTURY => {
                /* see comments in timestamp_part */
                if year > 0 {
                    intresult = (year.wrapping_add(99) / 100) as int64;
                } else {
                    intresult =
                        (99i32.wrapping_sub(year.wrapping_sub(1)) / 100).wrapping_neg() as int64;
                }
            }

            DTK_MILLENNIUM => {
                /* see comments in timestamp_part */
                if year > 0 {
                    intresult = (year.wrapping_add(999) / 1000) as int64;
                } else {
                    intresult =
                        (999i32.wrapping_sub(year.wrapping_sub(1)) / 1000).wrapping_neg() as int64;
                }
            }

            DTK_JULIAN => {
                intresult = date.wrapping_add(POSTGRES_EPOCH_JDATE) as int64;
            }

            DTK_ISOYEAR => {
                intresult = date2isoyear(year, mon, mday) as int64;
                /* Adjust BC years */
                if intresult <= 0 {
                    intresult = intresult.wrapping_sub(1);
                }
            }

            /* DTK_DOW falls through to DTK_ISODOW: an or-pattern */
            DTK_DOW | DTK_ISODOW => {
                intresult = j2day(date.wrapping_add(POSTGRES_EPOCH_JDATE)) as int64;
                if val == DTK_ISODOW && intresult == 0 {
                    intresult = 7;
                }
            }

            DTK_DOY => {
                intresult = date2j(year, mon, mday)
                    .wrapping_sub(date2j(year, 1, 1))
                    .wrapping_add(1) as int64;
            }

            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unit \"%s\" not supported for type %s",
                        lowunits,
                        format_type_be(DATEOID as Oid)
                    )
                );
                /* intresult = 0; unreachable after ERROR */
            }
        }
    } else if type_ == RESERV {
        match val {
            DTK_EPOCH => {
                intresult = (date as int64)
                    .wrapping_add(POSTGRES_EPOCH_JDATE as int64)
                    .wrapping_sub(UNIX_EPOCH_JDATE as int64)
                    .wrapping_mul(SECS_PER_DAY as int64);
            }

            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unit \"%s\" not supported for type %s",
                        lowunits,
                        format_type_be(DATEOID as Oid)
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
                format_type_be(DATEOID as Oid)
            )
        );
        /* intresult = 0; unreachable after ERROR */
    }

    NumericGetDatum(int64_to_numeric(intresult))
}

/*
 * Add an interval to a date, giving a new date.
 * Must handle both positive and negative intervals.
 *
 * We implement this by promoting the date to timestamp (without time zone)
 * and then using the timestamp plus interval function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_pl_interval(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let dateStamp: Timestamp;

    dateStamp = date2timestamp(dateVal);

    DirectFunctionCall2(
        timestamp_pl_interval,
        TimestampGetDatum(dateStamp),
        PointerGetDatum(span),
    )
}

/*
 * Subtract an interval from a date, giving a new date.
 * Must handle both positive and negative intervals.
 *
 * We implement this by promoting the date to timestamp (without time zone)
 * and then using the timestamp minus interval function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_mi_interval(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let dateStamp: Timestamp;

    dateStamp = date2timestamp(dateVal);

    DirectFunctionCall2(
        timestamp_mi_interval,
        TimestampGetDatum(dateStamp),
        PointerGetDatum(span),
    )
}

/*
 * date_timestamp()
 * Convert date to timestamp data type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let result: Timestamp;

    result = date2timestamp_safe(dateVal, (*fcinfo).context);
    if SOFT_ERROR_OCCURRED((*fcinfo).context) {
        PG_RETURN_NULL!(fcinfo);
    }

    TimestampGetDatum(result)
}

/*
 * timestamp_date()
 * Convert timestamp to date data type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_date(fcinfo: FunctionCallInfo) -> Datum {
    let timestamp: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let result: DateADT;

    result = timestamp2date_safe(timestamp, (*fcinfo).context);
    if SOFT_ERROR_OCCURRED((*fcinfo).context) {
        PG_RETURN_NULL!(fcinfo);
    }

    DateADTGetDatum(result)
}

/*
 * Convert timestamp to date.
 *
 * If the timestamp falls out of the valid range for the date type, error
 * handling proceeds based on escontext.
 *
 * If escontext is NULL, we throw an out-of-range error (hard error).
 * If escontext is not NULL, we return NOBEGIN or NOEND for lower bound or
 * upper bound overflow, respectively, and record a soft error.
 *
 * Note: given the ranges of the types, overflow is only possible at
 * the lower bound of the range, but we don't assume that in this code.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp2date_safe(
    timestamp: Timestamp,
    escontext: *mut Node,
) -> DateADT {
    pg_func!(timestamp2date_safe);
    let mut result: DateADT = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut fsec: fsec_t = 0;

    if TIMESTAMP_IS_NOBEGIN(timestamp) {
        DATE_NOBEGIN(&raw mut result);
    } else if TIMESTAMP_IS_NOEND(timestamp) {
        DATE_NOEND(&raw mut result);
    } else {
        if timestamp2tm(
            timestamp,
            null_mut(),
            tm,
            &raw mut fsec,
            null_mut(),
            null_mut(),
        ) != 0
        {
            if timestamp < 0 {
                DATE_NOBEGIN(&raw mut result);
            } else {
                DATE_NOEND(&raw mut result); /* not actually reachable */
            }

            ereturn!(
                escontext,
                result,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }

        result =
            date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday).wrapping_sub(POSTGRES_EPOCH_JDATE);
    }

    result
}

/*
 * date_timestamptz()
 * Convert date to timestamp with time zone data type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    let dateVal: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let result: TimestampTz;

    result = date2timestamptz_safe(dateVal, (*fcinfo).context);
    if SOFT_ERROR_OCCURRED((*fcinfo).context) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* PG_RETURN_TIMESTAMP, as the C has it */
    TimestampGetDatum(result)
}

/*
 * timestamptz_date()
 * Convert timestamp with time zone to date data type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_date(fcinfo: FunctionCallInfo) -> Datum {
    /* PG_GETARG_TIMESTAMP, as the C has it */
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let result: DateADT;

    result = timestamptz2date_safe(timestamp, (*fcinfo).context);
    if SOFT_ERROR_OCCURRED((*fcinfo).context) {
        PG_RETURN_NULL!(fcinfo);
    }

    DateADTGetDatum(result)
}

/*
 * Convert timestamptz to date.
 *
 * If the timestamp falls out of the valid range for the date type, error
 * handling proceeds based on escontext.
 *
 * If escontext is NULL, we throw an out-of-range error (hard error).
 * If escontext is not NULL, we return NOBEGIN or NOEND for lower bound or
 * upper bound overflow, respectively, and record a soft error.
 *
 * Note: given the ranges of the types, overflow is only possible at
 * the lower bound of the range, but we don't assume that in this code.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz2date_safe(
    timestamp: TimestampTz,
    escontext: *mut Node,
) -> DateADT {
    pg_func!(timestamptz2date_safe);
    let mut result: DateADT = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut fsec: fsec_t = 0;
    let mut tz: c_int = 0;

    if TIMESTAMP_IS_NOBEGIN(timestamp) {
        DATE_NOBEGIN(&raw mut result);
    } else if TIMESTAMP_IS_NOEND(timestamp) {
        DATE_NOEND(&raw mut result);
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
                DATE_NOBEGIN(&raw mut result);
            } else {
                DATE_NOEND(&raw mut result); /* not actually reachable */
            }

            ereturn!(
                escontext,
                result,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }

        result =
            date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday).wrapping_sub(POSTGRES_EPOCH_JDATE);
    }

    result
}

/*****************************************************************************
 *	 Time ADT
 *****************************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_in(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    /* #ifdef NOT_USED: Oid typelem = PG_GETARG_OID(1); */
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: TimeADT = 0;
    let mut fsec: fsec_t = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut tz: c_int = 0;
    let mut nf: c_int = 0;
    let mut dterr: c_int;
    let mut workbuf: [c_char; (MAXDATELEN + 1) as usize] = [0; (MAXDATELEN + 1) as usize];
    let mut field: [*mut c_char; MAXDATEFIELDS as usize] = [null_mut(); MAXDATEFIELDS as usize];
    let mut dtype: c_int = 0;
    let mut ftype: [c_int; MAXDATEFIELDS as usize] = [0; MAXDATEFIELDS as usize];
    let mut extra = MaybeUninit::<DateTimeErrorExtra>::uninit();

    dterr = ParseDateTime(
        str,
        workbuf.as_mut_ptr(),
        size_of::<[c_char; (MAXDATELEN + 1) as usize]>(),
        field.as_mut_ptr(),
        ftype.as_mut_ptr(),
        MAXDATEFIELDS,
        &raw mut nf,
    );
    if dterr == 0 {
        dterr = DecodeTimeOnly(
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
        DateTimeParseError(dterr, extra.as_mut_ptr(), str, c"time".as_ptr(), escontext);
        PG_RETURN_NULL!(fcinfo);
    }

    tm2time(tm, fsec, &raw mut result);
    AdjustTimeForTypmod(&raw mut result, typmod);

    TimeADTGetDatum(result)
}

/*
 * tm2time()
 * Convert a tm structure to a time data type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tm2time(tm: *mut pg_tm, fsec: fsec_t, result: *mut TimeADT) -> c_int {
    *result = ((((*tm)
        .tm_hour
        .wrapping_mul(MINS_PER_HOUR)
        .wrapping_add((*tm).tm_min))
    .wrapping_mul(SECS_PER_MINUTE)
    .wrapping_add((*tm).tm_sec) as int64)
        .wrapping_mul(USECS_PER_SEC))
    .wrapping_add(fsec as int64);
    0
}

/*
 * time_overflows()
 * Check to see if a broken-down time-of-day is out of range.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_overflows(hour: c_int, min: c_int, sec: c_int, fsec: fsec_t) -> bool {
    /* Range-check the fields individually. */
    if hour < 0
        || hour > HOURS_PER_DAY
        || min < 0
        || min >= MINS_PER_HOUR
        || sec < 0
        || sec > SECS_PER_MINUTE
        || fsec < 0
        || fsec as int64 > USECS_PER_SEC
    {
        return true;
    }

    /*
     * Because we allow, eg, hour = 24 or sec = 60, we must check separately
     * that the total time value doesn't exceed 24:00:00.
     */
    if ((((hour.wrapping_mul(MINS_PER_HOUR).wrapping_add(min)).wrapping_mul(SECS_PER_MINUTE))
        .wrapping_add(sec) as int64)
        .wrapping_mul(USECS_PER_SEC))
    .wrapping_add(fsec as int64)
        > USECS_PER_DAY
    {
        return true;
    }

    false
}

/*
 * float_time_overflows()
 * Same, when we have seconds + fractional seconds as one "double" value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float_time_overflows(hour: c_int, min: c_int, mut sec: f64) -> bool {
    /* Range-check the fields individually. */
    if hour < 0 || hour > HOURS_PER_DAY || min < 0 || min >= MINS_PER_HOUR {
        return true;
    }

    /*
     * "sec", being double, requires extra care.  Cope with NaN, and round off
     * before applying the range check to avoid unexpected errors due to
     * imprecise input.  (We assume rint() behaves sanely with infinities.)
     */
    if isnan(sec) != 0 {
        return true;
    }
    sec = rint(sec * USECS_PER_SEC as f64);
    if sec < 0.0 || sec > ((SECS_PER_MINUTE as int64).wrapping_mul(USECS_PER_SEC)) as f64 {
        return true;
    }

    /*
     * Because we allow, eg, hour = 24 or sec = 60, we must check separately
     * that the total time value doesn't exceed 24:00:00.  This must match the
     * way that callers will convert the fields to a time.
     */
    /* sec is in [0, 60000000] here, so the (int64) conversion is defined */
    if ((((hour.wrapping_mul(MINS_PER_HOUR).wrapping_add(min)).wrapping_mul(SECS_PER_MINUTE))
        as int64)
        .wrapping_mul(USECS_PER_SEC))
    .wrapping_add(sec as int64)
        > USECS_PER_DAY
    {
        return true;
    }

    false
}

/*
 * time2tm()
 * Convert time data type to POSIX time structure.
 *
 * Note that only the hour/min/sec/fractional-sec fields are filled in.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn time2tm(mut time: TimeADT, tm: *mut pg_tm, fsec: *mut fsec_t) -> c_int {
    (*tm).tm_hour = (time / USECS_PER_HOUR) as c_int;
    time = time.wrapping_sub(((*tm).tm_hour as int64).wrapping_mul(USECS_PER_HOUR));
    (*tm).tm_min = (time / USECS_PER_MINUTE) as c_int;
    time = time.wrapping_sub(((*tm).tm_min as int64).wrapping_mul(USECS_PER_MINUTE));
    (*tm).tm_sec = (time / USECS_PER_SEC) as c_int;
    time = time.wrapping_sub(((*tm).tm_sec as int64).wrapping_mul(USECS_PER_SEC));
    *fsec = time as fsec_t;
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_out(fcinfo: FunctionCallInfo) -> Datum {
    let time: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let result: *mut c_char;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut fsec: fsec_t = 0;
    let mut buf: [c_char; (MAXDATELEN + 1) as usize] = [0; (MAXDATELEN + 1) as usize];

    time2tm(time, tm, &raw mut fsec);
    EncodeTimeOnly(tm, fsec, false, 0, DateStyle, buf.as_mut_ptr());

    result = pstrdup(buf.as_ptr());
    CStringGetDatum(result)
}

/*
 *		time_recv			- converts external binary format to time
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(time_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    /* #ifdef NOT_USED: Oid typelem = PG_GETARG_OID(1); */
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let mut result: TimeADT;

    result = pq_getmsgint64(buf);

    if result < 0i64 || result > USECS_PER_DAY {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("time out of range")
        );
    }

    AdjustTimeForTypmod(&raw mut result, typmod);

    TimeADTGetDatum(result)
}

/*
 *		time_send			- converts time to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_send(fcinfo: FunctionCallInfo) -> Datum {
    let time: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint64(buf.as_mut_ptr(), time as uint64);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetypmodin(fcinfo: FunctionCallInfo) -> Datum {
    let ta: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

    Int32GetDatum(anytime_typmodin(false, ta))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetypmodout(fcinfo: FunctionCallInfo) -> Datum {
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 0);

    CStringGetDatum(anytime_typmodout(false, typmod))
}

/*
 *		make_time			- time constructor
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_time(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(make_time);
    let tm_hour: c_int = PG_GETARG_INT32(fcinfo, 0);
    let tm_min: c_int = PG_GETARG_INT32(fcinfo, 1);
    let sec: f64 = PG_GETARG_FLOAT8(fcinfo, 2);
    let time: TimeADT;

    /* Check for time overflow */
    if float_time_overflows(tm_hour, tm_min, sec) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_FIELD_OVERFLOW),
            errmsg!(
                "time field value out of range: %d:%02d:%02g",
                tm_hour,
                tm_min,
                sec
            )
        );
    }

    /* This should match tm2time */
    /*
     * float_time_overflows() has checked that rint(sec * USECS_PER_SEC) is in
     * [0, 60000000], so the (int64) conversion is defined.
     */
    time = ((((tm_hour.wrapping_mul(MINS_PER_HOUR).wrapping_add(tm_min))
        .wrapping_mul(SECS_PER_MINUTE)) as int64)
        .wrapping_mul(USECS_PER_SEC))
    .wrapping_add(rint(sec * USECS_PER_SEC as f64) as int64);

    TimeADTGetDatum(time)
}

/*
 * time_support()
 *
 * Planner support function for the time_scale() and timetz_scale()
 * length coercion functions (we need not distinguish them here).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestSimplify) {
        let req: *mut SupportRequestSimplify = rawreq as *mut SupportRequestSimplify;

        ret = TemporalSimplify(MAX_TIME_PRECISION, (*req).fcall as *mut Node);
    }

    PointerGetDatum(ret)
}

/*
 * time_scale()
 * Adjust time type for specified scale factor.
 * Used by PostgreSQL type system to stuff columns.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_scale(fcinfo: FunctionCallInfo) -> Datum {
    let time: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut result: TimeADT;

    result = time;
    AdjustTimeForTypmod(&raw mut result, typmod);

    TimeADTGetDatum(result)
}

/*
 * AdjustTimeForTypmod()
 * Force the precision of the time value to a specified value.
 * Uses *exactly* the same code as in AdjustTimestampForTypmod()
 * but we make a separate copy because those types do not
 * have a fundamental tie together but rather a coincidence of
 * implementation. - thomas
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AdjustTimeForTypmod(time: *mut TimeADT, typmod: int32) {
    static TimeScales: [int64; (MAX_TIME_PRECISION + 1) as usize] = [
        1000000i64, 100000i64, 10000i64, 1000i64, 100i64, 10i64, 1i64,
    ];

    static TimeOffsets: [int64; (MAX_TIME_PRECISION + 1) as usize] =
        [500000i64, 50000i64, 5000i64, 500i64, 50i64, 5i64, 0i64];

    if typmod >= 0 && typmod <= MAX_TIME_PRECISION {
        if *time >= 0i64 {
            *time = ((*time).wrapping_add(TimeOffsets[typmod as usize])
                / TimeScales[typmod as usize])
                .wrapping_mul(TimeScales[typmod as usize]);
        } else {
            *time = (((*time)
                .wrapping_neg()
                .wrapping_add(TimeOffsets[typmod as usize])
                / TimeScales[typmod as usize])
                .wrapping_mul(TimeScales[typmod as usize]))
            .wrapping_neg();
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_eq(fcinfo: FunctionCallInfo) -> Datum {
    let time1: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let time2: TimeADT = PG_GETARG_TIMEADT(fcinfo, 1);

    BoolGetDatum(time1 == time2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_ne(fcinfo: FunctionCallInfo) -> Datum {
    let time1: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let time2: TimeADT = PG_GETARG_TIMEADT(fcinfo, 1);

    BoolGetDatum(time1 != time2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_lt(fcinfo: FunctionCallInfo) -> Datum {
    let time1: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let time2: TimeADT = PG_GETARG_TIMEADT(fcinfo, 1);

    BoolGetDatum(time1 < time2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_le(fcinfo: FunctionCallInfo) -> Datum {
    let time1: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let time2: TimeADT = PG_GETARG_TIMEADT(fcinfo, 1);

    BoolGetDatum(time1 <= time2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_gt(fcinfo: FunctionCallInfo) -> Datum {
    let time1: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let time2: TimeADT = PG_GETARG_TIMEADT(fcinfo, 1);

    BoolGetDatum(time1 > time2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_ge(fcinfo: FunctionCallInfo) -> Datum {
    let time1: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let time2: TimeADT = PG_GETARG_TIMEADT(fcinfo, 1);

    BoolGetDatum(time1 >= time2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let time1: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let time2: TimeADT = PG_GETARG_TIMEADT(fcinfo, 1);

    if time1 < time2 {
        return Int32GetDatum(-1);
    }
    if time1 > time2 {
        return Int32GetDatum(1);
    }
    Int32GetDatum(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_hash(fcinfo: FunctionCallInfo) -> Datum {
    hashint8(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_hash_extended(fcinfo: FunctionCallInfo) -> Datum {
    hashint8extended(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_larger(fcinfo: FunctionCallInfo) -> Datum {
    let time1: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let time2: TimeADT = PG_GETARG_TIMEADT(fcinfo, 1);

    TimeADTGetDatum(if time1 > time2 { time1 } else { time2 })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_smaller(fcinfo: FunctionCallInfo) -> Datum {
    let time1: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let time2: TimeADT = PG_GETARG_TIMEADT(fcinfo, 1);

    TimeADTGetDatum(if time1 < time2 { time1 } else { time2 })
}

/*
 * overlaps_time() --- implements the SQL OVERLAPS operator.
 *
 * Algorithm is per SQL spec.  This is much harder than you'd think
 * because the spec requires us to deliver a non-null answer in some cases
 * where some of the inputs are null.
 */
/* the swaps of the endpoints are written as the C has them */
#[allow(clippy::manual_swap)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn overlaps_time(fcinfo: FunctionCallInfo) -> Datum {
    /*
     * The arguments are TimeADT, but we leave them as generic Datums to avoid
     * dereferencing nulls (TimeADT is pass-by-reference!)
     */
    let mut ts1: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let mut te1: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let mut ts2: Datum = PG_GETARG_DATUM(fcinfo, 2);
    let mut te2: Datum = PG_GETARG_DATUM(fcinfo, 3);
    let ts1IsNull: bool = PG_ARGISNULL(fcinfo, 0);
    let mut te1IsNull: bool = PG_ARGISNULL(fcinfo, 1);
    let ts2IsNull: bool = PG_ARGISNULL(fcinfo, 2);
    let mut te2IsNull: bool = PG_ARGISNULL(fcinfo, 3);

    /* #define TIMEADT_GT(t1,t2) (DatumGetTimeADT(t1) > DatumGetTimeADT(t2)) */
    fn TIMEADT_GT(t1: Datum, t2: Datum) -> bool {
        DatumGetTimeADT(t1) > DatumGetTimeADT(t2)
    }
    /* #define TIMEADT_LT(t1,t2) (DatumGetTimeADT(t1) < DatumGetTimeADT(t2)) */
    fn TIMEADT_LT(t1: Datum, t2: Datum) -> bool {
        DatumGetTimeADT(t1) < DatumGetTimeADT(t2)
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
        if TIMEADT_GT(ts1, te1) {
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
        if TIMEADT_GT(ts2, te2) {
            let tt: Datum = ts2;

            ts2 = te2;
            te2 = tt;
        }
    }

    /*
     * At this point neither ts1 nor ts2 is null, so we can consider three
     * cases: ts1 > ts2, ts1 < ts2, ts1 = ts2
     */
    if TIMEADT_GT(ts1, ts2) {
        /*
         * This case is ts1 < te2 OR te1 < te2, which may look redundant but
         * in the presence of nulls it's not quite completely so.
         */
        if te2IsNull {
            PG_RETURN_NULL!(fcinfo);
        }
        if TIMEADT_LT(ts1, te2) {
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
    } else if TIMEADT_LT(ts1, ts2) {
        /* This case is ts2 < te1 OR te2 < te1 */
        if te1IsNull {
            PG_RETURN_NULL!(fcinfo);
        }
        if TIMEADT_LT(ts2, te1) {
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
         * rather silly way of saying "true if both are nonnull, else null".
         */
        if te1IsNull || te2IsNull {
            PG_RETURN_NULL!(fcinfo);
        }
        BoolGetDatum(true)
    }

    /* #undef TIMEADT_GT, TIMEADT_LT: the functions are local to this one */
}

/*
 * timestamp_time()
 * Convert timestamp to time data type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_time(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamp_time);
    let timestamp: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let result: TimeADT;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut fsec: fsec_t = 0;

    if TIMESTAMP_NOT_FINITE(timestamp) {
        PG_RETURN_NULL!(fcinfo);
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
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    /*
     * Could also do this with time = (timestamp / USECS_PER_DAY *
     * USECS_PER_DAY) - timestamp;
     */
    result = ((((*tm)
        .tm_hour
        .wrapping_mul(MINS_PER_HOUR)
        .wrapping_add((*tm).tm_min))
    .wrapping_mul(SECS_PER_MINUTE)
    .wrapping_add((*tm).tm_sec) as int64)
        .wrapping_mul(USECS_PER_SEC))
    .wrapping_add(fsec as int64);

    TimeADTGetDatum(result)
}

/*
 * timestamptz_time()
 * Convert timestamptz to time data type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_time(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamptz_time);
    /* PG_GETARG_TIMESTAMP, as the C has it */
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let result: TimeADT;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut tz: c_int = 0;
    let mut fsec: fsec_t = 0;

    if TIMESTAMP_NOT_FINITE(timestamp) {
        PG_RETURN_NULL!(fcinfo);
    }

    if timestamp2tm(
        timestamp,
        &raw mut tz,
        tm,
        &raw mut fsec,
        null_mut(),
        null_mut(),
    ) != 0
    {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    /*
     * Could also do this with time = (timestamp / USECS_PER_DAY *
     * USECS_PER_DAY) - timestamp;
     */
    result = ((((*tm)
        .tm_hour
        .wrapping_mul(MINS_PER_HOUR)
        .wrapping_add((*tm).tm_min))
    .wrapping_mul(SECS_PER_MINUTE)
    .wrapping_add((*tm).tm_sec) as int64)
        .wrapping_mul(USECS_PER_SEC))
    .wrapping_add(fsec as int64);

    TimeADTGetDatum(result)
}

/*
 * datetime_timestamp()
 * Convert date and time to timestamp data type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datetime_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(datetime_timestamp);
    let date: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let time: TimeADT = PG_GETARG_TIMEADT(fcinfo, 1);
    let mut result: Timestamp;

    result = date2timestamp(date);
    if !TIMESTAMP_NOT_FINITE(result) {
        result = result.wrapping_add(time);
        if !IS_VALID_TIMESTAMP(result) {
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
 * time_interval()
 * Convert time to interval data type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_interval(fcinfo: FunctionCallInfo) -> Datum {
    let time: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let result: *mut Interval;

    result = palloc_object::<Interval>();

    (*result).time = time;
    (*result).day = 0;
    (*result).month = 0;

    IntervalPGetDatum(result)
}

/*
 * interval_time()
 * Convert interval to time data type.
 *
 * This is defined as producing the fractional-day portion of the interval.
 * Therefore, we can just ignore the months field.  It is not real clear
 * what to do with negative intervals, but we choose to subtract the floor,
 * so that, say, '-2 hours' becomes '22:00:00'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_time(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(interval_time);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let mut result: TimeADT;

    if INTERVAL_NOT_FINITE(span) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("cannot convert infinite interval to time")
        );
    }

    result = (*span).time % USECS_PER_DAY;
    if result < 0 {
        result = result.wrapping_add(USECS_PER_DAY);
    }

    TimeADTGetDatum(result)
}

/*
 * time_mi_time()
 * Subtract two times to produce an interval.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_mi_time(fcinfo: FunctionCallInfo) -> Datum {
    let time1: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let time2: TimeADT = PG_GETARG_TIMEADT(fcinfo, 1);
    let result: *mut Interval;

    result = palloc_object::<Interval>();

    (*result).month = 0;
    (*result).day = 0;
    (*result).time = time1.wrapping_sub(time2);

    IntervalPGetDatum(result)
}

/*
 * time_pl_interval()
 * Add interval to time.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_pl_interval(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(time_pl_interval);
    let time: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let mut result: TimeADT;

    if INTERVAL_NOT_FINITE(span) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("cannot add infinite interval to time")
        );
    }

    result = time.wrapping_add((*span).time);
    result = result.wrapping_sub((result / USECS_PER_DAY).wrapping_mul(USECS_PER_DAY));
    if result < 0i64 {
        result = result.wrapping_add(USECS_PER_DAY);
    }

    TimeADTGetDatum(result)
}

/*
 * time_mi_interval()
 * Subtract interval from time.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_mi_interval(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(time_mi_interval);
    let time: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let mut result: TimeADT;

    if INTERVAL_NOT_FINITE(span) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("cannot subtract infinite interval from time")
        );
    }

    result = time.wrapping_sub((*span).time);
    result = result.wrapping_sub((result / USECS_PER_DAY).wrapping_mul(USECS_PER_DAY));
    if result < 0i64 {
        result = result.wrapping_add(USECS_PER_DAY);
    }

    TimeADTGetDatum(result)
}

/*
 * in_range support function for time.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_time_interval(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(in_range_time_interval);
    let val: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let base: TimeADT = PG_GETARG_TIMEADT(fcinfo, 1);
    let offset: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 2);
    let sub: bool = PG_GETARG_BOOL(fcinfo, 3);
    let less: bool = PG_GETARG_BOOL(fcinfo, 4);
    let mut sum: TimeADT = 0;

    /*
     * Like time_pl_interval/time_mi_interval, we disregard the month and day
     * fields of the offset.  So our test for negative should too.  This also
     * catches -infinity, so we only need worry about +infinity below.
     */
    if (*offset).time < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PRECEDING_OR_FOLLOWING_SIZE),
            errmsg!("invalid preceding or following size in window function")
        );
    }

    /*
     * We can't use time_pl_interval/time_mi_interval here, because their
     * wraparound behavior would give wrong (or at least undesirable) answers.
     * Fortunately the equivalent non-wrapping behavior is trivial, except
     * that adding an infinite (or very large) interval might cause integer
     * overflow.  Subtraction cannot overflow here.
     */
    if sub {
        sum = base.wrapping_sub((*offset).time);
    } else if pg_add_s64_overflow(base, (*offset).time, &raw mut sum) {
        return BoolGetDatum(less);
    }

    if less {
        BoolGetDatum(val <= sum)
    } else {
        BoolGetDatum(val >= sum)
    }
}

/*
 * time_part() and extract_time()
 * Extract specified field from time type.
 */
unsafe fn time_part_common(fcinfo: FunctionCallInfo, retnumeric: bool) -> Datum {
    pg_func!(time_part_common);
    let units: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let time: TimeADT = PG_GETARG_TIMEADT(fcinfo, 1);
    let intresult: int64;
    let mut type_: c_int;
    let mut val: c_int = 0;
    let lowunits: *mut c_char;

    lowunits =
        downcase_truncate_identifier(VARDATA_ANY(units), VARSIZE_ANY_EXHDR(units) as c_int, false);

    type_ = DecodeUnits(0, lowunits, &raw mut val);
    if type_ == UNKNOWN_FIELD {
        type_ = DecodeSpecial(0, lowunits, &raw mut val);
    }

    if type_ == UNITS {
        let mut fsec: fsec_t = 0;
        let mut tt = MaybeUninit::<pg_tm>::uninit();
        let tm: *mut pg_tm = tt.as_mut_ptr();

        time2tm(time, tm, &raw mut fsec);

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

            /*
             * DTK_TZ, DTK_TZ_MINUTE, DTK_TZ_HOUR, DTK_DAY, DTK_MONTH,
             * DTK_QUARTER, DTK_YEAR, DTK_DECADE, DTK_CENTURY, DTK_MILLENNIUM,
             * DTK_ISOYEAR and default
             */
            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unit \"%s\" not supported for type %s",
                        lowunits,
                        format_type_be(TIMEOID as Oid)
                    )
                );
                /* intresult = 0; unreachable after ERROR */
            }
        }
    } else if type_ == RESERV && val == DTK_EPOCH {
        if retnumeric {
            return NumericGetDatum(int64_div_fast_to_numeric(time, 6));
        } else {
            return Float8GetDatum(time as f64 / 1000000.0);
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "unit \"%s\" not recognized for type %s",
                lowunits,
                format_type_be(TIMEOID as Oid)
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
pub unsafe extern "C" fn time_part(fcinfo: FunctionCallInfo) -> Datum {
    time_part_common(fcinfo, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extract_time(fcinfo: FunctionCallInfo) -> Datum {
    time_part_common(fcinfo, true)
}

/*****************************************************************************
 *	 Time With Time Zone ADT
 *****************************************************************************/

/*
 * tm2timetz()
 * Convert a tm structure to a time data type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tm2timetz(
    tm: *mut pg_tm,
    fsec: fsec_t,
    tz: c_int,
    result: *mut TimeTzADT,
) -> c_int {
    (*result).time = ((((*tm)
        .tm_hour
        .wrapping_mul(MINS_PER_HOUR)
        .wrapping_add((*tm).tm_min))
    .wrapping_mul(SECS_PER_MINUTE)
    .wrapping_add((*tm).tm_sec) as int64)
        .wrapping_mul(USECS_PER_SEC))
    .wrapping_add(fsec as int64);
    (*result).zone = tz;

    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_in(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    /* #ifdef NOT_USED: Oid typelem = PG_GETARG_OID(1); */
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let escontext: *mut Node = (*fcinfo).context;
    let result: *mut TimeTzADT;
    let mut fsec: fsec_t = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut tz: c_int = 0;
    let mut nf: c_int = 0;
    let mut dterr: c_int;
    let mut workbuf: [c_char; (MAXDATELEN + 1) as usize] = [0; (MAXDATELEN + 1) as usize];
    let mut field: [*mut c_char; MAXDATEFIELDS as usize] = [null_mut(); MAXDATEFIELDS as usize];
    let mut dtype: c_int = 0;
    let mut ftype: [c_int; MAXDATEFIELDS as usize] = [0; MAXDATEFIELDS as usize];
    let mut extra = MaybeUninit::<DateTimeErrorExtra>::uninit();

    dterr = ParseDateTime(
        str,
        workbuf.as_mut_ptr(),
        size_of::<[c_char; (MAXDATELEN + 1) as usize]>(),
        field.as_mut_ptr(),
        ftype.as_mut_ptr(),
        MAXDATEFIELDS,
        &raw mut nf,
    );
    if dterr == 0 {
        dterr = DecodeTimeOnly(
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
            c"time with time zone".as_ptr(),
            escontext,
        );
        PG_RETURN_NULL!(fcinfo);
    }

    result = palloc_object::<TimeTzADT>();
    tm2timetz(tm, fsec, tz, result);
    AdjustTimeForTypmod(&raw mut (*result).time, typmod);

    TimeTzADTPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_out(fcinfo: FunctionCallInfo) -> Datum {
    let time: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let result: *mut c_char;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut fsec: fsec_t = 0;
    let mut tz: c_int = 0;
    let mut buf: [c_char; (MAXDATELEN + 1) as usize] = [0; (MAXDATELEN + 1) as usize];

    timetz2tm(time, tm, &raw mut fsec, &raw mut tz);
    EncodeTimeOnly(tm, fsec, true, tz, DateStyle, buf.as_mut_ptr());

    result = pstrdup(buf.as_ptr());
    CStringGetDatum(result)
}

/*
 *		timetz_recv			- converts external binary format to timetz
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timetz_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    /* #ifdef NOT_USED: Oid typelem = PG_GETARG_OID(1); */
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let result: *mut TimeTzADT;

    result = palloc_object::<TimeTzADT>();

    (*result).time = pq_getmsgint64(buf);

    if (*result).time < 0i64 || (*result).time > USECS_PER_DAY {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("time out of range")
        );
    }

    (*result).zone = pq_getmsgint(buf, size_of::<int32>() as c_int) as int32;

    /* Check for sane GMT displacement; see notes in datatype/timestamp.h */
    if (*result).zone <= -TZDISP_LIMIT || (*result).zone >= TZDISP_LIMIT {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TIME_ZONE_DISPLACEMENT_VALUE),
            errmsg!("time zone displacement out of range")
        );
    }

    AdjustTimeForTypmod(&raw mut (*result).time, typmod);

    TimeTzADTPGetDatum(result)
}

/*
 *		timetz_send			- converts timetz to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_send(fcinfo: FunctionCallInfo) -> Datum {
    let time: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint64(buf.as_mut_ptr(), (*time).time as uint64);
    pq_sendint32(buf.as_mut_ptr(), (*time).zone as uint32);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetztypmodin(fcinfo: FunctionCallInfo) -> Datum {
    let ta: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

    Int32GetDatum(anytime_typmodin(true, ta))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetztypmodout(fcinfo: FunctionCallInfo) -> Datum {
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 0);

    CStringGetDatum(anytime_typmodout(true, typmod))
}

/*
 * timetz2tm()
 * Convert TIME WITH TIME ZONE data type to POSIX time structure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz2tm(
    time: *mut TimeTzADT,
    tm: *mut pg_tm,
    fsec: *mut fsec_t,
    tzp: *mut c_int,
) -> c_int {
    let mut trem: TimeOffset = (*time).time;

    (*tm).tm_hour = (trem / USECS_PER_HOUR) as c_int;
    trem = trem.wrapping_sub(((*tm).tm_hour as int64).wrapping_mul(USECS_PER_HOUR));
    (*tm).tm_min = (trem / USECS_PER_MINUTE) as c_int;
    trem = trem.wrapping_sub(((*tm).tm_min as int64).wrapping_mul(USECS_PER_MINUTE));
    (*tm).tm_sec = (trem / USECS_PER_SEC) as c_int;
    *fsec = trem.wrapping_sub(((*tm).tm_sec as int64).wrapping_mul(USECS_PER_SEC)) as fsec_t;

    if !tzp.is_null() {
        *tzp = (*time).zone;
    }

    0
}

/*
 * timetz_scale()
 * Adjust time type for specified scale factor.
 * Used by PostgreSQL type system to stuff columns.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_scale(fcinfo: FunctionCallInfo) -> Datum {
    let time: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 1);
    let result: *mut TimeTzADT;

    result = palloc_object::<TimeTzADT>();

    (*result).time = (*time).time;
    (*result).zone = (*time).zone;

    AdjustTimeForTypmod(&raw mut (*result).time, typmod);

    TimeTzADTPGetDatum(result)
}

unsafe fn timetz_cmp_internal(time1: *mut TimeTzADT, time2: *mut TimeTzADT) -> c_int {
    let t1: TimeOffset;
    let t2: TimeOffset;

    /* Primary sort is by true (GMT-equivalent) time */
    t1 = (*time1)
        .time
        .wrapping_add(((*time1).zone as int64).wrapping_mul(USECS_PER_SEC));
    t2 = (*time2)
        .time
        .wrapping_add(((*time2).zone as int64).wrapping_mul(USECS_PER_SEC));

    if t1 > t2 {
        return 1;
    }
    if t1 < t2 {
        return -1;
    }

    /*
     * If same GMT time, sort by timezone; we only want to say that two
     * timetz's are equal if both the time and zone parts are equal.
     */
    if (*time1).zone > (*time2).zone {
        return 1;
    }
    if (*time1).zone < (*time2).zone {
        return -1;
    }

    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_eq(fcinfo: FunctionCallInfo) -> Datum {
    let time1: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let time2: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 1);

    BoolGetDatum(timetz_cmp_internal(time1, time2) == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_ne(fcinfo: FunctionCallInfo) -> Datum {
    let time1: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let time2: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 1);

    BoolGetDatum(timetz_cmp_internal(time1, time2) != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_lt(fcinfo: FunctionCallInfo) -> Datum {
    let time1: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let time2: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 1);

    BoolGetDatum(timetz_cmp_internal(time1, time2) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_le(fcinfo: FunctionCallInfo) -> Datum {
    let time1: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let time2: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 1);

    BoolGetDatum(timetz_cmp_internal(time1, time2) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_gt(fcinfo: FunctionCallInfo) -> Datum {
    let time1: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let time2: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 1);

    BoolGetDatum(timetz_cmp_internal(time1, time2) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_ge(fcinfo: FunctionCallInfo) -> Datum {
    let time1: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let time2: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 1);

    BoolGetDatum(timetz_cmp_internal(time1, time2) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let time1: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let time2: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 1);

    Int32GetDatum(timetz_cmp_internal(time1, time2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_hash(fcinfo: FunctionCallInfo) -> Datum {
    let key: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let mut thash: uint32;

    /*
     * To avoid any problems with padding bytes in the struct, we figure the
     * field hashes separately and XOR them.
     */
    thash = DatumGetUInt32(DirectFunctionCall1(
        hashint8,
        Int64GetDatumFast((*key).time),
    ));
    thash ^= DatumGetUInt32(hash_uint32((*key).zone as uint32));
    UInt32GetDatum(thash)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_hash_extended(fcinfo: FunctionCallInfo) -> Datum {
    let key: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let seed: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let mut thash: uint64;

    /* Same approach as timetz_hash */
    thash = DatumGetUInt64(DirectFunctionCall2(
        hashint8extended,
        Int64GetDatumFast((*key).time),
        seed,
    ));
    thash ^= DatumGetUInt64(hash_uint32_extended(
        (*key).zone as uint32,
        DatumGetInt64(seed) as uint64,
    ));
    UInt64GetDatum(thash)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_larger(fcinfo: FunctionCallInfo) -> Datum {
    let time1: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let time2: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 1);
    let result: *mut TimeTzADT;

    if timetz_cmp_internal(time1, time2) > 0 {
        result = time1;
    } else {
        result = time2;
    }
    TimeTzADTPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_smaller(fcinfo: FunctionCallInfo) -> Datum {
    let time1: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let time2: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 1);
    let result: *mut TimeTzADT;

    if timetz_cmp_internal(time1, time2) < 0 {
        result = time1;
    } else {
        result = time2;
    }
    TimeTzADTPGetDatum(result)
}

/*
 * timetz_pl_interval()
 * Add interval to timetz.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_pl_interval(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timetz_pl_interval);
    let time: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let result: *mut TimeTzADT;

    if INTERVAL_NOT_FINITE(span) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("cannot add infinite interval to time")
        );
    }

    result = palloc_object::<TimeTzADT>();

    (*result).time = (*time).time.wrapping_add((*span).time);
    (*result).time = (*result)
        .time
        .wrapping_sub(((*result).time / USECS_PER_DAY).wrapping_mul(USECS_PER_DAY));
    if (*result).time < 0i64 {
        (*result).time = (*result).time.wrapping_add(USECS_PER_DAY);
    }

    (*result).zone = (*time).zone;

    TimeTzADTPGetDatum(result)
}

/*
 * timetz_mi_interval()
 * Subtract interval from timetz.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_mi_interval(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timetz_mi_interval);
    let time: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let span: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 1);
    let result: *mut TimeTzADT;

    if INTERVAL_NOT_FINITE(span) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("cannot subtract infinite interval from time")
        );
    }

    result = palloc_object::<TimeTzADT>();

    (*result).time = (*time).time.wrapping_sub((*span).time);
    (*result).time = (*result)
        .time
        .wrapping_sub(((*result).time / USECS_PER_DAY).wrapping_mul(USECS_PER_DAY));
    if (*result).time < 0i64 {
        (*result).time = (*result).time.wrapping_add(USECS_PER_DAY);
    }

    (*result).zone = (*time).zone;

    TimeTzADTPGetDatum(result)
}

/*
 * in_range support function for timetz.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_timetz_interval(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(in_range_timetz_interval);
    let val: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let base: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 1);
    let offset: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 2);
    let sub: bool = PG_GETARG_BOOL(fcinfo, 3);
    let less: bool = PG_GETARG_BOOL(fcinfo, 4);
    let mut sum: TimeTzADT = zeroed();

    /*
     * Like timetz_pl_interval/timetz_mi_interval, we disregard the month and
     * day fields of the offset.  So our test for negative should too. This
     * also catches -infinity, so we only need worry about +infinity below.
     */
    if (*offset).time < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PRECEDING_OR_FOLLOWING_SIZE),
            errmsg!("invalid preceding or following size in window function")
        );
    }

    /*
     * We can't use timetz_pl_interval/timetz_mi_interval here, because their
     * wraparound behavior would give wrong (or at least undesirable) answers.
     * Fortunately the equivalent non-wrapping behavior is trivial, except
     * that adding an infinite (or very large) interval might cause integer
     * overflow.  Subtraction cannot overflow here.
     */
    if sub {
        sum.time = (*base).time.wrapping_sub((*offset).time);
    } else if pg_add_s64_overflow((*base).time, (*offset).time, &raw mut sum.time) {
        return BoolGetDatum(less);
    }
    sum.zone = (*base).zone;

    if less {
        BoolGetDatum(timetz_cmp_internal(val, &raw mut sum) <= 0)
    } else {
        BoolGetDatum(timetz_cmp_internal(val, &raw mut sum) >= 0)
    }
}

/*
 * overlaps_timetz() --- implements the SQL OVERLAPS operator.
 *
 * Algorithm is per SQL spec.  This is much harder than you'd think
 * because the spec requires us to deliver a non-null answer in some cases
 * where some of the inputs are null.
 */
/* the swaps of the endpoints are written as the C has them */
#[allow(clippy::manual_swap)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn overlaps_timetz(fcinfo: FunctionCallInfo) -> Datum {
    /*
     * The arguments are TimeTzADT *, but we leave them as generic Datums for
     * convenience of notation --- and to avoid dereferencing nulls.
     */
    let mut ts1: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let mut te1: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let mut ts2: Datum = PG_GETARG_DATUM(fcinfo, 2);
    let mut te2: Datum = PG_GETARG_DATUM(fcinfo, 3);
    let ts1IsNull: bool = PG_ARGISNULL(fcinfo, 0);
    let mut te1IsNull: bool = PG_ARGISNULL(fcinfo, 1);
    let ts2IsNull: bool = PG_ARGISNULL(fcinfo, 2);
    let mut te2IsNull: bool = PG_ARGISNULL(fcinfo, 3);

    /* #define TIMETZ_GT(t1,t2) DatumGetBool(DirectFunctionCall2(timetz_gt,t1,t2)) */
    unsafe fn TIMETZ_GT(t1: Datum, t2: Datum) -> bool {
        DatumGetBool(DirectFunctionCall2(timetz_gt, t1, t2))
    }
    /* #define TIMETZ_LT(t1,t2) DatumGetBool(DirectFunctionCall2(timetz_lt,t1,t2)) */
    unsafe fn TIMETZ_LT(t1: Datum, t2: Datum) -> bool {
        DatumGetBool(DirectFunctionCall2(timetz_lt, t1, t2))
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
        if TIMETZ_GT(ts1, te1) {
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
        if TIMETZ_GT(ts2, te2) {
            let tt: Datum = ts2;

            ts2 = te2;
            te2 = tt;
        }
    }

    /*
     * At this point neither ts1 nor ts2 is null, so we can consider three
     * cases: ts1 > ts2, ts1 < ts2, ts1 = ts2
     */
    if TIMETZ_GT(ts1, ts2) {
        /*
         * This case is ts1 < te2 OR te1 < te2, which may look redundant but
         * in the presence of nulls it's not quite completely so.
         */
        if te2IsNull {
            PG_RETURN_NULL!(fcinfo);
        }
        if TIMETZ_LT(ts1, te2) {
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
    } else if TIMETZ_LT(ts1, ts2) {
        /* This case is ts2 < te1 OR te2 < te1 */
        if te1IsNull {
            PG_RETURN_NULL!(fcinfo);
        }
        if TIMETZ_LT(ts2, te1) {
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
         * rather silly way of saying "true if both are nonnull, else null".
         */
        if te1IsNull || te2IsNull {
            PG_RETURN_NULL!(fcinfo);
        }
        BoolGetDatum(true)
    }

    /* #undef TIMETZ_GT, TIMETZ_LT: the functions are local to this one */
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_time(fcinfo: FunctionCallInfo) -> Datum {
    let timetz: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 0);
    let result: TimeADT;

    /* swallow the time zone and just return the time */
    result = (*timetz).time;

    TimeADTGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time_timetz(fcinfo: FunctionCallInfo) -> Datum {
    let time: TimeADT = PG_GETARG_TIMEADT(fcinfo, 0);
    let result: *mut TimeTzADT;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut fsec: fsec_t = 0;
    let tz: c_int;

    GetCurrentDateTime(tm);
    time2tm(time, tm, &raw mut fsec);
    tz = DetermineTimeZoneOffset(tm, session_timezone);

    result = palloc_object::<TimeTzADT>();

    (*result).time = time;
    (*result).zone = tz;

    TimeTzADTPGetDatum(result)
}

/*
 * timestamptz_timetz()
 * Convert timestamp to timetz data type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_timetz(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamptz_timetz);
    /* PG_GETARG_TIMESTAMP, as the C has it */
    let timestamp: TimestampTz = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let result: *mut TimeTzADT;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tm: *mut pg_tm = tt.as_mut_ptr();
    let mut tz: c_int = 0;
    let mut fsec: fsec_t = 0;

    if TIMESTAMP_NOT_FINITE(timestamp) {
        PG_RETURN_NULL!(fcinfo);
    }

    if timestamp2tm(
        timestamp,
        &raw mut tz,
        tm,
        &raw mut fsec,
        null_mut(),
        null_mut(),
    ) != 0
    {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    result = palloc_object::<TimeTzADT>();

    tm2timetz(tm, fsec, tz, result);

    TimeTzADTPGetDatum(result)
}

/*
 * datetimetz_timestamptz()
 * Convert date and timetz to timestamp with time zone data type.
 * Timestamp is stored in GMT, so add the time zone
 * stored with the timetz to the result.
 * - thomas 2000-03-10
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datetimetz_timestamptz(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(datetimetz_timestamptz);
    let date: DateADT = PG_GETARG_DATEADT(fcinfo, 0);
    let time: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 1);
    let mut result: TimestampTz = 0;

    if DATE_IS_NOBEGIN(date) {
        TIMESTAMP_NOBEGIN(&raw mut result);
    } else if DATE_IS_NOEND(date) {
        TIMESTAMP_NOEND(&raw mut result);
    } else {
        /*
         * Date's range is wider than timestamp's, so check for boundaries.
         * Since dates have the same minimum values as timestamps, only upper
         * boundary need be checked for overflow.
         */
        if date >= (TIMESTAMP_END_JULIAN - POSTGRES_EPOCH_JDATE) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("date out of range for timestamp")
            );
        }
        result = (date as int64)
            .wrapping_mul(USECS_PER_DAY)
            .wrapping_add((*time).time)
            .wrapping_add(((*time).zone as int64).wrapping_mul(USECS_PER_SEC));

        /*
         * Since it is possible to go beyond allowed timestamptz range because
         * of time zone, check for allowed timestamp range after adding tz.
         */
        if !IS_VALID_TIMESTAMP(result) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("date out of range for timestamp")
            );
        }
    }

    /* PG_RETURN_TIMESTAMP, as the C has it */
    TimestampGetDatum(result)
}

/*
 * timetz_part() and extract_timetz()
 * Extract specified field from time type.
 */
unsafe fn timetz_part_common(fcinfo: FunctionCallInfo, retnumeric: bool) -> Datum {
    pg_func!(timetz_part_common);
    let units: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let time: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 1);
    let intresult: int64;
    let mut type_: c_int;
    let mut val: c_int = 0;
    let lowunits: *mut c_char;

    lowunits =
        downcase_truncate_identifier(VARDATA_ANY(units), VARSIZE_ANY_EXHDR(units) as c_int, false);

    type_ = DecodeUnits(0, lowunits, &raw mut val);
    if type_ == UNKNOWN_FIELD {
        type_ = DecodeSpecial(0, lowunits, &raw mut val);
    }

    if type_ == UNITS {
        let mut tz: c_int = 0;
        let mut fsec: fsec_t = 0;
        let mut tt = MaybeUninit::<pg_tm>::uninit();
        let tm: *mut pg_tm = tt.as_mut_ptr();

        timetz2tm(time, tm, &raw mut fsec, &raw mut tz);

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

            /*
             * DTK_DAY, DTK_MONTH, DTK_QUARTER, DTK_YEAR, DTK_DECADE,
             * DTK_CENTURY, DTK_MILLENNIUM and default
             */
            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unit \"%s\" not supported for type %s",
                        lowunits,
                        format_type_be(TIMETZOID as Oid)
                    )
                );
                /* intresult = 0; unreachable after ERROR */
            }
        }
    } else if type_ == RESERV && val == DTK_EPOCH {
        if retnumeric {
            /*---
             * time->time / 1'000'000 + time->zone
             * = (time->time + time->zone * 1'000'000) / 1'000'000
             */
            return NumericGetDatum(int64_div_fast_to_numeric(
                (*time)
                    .time
                    .wrapping_add(((*time).zone as int64).wrapping_mul(1000000i64)),
                6,
            ));
        } else {
            return Float8GetDatum((*time).time as f64 / 1000000.0 + (*time).zone as f64);
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "unit \"%s\" not recognized for type %s",
                lowunits,
                format_type_be(TIMETZOID as Oid)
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
pub unsafe extern "C" fn timetz_part(fcinfo: FunctionCallInfo) -> Datum {
    timetz_part_common(fcinfo, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn extract_timetz(fcinfo: FunctionCallInfo) -> Datum {
    timetz_part_common(fcinfo, true)
}

/*
 * timetz_zone()
 * Encode time with time zone type with specified time zone.
 * Applies DST rules as of the transaction start time.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_zone(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timetz_zone);
    let zone: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let t: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 1);
    let result: *mut TimeTzADT;
    let mut tz: c_int = 0;
    let mut tzname: [c_char; (TZ_STRLEN_MAX + 1) as usize] = [0; (TZ_STRLEN_MAX + 1) as usize];
    let type_: c_int;
    let mut val: c_int = 0;
    let mut tzp: *mut pg_tz = null_mut();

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
    } else if type_ == TZNAME_DYNTZ {
        /* dynamic-offset abbreviation, resolve using transaction start time */
        let now: TimestampTz = GetCurrentTransactionStartTimestamp();
        let mut isdst: c_int = 0;

        tz = DetermineTimeZoneAbbrevOffsetTS(now, tzname.as_ptr(), tzp, &raw mut isdst);
    } else {
        /* Get the offset-from-GMT that is valid now for the zone name */
        let now: TimestampTz = GetCurrentTransactionStartTimestamp();
        /* struct pg_tm tm, filled by timestamp2tm() */
        let mut tm = MaybeUninit::<pg_tm>::uninit();
        let mut fsec: fsec_t = 0;

        if timestamp2tm(
            now,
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
    }

    result = palloc_object::<TimeTzADT>();

    (*result).time = (*t)
        .time
        .wrapping_add(((*t).zone.wrapping_sub(tz) as int64).wrapping_mul(USECS_PER_SEC));
    /* C99 modulo has the wrong sign convention for negative input */
    while (*result).time < 0i64 {
        (*result).time = (*result).time.wrapping_add(USECS_PER_DAY);
    }
    if (*result).time >= USECS_PER_DAY {
        (*result).time %= USECS_PER_DAY;
    }

    (*result).zone = tz;

    TimeTzADTPGetDatum(result)
}

/*
 * timetz_izone()
 * Encode time with time zone type with specified time interval as time zone.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_izone(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timetz_izone);
    let zone: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let time: *mut TimeTzADT = PG_GETARG_TIMETZADT_P(fcinfo, 1);
    let result: *mut TimeTzADT;
    let tz: c_int;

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

    tz = ((*zone).time / USECS_PER_SEC).wrapping_neg() as c_int;

    result = palloc_object::<TimeTzADT>();

    (*result).time = (*time)
        .time
        .wrapping_add(((*time).zone.wrapping_sub(tz) as int64).wrapping_mul(USECS_PER_SEC));
    /* C99 modulo has the wrong sign convention for negative input */
    while (*result).time < 0i64 {
        (*result).time = (*result).time.wrapping_add(USECS_PER_DAY);
    }
    if (*result).time >= USECS_PER_DAY {
        (*result).time %= USECS_PER_DAY;
    }

    (*result).zone = tz;

    TimeTzADTPGetDatum(result)
}

/*
 * timetz_at_local()
 *
 * Unlike for timestamp[tz]_at_local, the type for timetz does not flip between
 * time with/without time zone, so we cannot just call the conversion function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timetz_at_local(fcinfo: FunctionCallInfo) -> Datum {
    let time: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let tzn: *const c_char = pg_get_timezone_name(session_timezone);
    let zone: Datum = PointerGetDatum(cstring_to_text(tzn));

    DirectFunctionCall2(timetz_zone, zone, time)
}

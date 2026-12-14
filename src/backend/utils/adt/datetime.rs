/*-------------------------------------------------------------------------
 *
 * datetime.rs
 *	  Support functions for date/time types.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/datetime.rs
 *
 * Ported from datetime.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_double, c_int, c_long, c_uchar, c_uint};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};
use core::ptr::{null, null_mut};

use pg_sys::libc::{
    ERANGE, INT_MAX, INT_MIN, abs, atoi, errno, floor, isnan, ispunct, memcpy, memset, rint,
    strcat, strchr, strcmp, strcpy, strlen, strncmp, strspn, strtod,
};
use pg_sys::*;

pg_check_decl!(date2j(_, _, _));
pg_check_decl!(j2date(_, _, _, _));
pg_check_decl!(j2day(_));
pg_check_decl!(GetCurrentDateTime(_));
pg_check_decl!(GetCurrentTimeUsec(_, _, _));
pg_check_decl!(ParseDateTime(_, _, _, _, _, _, _));
pg_check_decl!(DecodeDateTime(_, _, _, _, _, _, _, _));
pg_check_decl!(DetermineTimeZoneOffset(_, _));
pg_check_decl!(DetermineTimeZoneAbbrevOffset(_, _, _));
pg_check_decl!(DetermineTimeZoneAbbrevOffsetTS(_, _, _, _));
pg_check_decl!(DecodeTimeOnly(_, _, _, _, _, _, _, _));
pg_check_decl!(ValidateDate(_, _, _, _, _));
pg_check_decl!(DecodeTimezone(_, _));
pg_check_decl!(DecodeTimezoneAbbrev(_, _, _, _, _, _));
pg_check_decl!(ClearTimeZoneAbbrevCache());
pg_check_decl!(DecodeSpecial(_, _, _));
pg_check_decl!(DecodeTimezoneName(_, _, _));
pg_check_decl!(DecodeTimezoneNameToTz(_));
pg_check_decl!(DecodeTimezoneAbbrevPrefix(_, _, _));
pg_check_decl!(DecodeInterval(_, _, _, _, _, _));
pg_check_decl!(DecodeISO8601Interval(_, _, _));
pg_check_decl!(DecodeUnits(_, _, _));
pg_check_decl!(DateTimeParseError(_, _, _, _, _));
pg_check_decl!(EncodeDateOnly(_, _, _));
pg_check_decl!(EncodeTimeOnly(_, _, _, _, _, _));
pg_check_decl!(EncodeDateTime(_, _, _, _, _, _, _));
pg_check_decl!(EncodeInterval(_, _, _));
pg_check_decl!(CheckDateTokenTables());
pg_check_decl!(TemporalSimplify(_, _));
pg_check_decl!(ConvertTimeZoneAbbrevs(_, _));
pg_check_decl!(InstallTimeZoneAbbrevs(_));
pg_check_decl!(pg_timezone_abbrevs_zone(_));
pg_check_decl!(pg_timezone_abbrevs_abbrevs(_));
pg_check_decl!(pg_timezone_names(_));

/*
 * PERF: the C calls the <ctype.h> classification functions, which C
 * compilers expand inline; here each was a call into the C library.  These
 * answer the cases whose answer is the same in every locale without the
 * call, and ask the C library about everything else.  Every caller only
 * tests the result for zero.
 *	- isdigit: the decimal digits are '0'..'9' in every locale (C standard);
 *	  bytes above 0x7f are left to the C library, which on some systems
 *	  takes them for characters of the locale.
 *	- isalpha, isalnum: 'A'..'Z' and 'a'..'z' are in upper or lower, hence
 *	  alpha, in every locale (POSIX); digit and alpha are disjoint.
 *	- isspace: space has nothing in common with alpha and digit (POSIX).
 */
#[inline(always)]
unsafe fn isdigit(c: c_int) -> c_int {
    if (0..0x80).contains(&c) {
        return (c >= b'0' as c_int && c <= b'9' as c_int) as c_int;
    }
    pg_sys::libc::isdigit(c)
}

#[inline(always)]
fn dt_ascii_alpha(c: c_int) -> bool {
    (c >= b'a' as c_int && c <= b'z' as c_int) || (c >= b'A' as c_int && c <= b'Z' as c_int)
}

#[inline(always)]
unsafe fn isalpha(c: c_int) -> c_int {
    if dt_ascii_alpha(c) {
        return 1;
    }
    if c >= b'0' as c_int && c <= b'9' as c_int {
        return 0;
    }
    pg_sys::libc::isalpha(c)
}

#[inline(always)]
unsafe fn isalnum(c: c_int) -> c_int {
    if dt_ascii_alpha(c) || (c >= b'0' as c_int && c <= b'9' as c_int) {
        return 1;
    }
    pg_sys::libc::isalnum(c)
}

#[inline(always)]
unsafe fn isspace(c: c_int) -> c_int {
    if dt_ascii_alpha(c) || (c >= b'0' as c_int && c <= b'9' as c_int) {
        return 0;
    }
    pg_sys::libc::isspace(c)
}

/*
 * PERF: the date/time parsers below call strtoint(), which is strtol()
 * from the C library clamped to int.  Their fields are mostly short runs of
 * ASCII digits.  For such a string, starting with a digit and with at most
 * nine digits before the first non-digit, strtol() in base 10 skips no
 * white space, reads no sign, stops at the first non-digit (every C library
 * takes only '0'..'9' as decimal digits), cannot overflow an int and leaves
 * errno alone; this returns the same value and end pointer without the
 * call.  Every other string goes to strtoint().
 */
#[inline(always)]
unsafe fn dt_strtoint(str: *const c_char, endptr: *mut *mut c_char, base: c_int) -> c_int {
    if base == 10 && !endptr.is_null() {
        let mut p: *const u8 = str as *const u8;
        let mut val: c_int = 0;
        let mut n: c_int = 0;

        while n < 9 && (*p).is_ascii_digit() {
            val = val * 10 + (*p - b'0') as c_int;
            p = p.add(1);
            n += 1;
        }
        if n > 0 && !(*p).is_ascii_digit() {
            *endptr = p as *mut c_char;
            return val;
        }
    }
    strtoint(str, endptr, base)
}

/*
 * PERF: the same for strtoi64() (strtol() or strtoll()): at most eighteen
 * digits cannot overflow an int64.
 */
#[inline(always)]
unsafe fn dt_strtoi64(str: *const c_char, endptr: *mut *mut c_char, base: c_int) -> int64 {
    if base == 10 && !endptr.is_null() {
        let mut p: *const u8 = str as *const u8;
        let mut val: int64 = 0;
        let mut n: c_int = 0;

        while n < 18 && (*p).is_ascii_digit() {
            val = val * 10 + (*p - b'0') as int64;
            p = p.add(1);
            n += 1;
        }
        if n > 0 && !(*p).is_ascii_digit() {
            *endptr = p as *mut c_char;
            return val;
        }
    }
    strtoi64(str, endptr, base)
}

/*
 * The C declares its static functions here, before their definitions.  Rust
 * needs no forward declarations: DecodeNumber, DecodeNumberField,
 * DecodeTimeCommon, DecodeTime, DecodeTimeForInterval, datebsearch,
 * DecodeDate, AppendSeconds, int64_multiply_add, AdjustFractMicroseconds,
 * AdjustFractDays, AdjustFractYears, AdjustMicroseconds, AdjustDays,
 * AdjustMonths, AdjustYears, DetermineTimeZoneOffsetInternal,
 * DetermineTimeZoneAbbrevOffsetInternal and FetchDynamicTimeZone.
 */

#[unsafe(no_mangle)]
pub static day_tab: [[c_int; 13]; 2] = [
    [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31, 0],
    [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31, 0],
];

/*
 * The C's months[] and days[] are arrays of pointers to string literals.  A
 * Rust static must be Sync, which an array of raw pointers is not by
 * default; each pointer here points to a string literal (or is NULL) and
 * nothing writes through it.  The wrapper is transparent, so the exported
 * table has the layout of the C array.
 */
#[repr(transparent)]
pub struct ConstNames<const N: usize>([*const c_char; N]);

unsafe impl<const N: usize> Sync for ConstNames<N> {}

#[unsafe(no_mangle)]
pub static months: ConstNames<13> = ConstNames([
    c"Jan".as_ptr(),
    c"Feb".as_ptr(),
    c"Mar".as_ptr(),
    c"Apr".as_ptr(),
    c"May".as_ptr(),
    c"Jun".as_ptr(),
    c"Jul".as_ptr(),
    c"Aug".as_ptr(),
    c"Sep".as_ptr(),
    c"Oct".as_ptr(),
    c"Nov".as_ptr(),
    c"Dec".as_ptr(),
    null(),
]);

#[unsafe(no_mangle)]
pub static days: ConstNames<8> = ConstNames([
    c"Sunday".as_ptr(),
    c"Monday".as_ptr(),
    c"Tuesday".as_ptr(),
    c"Wednesday".as_ptr(),
    c"Thursday".as_ptr(),
    c"Friday".as_ptr(),
    c"Saturday".as_ptr(),
    null(),
]);

/*
 * datetime.h declares `extern PGDLLIMPORT const int day_tab[2][13];`,
 * `extern PGDLLIMPORT const char *const months[];` and
 * `extern PGDLLIMPORT const char *const days[];`.  The exports must have the
 * types bindgen gives those declarations.
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const [[c_int; 13]; 2]; 2] = [&raw const pg_sys::day_tab, &raw const day_tab];
        let _: *const [*const c_char; 0] = &raw const pg_sys::months;
        let _: *const [*const c_char; 13] = &raw const months.0;
        let _: *const [*const c_char; 0] = &raw const pg_sys::days;
        let _: *const [*const c_char; 8] = &raw const days.0;
    }
};

/*****************************************************************************
 *	 PRIVATE ROUTINES														 *
 *****************************************************************************/

/*
 * One entry of a keyword table: the C's `{token, type, value}` initializer.
 * As in the C, the token is a string literal copied into the
 * TOKMAXLEN + 1 byte array and NUL-padded.  A token that would not fit with
 * its NUL fails the build (the C compiler rejects such an initializer too).
 */
const fn tk(token: &CStr, type_: c_int, value: c_int) -> datetkn {
    let bytes = token.to_bytes();
    let mut tok: [c_char; (TOKMAXLEN + 1) as usize] = [0; (TOKMAXLEN + 1) as usize];
    let mut i = 0;

    assert!(
        bytes.len() <= TOKMAXLEN as usize,
        "token longer than TOKMAXLEN"
    );
    while i < bytes.len() {
        tok[i] = bytes[i] as c_char;
        i += 1;
    }
    datetkn {
        token: tok,
        type_: type_ as c_char,
        value: value as int32,
    }
}

/*
 * datetktbl holds date/time keywords.
 *
 * Note that this table must be strictly alphabetically ordered to allow an
 * O(ln(N)) search algorithm to be used.
 *
 * The token field must be NUL-terminated; we truncate entries to TOKMAXLEN
 * characters to fit.
 *
 * The static table contains no TZ, DTZ, or DYNTZ entries; rather those
 * are loaded from configuration files and stored in zoneabbrevtbl, whose
 * abbrevs[] field has the same format as the static datetktbl.
 */
static datetktbl: [datetkn; 72] = [
    /* token, type, value */
    tk(c"+infinity", RESERV, DTK_LATE), /* same as "infinity" */
    tk(EARLY, RESERV, DTK_EARLY),       /* "-infinity" reserved for "early time" */
    tk(DA_D, ADBC, AD),                 /* "ad" for years > 0 */
    tk(c"allballs", RESERV, DTK_ZULU),  /* 00:00:00 */
    tk(c"am", AMPM, AM),
    tk(c"apr", MONTH, 4),
    tk(c"april", MONTH, 4),
    tk(c"at", IGNORE_DTF, 0), /* "at" (throwaway) */
    tk(c"aug", MONTH, 8),
    tk(c"august", MONTH, 8),
    tk(DB_C, ADBC, BC),       /* "bc" for years <= 0 */
    tk(c"d", UNITS, DTK_DAY), /* "day of month" for ISO input */
    tk(c"dec", MONTH, 12),
    tk(c"december", MONTH, 12),
    tk(c"dow", UNITS, DTK_DOW), /* day of week */
    tk(c"doy", UNITS, DTK_DOY), /* day of year */
    tk(c"dst", DTZMOD, SECS_PER_HOUR),
    tk(EPOCH, RESERV, DTK_EPOCH), /* "epoch" reserved for system epoch time */
    tk(c"feb", MONTH, 2),
    tk(c"february", MONTH, 2),
    tk(c"fri", DOW, 5),
    tk(c"friday", DOW, 5),
    tk(c"h", UNITS, DTK_HOUR),          /* "hour" */
    tk(LATE, RESERV, DTK_LATE),         /* "infinity" reserved for "late time" */
    tk(c"isodow", UNITS, DTK_ISODOW),   /* ISO day of week, Sunday == 7 */
    tk(c"isoyear", UNITS, DTK_ISOYEAR), /* year in terms of the ISO week date */
    tk(c"j", UNITS, DTK_JULIAN),
    tk(c"jan", MONTH, 1),
    tk(c"january", MONTH, 1),
    tk(c"jd", UNITS, DTK_JULIAN),
    tk(c"jul", MONTH, 7),
    tk(c"julian", UNITS, DTK_JULIAN),
    tk(c"july", MONTH, 7),
    tk(c"jun", MONTH, 6),
    tk(c"june", MONTH, 6),
    tk(c"m", UNITS, DTK_MONTH), /* "month" for ISO input */
    tk(c"mar", MONTH, 3),
    tk(c"march", MONTH, 3),
    tk(c"may", MONTH, 5),
    tk(c"mm", UNITS, DTK_MINUTE), /* "minute" for ISO input */
    tk(c"mon", DOW, 1),
    tk(c"monday", DOW, 1),
    tk(c"nov", MONTH, 11),
    tk(c"november", MONTH, 11),
    tk(NOW, RESERV, DTK_NOW), /* current transaction time */
    tk(c"oct", MONTH, 10),
    tk(c"october", MONTH, 10),
    tk(c"on", IGNORE_DTF, 0), /* "on" (throwaway) */
    tk(c"pm", AMPM, PM),
    tk(c"s", UNITS, DTK_SECOND), /* "seconds" for ISO input */
    tk(c"sat", DOW, 6),
    tk(c"saturday", DOW, 6),
    tk(c"sep", MONTH, 9),
    tk(c"sept", MONTH, 9),
    tk(c"september", MONTH, 9),
    tk(c"sun", DOW, 0),
    tk(c"sunday", DOW, 0),
    tk(c"t", ISOTIME, DTK_TIME), /* Filler for ISO time fields */
    tk(c"thu", DOW, 4),
    tk(c"thur", DOW, 4),
    tk(c"thurs", DOW, 4),
    tk(c"thursday", DOW, 4),
    tk(TODAY, RESERV, DTK_TODAY),       /* midnight */
    tk(TOMORROW, RESERV, DTK_TOMORROW), /* tomorrow midnight */
    tk(c"tue", DOW, 2),
    tk(c"tues", DOW, 2),
    tk(c"tuesday", DOW, 2),
    tk(c"wed", DOW, 3),
    tk(c"wednesday", DOW, 3),
    tk(c"weds", DOW, 3),
    tk(c"y", UNITS, DTK_YEAR),            /* "year" for ISO input */
    tk(YESTERDAY, RESERV, DTK_YESTERDAY), /* yesterday midnight */
];

const szdatetktbl: c_int = datetktbl.len() as c_int;

/*
 * deltatktbl: same format as datetktbl, but holds keywords used to represent
 * time units (eg, for intervals, and for EXTRACT).
 */
static deltatktbl: [datetkn; 61] = [
    /* token, type, value */
    tk(c"@", IGNORE_DTF, 0),                 /* postgres relative prefix */
    tk(DAGO, AGO, 0),                        /* "ago" indicates negative time offset */
    tk(c"c", UNITS, DTK_CENTURY),            /* "century" relative */
    tk(c"cent", UNITS, DTK_CENTURY),         /* "century" relative */
    tk(c"centuries", UNITS, DTK_CENTURY),    /* "centuries" relative */
    tk(DCENTURY, UNITS, DTK_CENTURY),        /* "century" relative */
    tk(c"d", UNITS, DTK_DAY),                /* "day" relative */
    tk(DDAY, UNITS, DTK_DAY),                /* "day" relative */
    tk(c"days", UNITS, DTK_DAY),             /* "days" relative */
    tk(c"dec", UNITS, DTK_DECADE),           /* "decade" relative */
    tk(DDECADE, UNITS, DTK_DECADE),          /* "decade" relative */
    tk(c"decades", UNITS, DTK_DECADE),       /* "decades" relative */
    tk(c"decs", UNITS, DTK_DECADE),          /* "decades" relative */
    tk(c"h", UNITS, DTK_HOUR),               /* "hour" relative */
    tk(DHOUR, UNITS, DTK_HOUR),              /* "hour" relative */
    tk(c"hours", UNITS, DTK_HOUR),           /* "hours" relative */
    tk(c"hr", UNITS, DTK_HOUR),              /* "hour" relative */
    tk(c"hrs", UNITS, DTK_HOUR),             /* "hours" relative */
    tk(c"m", UNITS, DTK_MINUTE),             /* "minute" relative */
    tk(c"microsecon", UNITS, DTK_MICROSEC),  /* "microsecond" relative */
    tk(c"mil", UNITS, DTK_MILLENNIUM),       /* "millennium" relative */
    tk(c"millennia", UNITS, DTK_MILLENNIUM), /* "millennia" relative */
    tk(DMILLENNIUM, UNITS, DTK_MILLENNIUM),  /* "millennium" relative */
    tk(c"millisecon", UNITS, DTK_MILLISEC),  /* relative */
    tk(c"mils", UNITS, DTK_MILLENNIUM),      /* "millennia" relative */
    tk(c"min", UNITS, DTK_MINUTE),           /* "minute" relative */
    tk(c"mins", UNITS, DTK_MINUTE),          /* "minutes" relative */
    tk(DMINUTE, UNITS, DTK_MINUTE),          /* "minute" relative */
    tk(c"minutes", UNITS, DTK_MINUTE),       /* "minutes" relative */
    tk(c"mon", UNITS, DTK_MONTH),            /* "months" relative */
    tk(c"mons", UNITS, DTK_MONTH),           /* "months" relative */
    tk(DMONTH, UNITS, DTK_MONTH),            /* "month" relative */
    tk(c"months", UNITS, DTK_MONTH),
    tk(c"ms", UNITS, DTK_MILLISEC),
    tk(c"msec", UNITS, DTK_MILLISEC),
    tk(DMILLISEC, UNITS, DTK_MILLISEC),
    tk(c"mseconds", UNITS, DTK_MILLISEC),
    tk(c"msecs", UNITS, DTK_MILLISEC),
    tk(c"qtr", UNITS, DTK_QUARTER),   /* "quarter" relative */
    tk(DQUARTER, UNITS, DTK_QUARTER), /* "quarter" relative */
    tk(c"s", UNITS, DTK_SECOND),
    tk(c"sec", UNITS, DTK_SECOND),
    tk(DSECOND, UNITS, DTK_SECOND),
    tk(c"seconds", UNITS, DTK_SECOND),
    tk(c"secs", UNITS, DTK_SECOND),
    tk(DTIMEZONE, UNITS, DTK_TZ),            /* "timezone" time offset */
    tk(c"timezone_h", UNITS, DTK_TZ_HOUR),   /* timezone hour units */
    tk(c"timezone_m", UNITS, DTK_TZ_MINUTE), /* timezone minutes units */
    tk(c"us", UNITS, DTK_MICROSEC),          /* "microsecond" relative */
    tk(c"usec", UNITS, DTK_MICROSEC),        /* "microsecond" relative */
    tk(DMICROSEC, UNITS, DTK_MICROSEC),      /* "microsecond" relative */
    tk(c"useconds", UNITS, DTK_MICROSEC),    /* "microseconds" relative */
    tk(c"usecs", UNITS, DTK_MICROSEC),       /* "microseconds" relative */
    tk(c"w", UNITS, DTK_WEEK),               /* "week" relative */
    tk(DWEEK, UNITS, DTK_WEEK),              /* "week" relative */
    tk(c"weeks", UNITS, DTK_WEEK),           /* "weeks" relative */
    tk(c"y", UNITS, DTK_YEAR),               /* "year" relative */
    tk(DYEAR, UNITS, DTK_YEAR),              /* "year" relative */
    tk(c"years", UNITS, DTK_YEAR),           /* "years" relative */
    tk(c"yr", UNITS, DTK_YEAR),              /* "year" relative */
    tk(c"yrs", UNITS, DTK_YEAR),             /* "years" relative */
];

const szdeltatktbl: c_int = deltatktbl.len() as c_int;

static mut zoneabbrevtbl: *mut TimeZoneAbbrevTable = null_mut();

/* Caches of recent lookup results in the above tables */

static mut datecache: [*const datetkn; MAXDATEFIELDS as usize] = [null(); MAXDATEFIELDS as usize];

static mut deltacache: [*const datetkn; MAXDATEFIELDS as usize] = [null(); MAXDATEFIELDS as usize];

/* Cache for results of timezone abbreviation lookups */

#[repr(C)]
#[derive(Copy, Clone)]
struct TzAbbrevCache {
    abbrev: [c_char; (TOKMAXLEN + 1) as usize], /* always NUL-terminated */
    ftype: c_char,                              /* TZ, DTZ, or DYNTZ */
    offset: c_int,                              /* GMT offset, if fixed-offset */
    tz: *mut pg_tz,                             /* relevant zone, if variable-offset */
}

static mut tzabbrevcache: [TzAbbrevCache; MAXDATEFIELDS as usize] = [TzAbbrevCache {
    abbrev: [0; (TOKMAXLEN + 1) as usize],
    ftype: 0,
    offset: 0,
    tz: null_mut(),
}; MAXDATEFIELDS as usize];

/*
 * Calendar time to Julian date conversions.
 * Julian date is commonly used in astronomical applications,
 *	since it is numerically accurate and computationally simple.
 * The algorithms here will accurately convert between Julian day
 *	and calendar date for all non-negative Julian days
 *	(i.e. from Nov 24, -4713 on).
 *
 * Rewritten to eliminate overflow problems. This now allows the
 * routines to work correctly for all Julian day counts from
 * 0 to 2147483647	(Nov 24, -4713 to Jun 3, 5874898) assuming
 * a 32-bit integer. Longer types should also work to the limits
 * of their precision.
 *
 * Actually, date2j() will work sanely, in the sense of producing
 * valid negative Julian dates, significantly before Nov 24, -4713.
 * We rely on it to do so back to Nov 1, -4713; see IS_VALID_JULIAN()
 * and associated commentary in timestamp.h.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn date2j(mut year: c_int, mut month: c_int, day: c_int) -> c_int {
    let mut julian: c_int;
    let century: c_int;

    if month > 2 {
        month = month.wrapping_add(1);
        year = year.wrapping_add(4800);
    } else {
        month = month.wrapping_add(13);
        year = year.wrapping_add(4799);
    }

    century = year / 100;
    julian = year.wrapping_mul(365).wrapping_sub(32167);
    julian = julian.wrapping_add((year / 4).wrapping_sub(century).wrapping_add(century / 4));
    julian = julian.wrapping_add((7834_i32.wrapping_mul(month) / 256).wrapping_add(day));

    julian
} /* date2j() */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn j2date(jd: c_int, year: *mut c_int, month: *mut c_int, day: *mut c_int) {
    let mut julian: c_uint;
    let mut quad: c_uint;
    let extra: c_uint;
    let mut y: c_int;

    julian = jd as c_uint;
    julian = julian.wrapping_add(32044);
    quad = julian / 146097;
    extra = (julian.wrapping_sub(quad.wrapping_mul(146097)))
        .wrapping_mul(4)
        .wrapping_add(3);
    julian = julian.wrapping_add(
        60_u32
            .wrapping_add(quad.wrapping_mul(3))
            .wrapping_add(extra / 146097),
    );
    quad = julian / 1461;
    julian = julian.wrapping_sub(quad.wrapping_mul(1461));
    y = (julian.wrapping_mul(4) / 1461) as c_int;
    julian = (if y != 0 {
        (julian.wrapping_add(305)) % 365
    } else {
        (julian.wrapping_add(306)) % 366
    })
    .wrapping_add(123);
    y = (y as c_uint).wrapping_add(quad.wrapping_mul(4)) as c_int;
    *year = y.wrapping_sub(4800);
    quad = julian.wrapping_mul(2141) / 65536;
    *day = julian.wrapping_sub(7834_u32.wrapping_mul(quad) / 256) as c_int;
    *month = ((quad.wrapping_add(10)) % MONTHS_PER_YEAR as c_uint).wrapping_add(1) as c_int;
} /* j2date() */

/*
 * j2day - convert Julian date to day-of-week (0..6 == Sun..Sat)
 *
 * Note: various places use the locution j2day(date - 1) to produce a
 * result according to the convention 0..6 = Mon..Sun.  This is a bit of
 * a crock, but will work as long as the computation here is just a modulo.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn j2day(mut date: c_int) -> c_int {
    date = date.wrapping_add(1);
    date %= 7;
    /* Cope if division truncates towards zero, as it probably does */
    if date < 0 {
        date += 7;
    }

    date
} /* j2day() */

/*
 * GetCurrentDateTime()
 *
 * Get the transaction start time ("now()") broken down as a struct pg_tm,
 * converted according to the session timezone setting.
 *
 * This is just a convenience wrapper for GetCurrentTimeUsec, to cover the
 * case where caller doesn't need either fractional seconds or tz offset.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCurrentDateTime(tm: *mut pg_tm) {
    let mut fsec: fsec_t = 0;

    GetCurrentTimeUsec(tm, &raw mut fsec, null_mut());
}

/*
 * GetCurrentTimeUsec()
 *
 * Get the transaction start time ("now()") broken down as a struct pg_tm,
 * including fractional seconds and timezone offset.  The time is converted
 * according to the session timezone setting.
 *
 * Callers may pass tzp = NULL if they don't need the offset, but this does
 * not affect the conversion behavior (unlike timestamp2tm()).
 *
 * Internally, we cache the result, since this could be called many times
 * in a transaction, within which now() doesn't change.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCurrentTimeUsec(tm: *mut pg_tm, fsec: *mut fsec_t, tzp: *mut c_int) {
    pg_func!(GetCurrentTimeUsec);
    let cur_ts: TimestampTz = GetCurrentTransactionStartTimestamp();

    /*
     * The cache key must include both current time and current timezone.  By
     * representing the timezone by just a pointer, we're assuming that
     * distinct timezone settings could never have the same pointer value.
     * This is true by virtue of the hashtable used inside pg_tzset();
     * however, it might need another look if we ever allow entries in that
     * hash to be recycled.
     */
    static mut cache_ts: TimestampTz = 0;
    static mut cache_timezone: *mut pg_tz = null_mut();
    /* C statics are zero-initialized */
    static mut cache_tm: pg_tm = pg_tm {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: 0,
        tm_mon: 0,
        tm_year: 0,
        tm_wday: 0,
        tm_yday: 0,
        tm_isdst: 0,
        tm_gmtoff: 0,
        tm_zone: null(),
    };
    static mut cache_fsec: fsec_t = 0;
    static mut cache_tz: c_int = 0;

    if cur_ts != cache_ts || session_timezone != cache_timezone {
        /*
         * Make sure cache is marked invalid in case of error after partial
         * update within timestamp2tm.
         */
        cache_timezone = null_mut();

        /*
         * Perform the computation, storing results into cache.  We do not
         * really expect any error here, since current time surely ought to be
         * within range, but check just for sanity's sake.
         */
        if timestamp2tm(
            cur_ts,
            &raw mut cache_tz,
            &raw mut cache_tm,
            &raw mut cache_fsec,
            null_mut(),
            session_timezone,
        ) != 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("timestamp out of range")
            );
        }

        /* OK, so mark the cache valid. */
        cache_ts = cur_ts;
        cache_timezone = session_timezone;
    }

    *tm = cache_tm;
    *fsec = cache_fsec;
    if !tzp.is_null() {
        *tzp = cache_tz;
    }
}

/*
 * Append seconds and fractional seconds (if any) at *cp.
 *
 * precision is the max number of fraction digits, fillzeros says to
 * pad to two integral-seconds digits.
 *
 * Returns a pointer to the new end of string.  No NUL terminator is put
 * there; callers are responsible for NUL terminating str themselves.
 *
 * Note that any sign is stripped from the input sec and fsec values.
 */
unsafe fn AppendSeconds(
    mut cp: *mut c_char,
    sec: c_int,
    fsec: fsec_t,
    mut precision: c_int,
    fillzeros: bool,
) -> *mut c_char {
    Assert!(precision >= 0);

    if fillzeros {
        cp = pg_ultostr_zeropad(cp, abs(sec) as uint32, 2);
    } else {
        cp = pg_ultostr(cp, abs(sec) as uint32);
    }

    /* fsec_t is just an int32 */
    if fsec != 0 {
        let mut value: int32 = abs(fsec);
        let mut end: *mut c_char = cp.offset((precision + 1) as isize);
        let mut gotnonzero: bool = false;

        *cp = b'.' as c_char;
        cp = cp.add(1);

        /*
         * Append the fractional seconds part.  Note that we don't want any
         * trailing zeros here, so since we're building the number in reverse
         * we'll skip appending zeros until we've output a non-zero digit.
         */
        /* while (precision--): precision is not read after the loop */
        while precision != 0 {
            precision -= 1;
            let oldval: int32 = value;
            let remainder: int32;

            value /= 10;
            remainder = oldval - value * 10;

            /* check if we got a non-zero */
            if remainder != 0 {
                gotnonzero = true;
            }

            if gotnonzero {
                *cp.offset(precision as isize) = (b'0' as c_int + remainder) as c_char;
            } else {
                end = cp.offset(precision as isize);
            }
        }

        /*
         * If we still have a non-zero value then precision must have not been
         * enough to print the number.  We punt the problem to pg_ultostr(),
         * which will generate a correct answer in the minimum valid width.
         */
        if value != 0 {
            return pg_ultostr(cp, abs(fsec) as uint32);
        }

        end
    } else {
        cp
    }
}

/*
 * Variant of above that's specialized to timestamp case.
 *
 * Returns a pointer to the new end of string.  No NUL terminator is put
 * there; callers are responsible for NUL terminating str themselves.
 */
unsafe fn AppendTimestampSeconds(cp: *mut c_char, tm: *mut pg_tm, fsec: fsec_t) -> *mut c_char {
    AppendSeconds(cp, (*tm).tm_sec, fsec, MAX_TIMESTAMP_PRECISION, true)
}

/*
 * Add val * multiplier to *sum.
 * Returns true if successful, false on overflow.
 */
#[allow(clippy::needless_bool)] /* the C's shape */
unsafe fn int64_multiply_add(val: int64, multiplier: int64, sum: *mut int64) -> bool {
    let mut product: int64 = 0;

    if pg_mul_s64_overflow(val, multiplier, &raw mut product)
        || pg_add_s64_overflow(*sum, product, sum)
    {
        return false;
    }
    true
}

/*
 * Multiply frac by scale (to produce microseconds) and add to itm_in->tm_usec.
 * Returns true if successful, false if itm_in overflows.
 */
unsafe fn AdjustFractMicroseconds(
    mut frac: c_double,
    scale: int64,
    itm_in: *mut pg_itm_in,
) -> bool {
    let mut usec: int64;

    /* Fast path for common case */
    if frac == 0.0 {
        return true;
    }

    /*
     * We assume the input frac has abs value less than 1, so overflow of frac
     * or usec is not an issue for interesting values of scale.
     */
    frac *= scale as c_double;
    /*
     * In range: every caller passes a frac with abs value at most 1 (from
     * ParseFraction, or ParseISO8601Number's fraction part, possibly
     * negated, or what AdjustFractDays leaves of one) and a scale of at most
     * USECS_PER_DAY, so abs(frac) <= 8.64e10 here, and frac is never NaN.
     */
    usec = frac as int64;

    /* Round off any fractional microsecond */
    frac -= usec as c_double;
    if frac > 0.5 {
        usec += 1;
    } else if frac < -0.5 {
        usec -= 1;
    }

    !pg_add_s64_overflow((*itm_in).tm_usec, usec, &raw mut (*itm_in).tm_usec)
}

/*
 * Multiply frac by scale (to produce days).  Add the integral part of the
 * result to itm_in->tm_mday, the fractional part to itm_in->tm_usec.
 * Returns true if successful, false if itm_in overflows.
 */
unsafe fn AdjustFractDays(mut frac: c_double, scale: c_int, itm_in: *mut pg_itm_in) -> bool {
    let extra_days: c_int;

    /* Fast path for common case */
    if frac == 0.0 {
        return true;
    }

    /*
     * We assume the input frac has abs value less than 1, so overflow of frac
     * or extra_days is not an issue.
     */
    frac *= scale as c_double;
    /*
     * In range: abs(frac) is at most 1 on entry (see AdjustFractMicroseconds)
     * and every caller passes a scale of 7 or DAYS_PER_MONTH, and frac is
     * never NaN.
     */
    extra_days = frac as c_int;

    /* ... but this could overflow, if tm_mday is already nonzero */
    if pg_add_s32_overflow((*itm_in).tm_mday, extra_days, &raw mut (*itm_in).tm_mday) {
        return false;
    }

    /* Handle any fractional day */
    frac -= extra_days as c_double;
    AdjustFractMicroseconds(frac, USECS_PER_DAY, itm_in)
}

/*
 * Multiply frac by scale (to produce years), then further scale up to months.
 * Add the integral part of the result to itm_in->tm_mon, discarding any
 * fractional part.
 * Returns true if successful, false if itm_in overflows.
 */
unsafe fn AdjustFractYears(frac: c_double, scale: c_int, itm_in: *mut pg_itm_in) -> bool {
    /*
     * As above, we assume abs(frac) < 1, so this can't overflow for any
     * interesting value of scale.
     */
    /*
     * In range: abs(frac) is at most 1 (see AdjustFractMicroseconds) and
     * every caller passes a scale of at most 1000, so the product is at most
     * 12000 in abs value, and never NaN.
     */
    let extra_months: c_int = rint(frac * scale as c_double * MONTHS_PER_YEAR as c_double) as c_int;

    !pg_add_s32_overflow((*itm_in).tm_mon, extra_months, &raw mut (*itm_in).tm_mon)
}

/*
 * Add (val + fval) * scale to itm_in->tm_usec.
 * Returns true if successful, false if itm_in overflows.
 */
unsafe fn AdjustMicroseconds(
    val: int64,
    fval: c_double,
    scale: int64,
    itm_in: *mut pg_itm_in,
) -> bool {
    /* Handle the integer part */
    if !int64_multiply_add(val, scale, &raw mut (*itm_in).tm_usec) {
        return false;
    }
    /* Handle the float part */
    AdjustFractMicroseconds(fval, scale, itm_in)
}

/*
 * Multiply val by scale (to produce days) and add to itm_in->tm_mday.
 * Returns true if successful, false if itm_in overflows.
 */
unsafe fn AdjustDays(val: int64, scale: c_int, itm_in: *mut pg_itm_in) -> bool {
    let mut days_: c_int = 0;

    if val < INT_MIN as int64 || val > INT_MAX as int64 {
        return false;
    }
    !pg_mul_s32_overflow(val as int32, scale, &raw mut days_)
        && !pg_add_s32_overflow((*itm_in).tm_mday, days_, &raw mut (*itm_in).tm_mday)
}

/*
 * Add val to itm_in->tm_mon (no need for scale here, as val is always
 * in months already).
 * Returns true if successful, false if itm_in overflows.
 */
unsafe fn AdjustMonths(val: int64, itm_in: *mut pg_itm_in) -> bool {
    if val < INT_MIN as int64 || val > INT_MAX as int64 {
        return false;
    }
    !pg_add_s32_overflow((*itm_in).tm_mon, val as int32, &raw mut (*itm_in).tm_mon)
}

/*
 * Multiply val by scale (to produce years) and add to itm_in->tm_year.
 * Returns true if successful, false if itm_in overflows.
 */
unsafe fn AdjustYears(val: int64, scale: c_int, itm_in: *mut pg_itm_in) -> bool {
    let mut years: c_int = 0;

    if val < INT_MIN as int64 || val > INT_MAX as int64 {
        return false;
    }
    !pg_mul_s32_overflow(val as int32, scale, &raw mut years)
        && !pg_add_s32_overflow((*itm_in).tm_year, years, &raw mut (*itm_in).tm_year)
}

/*
 * Parse the fractional part of a number (decimal point and optional digits,
 * followed by end of string).  Returns the fractional value into *frac.
 *
 * Returns 0 if successful, DTERR code if bogus input detected.
 */
unsafe fn ParseFraction(mut cp: *mut c_char, frac: *mut c_double) -> c_int {
    /* Caller should always pass the start of the fraction part */
    Assert!(*cp == b'.' as c_char);

    /*
     * We want to allow just "." with no digits, but some versions of strtod
     * will report EINVAL for that, so special-case it.
     */
    if *cp.add(1) == b'\0' as c_char {
        *frac = 0.0;
    } else {
        /*
         * On the other hand, let's reject anything that's not digits after
         * the ".".  strtod is happy with input like ".123e9", but that'd
         * break callers' expectation that the result is in 0..1.  (It's quite
         * difficult to get here with such input, but not impossible.)
         */
        if strspn(cp.add(1), c"0123456789".as_ptr()) != strlen(cp.add(1)) {
            return DTERR_BAD_FORMAT;
        }

        *errno() = 0;
        *frac = strtod(cp, &raw mut cp);
        /* check for parse failure (probably redundant given prior check) */
        if *cp != b'\0' as c_char || *errno() != 0 {
            return DTERR_BAD_FORMAT;
        }
    }
    0
}

/*
 * Fetch a fractional-second value with suitable error checking.
 * Same as ParseFraction except we convert the result to integer microseconds.
 */
unsafe fn ParseFractionalSecond(cp: *mut c_char, fsec: *mut fsec_t) -> c_int {
    let mut frac: c_double = 0.0;
    let dterr: c_int;

    dterr = ParseFraction(cp, &raw mut frac);
    if dterr != 0 {
        return dterr;
    }
    /*
     * In range: ParseFraction accepts only "." followed by digits, so frac
     * is in 0..1 and the rounded product in 0..1000000.
     */
    *fsec = rint(frac * 1000000.0) as fsec_t;
    0
}

/*
 * ParseDateTime()
 *	Break string into tokens based on a date/time context.
 *	Returns 0 if successful, DTERR code if bogus input detected.
 *
 * timestr - the input string
 * workbuf - workspace for field string storage. This must be
 *	 larger than the largest legal input for this datetime type --
 *	 some additional space will be needed to NUL terminate fields.
 * buflen - the size of workbuf
 * field[] - pointers to field strings are returned in this array
 * ftype[] - field type indicators are returned in this array
 * maxfields - dimensions of the above two arrays
 * *numfields - set to the actual number of fields detected
 *
 * The fields extracted from the input are stored as separate,
 * null-terminated strings in the workspace at workbuf. Any text is
 * converted to lower case.
 *
 * Several field types are assigned:
 *	DTK_NUMBER - digits and (possibly) a decimal point
 *	DTK_DATE - digits and two delimiters, or digits and text
 *	DTK_TIME - digits, colon delimiters, and possibly a decimal point
 *	DTK_STRING - text (no digits or punctuation)
 *	DTK_SPECIAL - leading "+" or "-" followed by text
 *	DTK_TZ - leading "+" or "-" followed by digits (also eats ':', '.', '-')
 *
 * Note that some field types can hold unexpected items:
 *	DTK_NUMBER can hold date fields (yy.ddd)
 *	DTK_STRING can hold months (January) and time zones (PST)
 *	DTK_DATE can hold time zone names (America/New_York, GMT-8)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ParseDateTime(
    timestr: *const c_char,
    workbuf: *mut c_char,
    buflen: usize,
    field: *mut *mut c_char,
    ftype: *mut c_int,
    maxfields: c_int,
    numfields: *mut c_int,
) -> c_int {
    let mut nf: c_int = 0;
    let mut cp: *const c_char = timestr;
    let mut bufp: *mut c_char = workbuf;
    let bufend: *const c_char = workbuf.add(buflen);

    /*
     * Set the character pointed-to by "bufptr" to "newchar", and increment
     * "bufptr". "end" gives the end of the buffer -- we return an error if
     * there is no space left to append a character to the buffer. Note that
     * "bufptr" is evaluated twice.
     *
     * The macro returns from ParseDateTime, so its twin is a macro.  Every
     * caller in the C passes `*cp++` or `pg_tolower((unsigned char) *cp++)`
     * as newchar; here the caller passes the character and advances cp
     * after the macro, which has the same effect: on the error return cp
     * is not read again.
     */
    macro_rules! APPEND_CHAR {
        ($bufptr:ident, $end:ident, $newchar:expr) => {
            if $bufptr.wrapping_add(1) as *const c_char >= $end {
                return DTERR_BAD_FORMAT;
            }
            *$bufptr = $newchar;
            $bufptr = $bufptr.add(1);
        };
    }

    /* outer loop through fields */
    while *cp != b'\0' as c_char {
        /* Ignore spaces between fields */
        if isspace(*cp as c_uchar as c_int) != 0 {
            cp = cp.add(1);
            continue;
        }

        /* Record start of current field */
        if nf >= maxfields {
            return DTERR_BAD_FORMAT;
        }
        *field.add(nf as usize) = bufp;

        /* leading digit? then date or time */
        if isdigit(*cp as c_uchar as c_int) != 0 {
            APPEND_CHAR!(bufp, bufend, *cp);
            cp = cp.add(1);
            while isdigit(*cp as c_uchar as c_int) != 0 {
                APPEND_CHAR!(bufp, bufend, *cp);
                cp = cp.add(1);
            }

            /* time field? */
            if *cp == b':' as c_char {
                *ftype.add(nf as usize) = DTK_TIME;
                APPEND_CHAR!(bufp, bufend, *cp);
                cp = cp.add(1);
                while isdigit(*cp as c_uchar as c_int) != 0
                    || (*cp == b':' as c_char)
                    || (*cp == b'.' as c_char)
                {
                    APPEND_CHAR!(bufp, bufend, *cp);
                    cp = cp.add(1);
                }
            }
            /* date field? allow embedded text month */
            else if *cp == b'-' as c_char || *cp == b'/' as c_char || *cp == b'.' as c_char {
                /* save delimiting character to use later */
                let delim: c_char = *cp;

                APPEND_CHAR!(bufp, bufend, *cp);
                cp = cp.add(1);
                /* second field is all digits? then no embedded text month */
                if isdigit(*cp as c_uchar as c_int) != 0 {
                    *ftype.add(nf as usize) = if delim == b'.' as c_char {
                        DTK_NUMBER
                    } else {
                        DTK_DATE
                    };
                    while isdigit(*cp as c_uchar as c_int) != 0 {
                        APPEND_CHAR!(bufp, bufend, *cp);
                        cp = cp.add(1);
                    }

                    /*
                     * insist that the delimiters match to get a three-field
                     * date.
                     */
                    if *cp == delim {
                        *ftype.add(nf as usize) = DTK_DATE;
                        APPEND_CHAR!(bufp, bufend, *cp);
                        cp = cp.add(1);
                        while isdigit(*cp as c_uchar as c_int) != 0 || *cp == delim {
                            APPEND_CHAR!(bufp, bufend, *cp);
                            cp = cp.add(1);
                        }
                    }
                } else {
                    *ftype.add(nf as usize) = DTK_DATE;
                    while isalnum(*cp as c_uchar as c_int) != 0 || *cp == delim {
                        APPEND_CHAR!(bufp, bufend, pg_tolower(*cp as c_uchar) as c_char);
                        cp = cp.add(1);
                    }
                }
            }
            /*
             * otherwise, number only and will determine year, month, day, or
             * concatenated fields later...
             */
            else {
                *ftype.add(nf as usize) = DTK_NUMBER;
            }
        }
        /* Leading decimal point? Then fractional seconds... */
        else if *cp == b'.' as c_char {
            APPEND_CHAR!(bufp, bufend, *cp);
            cp = cp.add(1);
            while isdigit(*cp as c_uchar as c_int) != 0 {
                APPEND_CHAR!(bufp, bufend, *cp);
                cp = cp.add(1);
            }

            *ftype.add(nf as usize) = DTK_NUMBER;
        }
        /*
         * text? then date string, month, day of week, special, or timezone
         */
        else if isalpha(*cp as c_uchar as c_int) != 0 {
            let mut is_date: bool;

            *ftype.add(nf as usize) = DTK_STRING;
            APPEND_CHAR!(bufp, bufend, pg_tolower(*cp as c_uchar) as c_char);
            cp = cp.add(1);
            while isalpha(*cp as c_uchar as c_int) != 0 {
                APPEND_CHAR!(bufp, bufend, pg_tolower(*cp as c_uchar) as c_char);
                cp = cp.add(1);
            }

            /*
             * Dates can have embedded '-', '/', or '.' separators.  It could
             * also be a timezone name containing embedded '/', '+', '-', '_',
             * or ':' (but '_' or ':' can't be the first punctuation). If the
             * next character is a digit or '+', we need to check whether what
             * we have so far is a recognized non-timezone keyword --- if so,
             * don't believe that this is the start of a timezone.
             */
            is_date = false;
            if *cp == b'-' as c_char || *cp == b'/' as c_char || *cp == b'.' as c_char {
                is_date = true;
            } else if *cp == b'+' as c_char || isdigit(*cp as c_uchar as c_int) != 0 {
                *bufp = b'\0' as c_char; /* null-terminate current field value */
                /* we need search only the core token table, not TZ names */
                if datebsearch(*field.add(nf as usize), datetktbl.as_ptr(), szdatetktbl).is_null() {
                    is_date = true;
                }
            }
            if is_date {
                *ftype.add(nf as usize) = DTK_DATE;
                loop {
                    APPEND_CHAR!(bufp, bufend, pg_tolower(*cp as c_uchar) as c_char);
                    cp = cp.add(1);
                    if !(*cp == b'+' as c_char
                        || *cp == b'-' as c_char
                        || *cp == b'/' as c_char
                        || *cp == b'_' as c_char
                        || *cp == b'.' as c_char
                        || *cp == b':' as c_char
                        || isalnum(*cp as c_uchar as c_int) != 0)
                    {
                        break;
                    }
                }
            }
        }
        /* sign? then special or numeric timezone */
        else if *cp == b'+' as c_char || *cp == b'-' as c_char {
            APPEND_CHAR!(bufp, bufend, *cp);
            cp = cp.add(1);
            /* soak up leading whitespace */
            while isspace(*cp as c_uchar as c_int) != 0 {
                cp = cp.add(1);
            }
            /* numeric timezone? */
            /* note that "DTK_TZ" could also be a signed float or yyyy-mm */
            if isdigit(*cp as c_uchar as c_int) != 0 {
                *ftype.add(nf as usize) = DTK_TZ;
                APPEND_CHAR!(bufp, bufend, *cp);
                cp = cp.add(1);
                while isdigit(*cp as c_uchar as c_int) != 0
                    || *cp == b':' as c_char
                    || *cp == b'.' as c_char
                    || *cp == b'-' as c_char
                {
                    APPEND_CHAR!(bufp, bufend, *cp);
                    cp = cp.add(1);
                }
            }
            /* special? */
            else if isalpha(*cp as c_uchar as c_int) != 0 {
                *ftype.add(nf as usize) = DTK_SPECIAL;
                APPEND_CHAR!(bufp, bufend, pg_tolower(*cp as c_uchar) as c_char);
                cp = cp.add(1);
                while isalpha(*cp as c_uchar as c_int) != 0 {
                    APPEND_CHAR!(bufp, bufend, pg_tolower(*cp as c_uchar) as c_char);
                    cp = cp.add(1);
                }
            }
            /* otherwise something wrong... */
            else {
                return DTERR_BAD_FORMAT;
            }
        }
        /* ignore other punctuation but use as delimiter */
        else if ispunct(*cp as c_uchar as c_int) != 0 {
            cp = cp.add(1);
            continue;
        }
        /* otherwise, something is not right... */
        else {
            return DTERR_BAD_FORMAT;
        }

        /* force in a delimiter after each field */
        *bufp = b'\0' as c_char;
        bufp = bufp.add(1);
        nf += 1;
    }

    *numfields = nf;

    0
}

/*
 * DecodeDateTime()
 * Interpret previously parsed fields for general date and time.
 * Return 0 if full date, 1 if only time, and negative DTERR code if problems.
 * (Currently, all callers treat 1 as an error return too.)
 *
 * Inputs are field[] and ftype[] arrays, of length nf.
 * Other arguments are outputs.
 *
 *		External format(s):
 *				"<weekday> <month>-<day>-<year> <hour>:<minute>:<second>"
 *				"Fri Feb-7-1997 15:23:27"
 *				"Feb-7-1997 15:23:27"
 *				"2-7-1997 15:23:27"
 *				"1997-2-7 15:23:27"
 *				"1997.038 15:23:27"		(day of year 1-366)
 *		Also supports input in compact time:
 *				"970207 152327"
 *				"97038 152327"
 *				"20011225T040506.789-07"
 *
 * Use the system-provided functions to get the current time zone
 * if not specified in the input string.
 *
 * If the date is outside the range of pg_time_t (in practice that could only
 * happen if pg_time_t is just 32 bits), then assume UTC time zone - thomas
 * 1997-05-27
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DecodeDateTime(
    field: *mut *mut c_char,
    ftype: *mut c_int,
    nf: c_int,
    dtype: *mut c_int,
    tm: *mut pg_tm,
    fsec: *mut fsec_t,
    tzp: *mut c_int,
    extra: *mut DateTimeErrorExtra,
) -> c_int {
    pg_func!(DecodeDateTime);
    let mut fmask: c_int = 0;
    let mut tmask: c_int = 0;
    let mut type_: c_int = 0;
    let mut ptype: c_int = 0; /* "prefix type" for ISO and Julian formats */
    let mut i: c_int;
    let mut val: c_int = 0;
    let mut dterr: c_int;
    let mut mer: c_int = HR24;
    let mut haveTextMonth: bool = false;
    let mut isjulian: bool = false;
    let mut is2digits: bool = false;
    let mut bc: bool = false;
    let mut namedTz: *mut pg_tz = null_mut();
    let mut abbrevTz: *mut pg_tz = null_mut();
    let mut valtz: *mut pg_tz = null_mut();
    let mut abbrev: *mut c_char = null_mut();
    let mut cur_tm: MaybeUninit<pg_tm> = MaybeUninit::uninit();

    /*
     * We'll insist on at least all of the date fields, but initialize the
     * remaining fields in case they are not set later...
     */
    *dtype = DTK_DATE;
    (*tm).tm_hour = 0;
    (*tm).tm_min = 0;
    (*tm).tm_sec = 0;
    *fsec = 0;
    /* don't know daylight savings time status apriori */
    (*tm).tm_isdst = -1;
    if !tzp.is_null() {
        *tzp = 0;
    }

    i = 0;
    while i < nf {
        match *ftype.add(i as usize) {
            DTK_DATE => {
                /*
                 * Integral julian day with attached time zone? All other
                 * forms with JD will be separated into distinct fields, so we
                 * handle just this case here.
                 */
                if ptype == DTK_JULIAN {
                    let mut cp: *mut c_char = null_mut();
                    let jday: c_int;

                    if tzp.is_null() {
                        return DTERR_BAD_FORMAT;
                    }

                    *errno() = 0;
                    jday = dt_strtoint(*field.add(i as usize), &raw mut cp, 10);
                    if *errno() == ERANGE || jday < 0 {
                        return DTERR_FIELD_OVERFLOW;
                    }

                    j2date(
                        jday,
                        &raw mut (*tm).tm_year,
                        &raw mut (*tm).tm_mon,
                        &raw mut (*tm).tm_mday,
                    );
                    isjulian = true;

                    /* Get the time zone from the end of the string */
                    dterr = DecodeTimezone(cp, tzp);
                    if dterr != 0 {
                        return dterr;
                    }

                    tmask = DTK_DATE_M | DTK_TIME_M | DTK_M(TZ);
                    ptype = 0;
                }
                /*
                 * Already have a date? Then this might be a time zone name
                 * with embedded punctuation (e.g. "America/New_York") or a
                 * run-together time with trailing time zone (e.g. hhmmss-zz).
                 * - thomas 2001-12-25
                 *
                 * We consider it a time zone if we already have month & day.
                 * This is to allow the form "mmm dd hhmmss tz year", which
                 * we've historically accepted.
                 */
                else if ptype != 0
                    || ((fmask & (DTK_M(MONTH) | DTK_M(DAY))) == (DTK_M(MONTH) | DTK_M(DAY)))
                {
                    /* No time zone accepted? Then quit... */
                    if tzp.is_null() {
                        return DTERR_BAD_FORMAT;
                    }

                    if isdigit(**field.add(i as usize) as c_uchar as c_int) != 0 || ptype != 0 {
                        let cp: *mut c_char;

                        /*
                         * Allow a preceding "t" field, but no other units.
                         */
                        if ptype != 0 {
                            /* Sanity check; should not fail this test */
                            if ptype != DTK_TIME {
                                return DTERR_BAD_FORMAT;
                            }
                            ptype = 0;
                        }

                        /*
                         * Starts with a digit but we already have a time
                         * field? Then we are in trouble with a date and time
                         * already...
                         */
                        if (fmask & DTK_TIME_M) == DTK_TIME_M {
                            return DTERR_BAD_FORMAT;
                        }

                        cp = strchr(*field.add(i as usize), b'-' as c_int);
                        if cp.is_null() {
                            return DTERR_BAD_FORMAT;
                        }

                        /* Get the time zone from the end of the string */
                        dterr = DecodeTimezone(cp, tzp);
                        if dterr != 0 {
                            return dterr;
                        }
                        *cp = b'\0' as c_char;

                        /*
                         * Then read the rest of the field as a concatenated
                         * time
                         */
                        dterr = DecodeNumberField(
                            strlen(*field.add(i as usize)) as c_int,
                            *field.add(i as usize),
                            fmask,
                            &raw mut tmask,
                            tm,
                            fsec,
                            &raw mut is2digits,
                        );
                        if dterr < 0 {
                            return dterr;
                        }

                        /*
                         * modify tmask after returning from
                         * DecodeNumberField()
                         */
                        tmask |= DTK_M(TZ);
                    } else {
                        namedTz = pg_tzset(*field.add(i as usize));
                        if namedTz.is_null() {
                            (*extra).dtee_timezone = *field.add(i as usize);
                            return DTERR_BAD_TIMEZONE;
                        }
                        /* we'll apply the zone setting below */
                        tmask = DTK_M(TZ);
                    }
                } else {
                    dterr = DecodeDate(
                        *field.add(i as usize),
                        fmask,
                        &raw mut tmask,
                        &raw mut is2digits,
                        tm,
                    );
                    if dterr != 0 {
                        return dterr;
                    }
                }
            }

            DTK_TIME => {
                /*
                 * This might be an ISO time following a "t" field.
                 */
                if ptype != 0 {
                    /* Sanity check; should not fail this test */
                    if ptype != DTK_TIME {
                        return DTERR_BAD_FORMAT;
                    }
                    ptype = 0;
                }
                dterr = DecodeTime(
                    *field.add(i as usize),
                    fmask,
                    INTERVAL_FULL_RANGE,
                    &raw mut tmask,
                    tm,
                    fsec,
                );
                if dterr != 0 {
                    return dterr;
                }

                /* check for time overflow */
                if time_overflows((*tm).tm_hour, (*tm).tm_min, (*tm).tm_sec, *fsec) {
                    return DTERR_FIELD_OVERFLOW;
                }
            }

            DTK_TZ => {
                let mut tz: c_int = 0;

                if tzp.is_null() {
                    return DTERR_BAD_FORMAT;
                }

                dterr = DecodeTimezone(*field.add(i as usize), &raw mut tz);
                if dterr != 0 {
                    return dterr;
                }
                *tzp = tz;
                tmask = DTK_M(TZ);
            }

            DTK_NUMBER => {
                /*
                 * Deal with cases where previous field labeled this one
                 */
                if ptype != 0 {
                    let mut cp: *mut c_char = null_mut();
                    let value: c_int;

                    *errno() = 0;
                    value = dt_strtoint(*field.add(i as usize), &raw mut cp, 10);
                    if *errno() == ERANGE {
                        return DTERR_FIELD_OVERFLOW;
                    }
                    if *cp != b'.' as c_char && *cp != b'\0' as c_char {
                        return DTERR_BAD_FORMAT;
                    }

                    match ptype {
                        DTK_JULIAN => {
                            /* previous field was a label for "julian date" */
                            if value < 0 {
                                return DTERR_FIELD_OVERFLOW;
                            }
                            tmask = DTK_DATE_M;
                            j2date(
                                value,
                                &raw mut (*tm).tm_year,
                                &raw mut (*tm).tm_mon,
                                &raw mut (*tm).tm_mday,
                            );
                            isjulian = true;

                            /* fractional Julian Day? */
                            if *cp == b'.' as c_char {
                                let mut time: c_double = 0.0;

                                dterr = ParseFraction(cp, &raw mut time);
                                if dterr != 0 {
                                    return dterr;
                                }
                                time *= USECS_PER_DAY as c_double;
                                /*
                                 * In range: ParseFraction accepts only "."
                                 * followed by digits, so time is in
                                 * 0..USECS_PER_DAY.
                                 */
                                dt2time(
                                    time as Timestamp,
                                    &raw mut (*tm).tm_hour,
                                    &raw mut (*tm).tm_min,
                                    &raw mut (*tm).tm_sec,
                                    fsec,
                                );
                                tmask |= DTK_TIME_M;
                            }
                        }

                        DTK_TIME => {
                            /* previous field was "t" for ISO time */
                            dterr = DecodeNumberField(
                                strlen(*field.add(i as usize)) as c_int,
                                *field.add(i as usize),
                                fmask | DTK_DATE_M,
                                &raw mut tmask,
                                tm,
                                fsec,
                                &raw mut is2digits,
                            );
                            if dterr < 0 {
                                return dterr;
                            }
                            if tmask != DTK_TIME_M {
                                return DTERR_BAD_FORMAT;
                            }
                        }

                        _ => {
                            return DTERR_BAD_FORMAT;
                        }
                    }

                    ptype = 0;
                    *dtype = DTK_DATE;
                } else {
                    let cp: *mut c_char;
                    let flen: c_int;

                    flen = strlen(*field.add(i as usize)) as c_int;
                    cp = strchr(*field.add(i as usize), b'.' as c_int);

                    /* Embedded decimal and no date yet? */
                    if !cp.is_null() && (fmask & DTK_DATE_M) == 0 {
                        dterr = DecodeDate(
                            *field.add(i as usize),
                            fmask,
                            &raw mut tmask,
                            &raw mut is2digits,
                            tm,
                        );
                        if dterr != 0 {
                            return dterr;
                        }
                    }
                    /* embedded decimal and several digits before? */
                    else if !cp.is_null() && (flen as usize).wrapping_sub(strlen(cp)) > 2 {
                        /*
                         * Interpret as a concatenated date or time Set the
                         * type field to allow decoding other fields later.
                         * Example: 20011223 or 040506
                         */
                        dterr = DecodeNumberField(
                            flen,
                            *field.add(i as usize),
                            fmask,
                            &raw mut tmask,
                            tm,
                            fsec,
                            &raw mut is2digits,
                        );
                        if dterr < 0 {
                            return dterr;
                        }
                    }
                    /*
                     * Is this a YMD or HMS specification, or a year number?
                     * YMD and HMS are required to be six digits or more, so
                     * if it is 5 digits, it is a year.  If it is six or more
                     * digits, we assume it is YMD or HMS unless no date and
                     * no time values have been specified.  This forces 6+
                     * digit years to be at the end of the string, or to use
                     * the ISO date specification.
                     */
                    else if flen >= 6 && ((fmask & DTK_DATE_M) == 0 || (fmask & DTK_TIME_M) == 0)
                    {
                        dterr = DecodeNumberField(
                            flen,
                            *field.add(i as usize),
                            fmask,
                            &raw mut tmask,
                            tm,
                            fsec,
                            &raw mut is2digits,
                        );
                        if dterr < 0 {
                            return dterr;
                        }
                    }
                    /* otherwise it is a single date/time field... */
                    else {
                        dterr = DecodeNumber(
                            flen,
                            *field.add(i as usize),
                            haveTextMonth,
                            fmask,
                            &raw mut tmask,
                            tm,
                            fsec,
                            &raw mut is2digits,
                        );
                        if dterr != 0 {
                            return dterr;
                        }
                    }
                }
            }

            DTK_STRING | DTK_SPECIAL => {
                /* timezone abbrevs take precedence over built-in tokens */
                dterr = DecodeTimezoneAbbrev(
                    i,
                    *field.add(i as usize),
                    &raw mut type_,
                    &raw mut val,
                    &raw mut valtz,
                    extra,
                );
                if dterr != 0 {
                    return dterr;
                }
                if type_ == UNKNOWN_FIELD {
                    type_ = DecodeSpecial(i, *field.add(i as usize), &raw mut val);
                }
                if type_ == IGNORE_DTF {
                    i += 1;
                    continue;
                }

                tmask = DTK_M(type_);
                match type_ {
                    RESERV => {
                        match val {
                            DTK_NOW => {
                                tmask = DTK_DATE_M | DTK_TIME_M | DTK_M(TZ);
                                *dtype = DTK_DATE;
                                GetCurrentTimeUsec(tm, fsec, tzp);
                            }

                            DTK_YESTERDAY => {
                                tmask = DTK_DATE_M;
                                *dtype = DTK_DATE;
                                GetCurrentDateTime(cur_tm.as_mut_ptr());
                                j2date(
                                    date2j(
                                        (*cur_tm.as_ptr()).tm_year,
                                        (*cur_tm.as_ptr()).tm_mon,
                                        (*cur_tm.as_ptr()).tm_mday,
                                    ) - 1,
                                    &raw mut (*tm).tm_year,
                                    &raw mut (*tm).tm_mon,
                                    &raw mut (*tm).tm_mday,
                                );
                            }

                            DTK_TODAY => {
                                tmask = DTK_DATE_M;
                                *dtype = DTK_DATE;
                                GetCurrentDateTime(cur_tm.as_mut_ptr());
                                (*tm).tm_year = (*cur_tm.as_ptr()).tm_year;
                                (*tm).tm_mon = (*cur_tm.as_ptr()).tm_mon;
                                (*tm).tm_mday = (*cur_tm.as_ptr()).tm_mday;
                            }

                            DTK_TOMORROW => {
                                tmask = DTK_DATE_M;
                                *dtype = DTK_DATE;
                                GetCurrentDateTime(cur_tm.as_mut_ptr());
                                j2date(
                                    date2j(
                                        (*cur_tm.as_ptr()).tm_year,
                                        (*cur_tm.as_ptr()).tm_mon,
                                        (*cur_tm.as_ptr()).tm_mday,
                                    ) + 1,
                                    &raw mut (*tm).tm_year,
                                    &raw mut (*tm).tm_mon,
                                    &raw mut (*tm).tm_mday,
                                );
                            }

                            DTK_ZULU => {
                                tmask = DTK_TIME_M | DTK_M(TZ);
                                *dtype = DTK_DATE;
                                (*tm).tm_hour = 0;
                                (*tm).tm_min = 0;
                                (*tm).tm_sec = 0;
                                if !tzp.is_null() {
                                    *tzp = 0;
                                }
                            }

                            DTK_EPOCH | DTK_LATE | DTK_EARLY => {
                                tmask = DTK_DATE_M | DTK_TIME_M | DTK_M(TZ);
                                *dtype = val;
                                /* caller ignores tm for these dtype codes */
                            }

                            _ => {
                                elog!(ERROR, "unrecognized RESERV datetime token: %d", val);
                            }
                        }
                    }

                    MONTH => {
                        /*
                         * already have a (numeric) month? then see if we can
                         * substitute...
                         */
                        if (fmask & DTK_M(MONTH)) != 0
                            && !haveTextMonth
                            && (fmask & DTK_M(DAY)) == 0
                            && (*tm).tm_mon >= 1
                            && (*tm).tm_mon <= 31
                        {
                            (*tm).tm_mday = (*tm).tm_mon;
                            tmask = DTK_M(DAY);
                        }
                        haveTextMonth = true;
                        (*tm).tm_mon = val;
                    }

                    DTZMOD => {
                        /*
                         * daylight savings time modifier (solves "MET DST"
                         * syntax)
                         */
                        tmask |= DTK_M(DTZ);
                        (*tm).tm_isdst = 1;
                        if tzp.is_null() {
                            return DTERR_BAD_FORMAT;
                        }
                        *tzp = (*tzp).wrapping_sub(val);
                    }

                    DTZ => {
                        /*
                         * set mask for TZ here _or_ check for DTZ later when
                         * getting default timezone
                         */
                        tmask |= DTK_M(TZ);
                        (*tm).tm_isdst = 1;
                        if tzp.is_null() {
                            return DTERR_BAD_FORMAT;
                        }
                        *tzp = val.wrapping_neg();
                    }

                    TZ => {
                        (*tm).tm_isdst = 0;
                        if tzp.is_null() {
                            return DTERR_BAD_FORMAT;
                        }
                        *tzp = val.wrapping_neg();
                    }

                    DYNTZ => {
                        tmask |= DTK_M(TZ);
                        if tzp.is_null() {
                            return DTERR_BAD_FORMAT;
                        }
                        /* we'll determine the actual offset later */
                        abbrevTz = valtz;
                        abbrev = *field.add(i as usize);
                    }

                    AMPM => {
                        mer = val;
                    }

                    ADBC => {
                        bc = val == BC;
                    }

                    DOW => {
                        (*tm).tm_wday = val;
                    }

                    UNITS => {
                        tmask = 0;
                        /* reject consecutive unhandled units */
                        if ptype != 0 {
                            return DTERR_BAD_FORMAT;
                        }
                        ptype = val;
                    }

                    ISOTIME => {
                        /*
                         * This is a filler field "t" indicating that the next
                         * field is time. Try to verify that this is sensible.
                         */
                        tmask = 0;

                        /* No preceding date? Then quit... */
                        if (fmask & DTK_DATE_M) != DTK_DATE_M {
                            return DTERR_BAD_FORMAT;
                        }

                        /* reject consecutive unhandled units */
                        if ptype != 0 {
                            return DTERR_BAD_FORMAT;
                        }
                        ptype = val;
                    }

                    UNKNOWN_FIELD => {
                        /*
                         * Before giving up and declaring error, check to see
                         * if it is an all-alpha timezone name.
                         */
                        namedTz = pg_tzset(*field.add(i as usize));
                        if namedTz.is_null() {
                            return DTERR_BAD_FORMAT;
                        }
                        /* we'll apply the zone setting below */
                        tmask = DTK_M(TZ);
                    }

                    _ => {
                        return DTERR_BAD_FORMAT;
                    }
                }
            }

            _ => {
                return DTERR_BAD_FORMAT;
            }
        }

        if (tmask & fmask) != 0 {
            return DTERR_BAD_FORMAT;
        }
        fmask |= tmask;
        i += 1;
    } /* end loop over fields */

    /* reject if prefix type appeared and was never handled */
    if ptype != 0 {
        return DTERR_BAD_FORMAT;
    }

    /* do additional checking for normal date specs (but not "infinity" etc) */
    if *dtype == DTK_DATE {
        /* do final checking/adjustment of Y/M/D fields */
        dterr = ValidateDate(fmask, isjulian, is2digits, bc, tm);
        if dterr != 0 {
            return dterr;
        }

        /* handle AM/PM */
        if mer != HR24 && (*tm).tm_hour > HOURS_PER_DAY / 2 {
            return DTERR_FIELD_OVERFLOW;
        }
        if mer == AM && (*tm).tm_hour == HOURS_PER_DAY / 2 {
            (*tm).tm_hour = 0;
        } else if mer == PM && (*tm).tm_hour != HOURS_PER_DAY / 2 {
            (*tm).tm_hour = (*tm).tm_hour.wrapping_add(HOURS_PER_DAY / 2);
        }

        /* check for incomplete input */
        if (fmask & DTK_DATE_M) != DTK_DATE_M {
            if (fmask & DTK_TIME_M) == DTK_TIME_M {
                return 1;
            }
            return DTERR_BAD_FORMAT;
        }

        /*
         * If we had a full timezone spec, compute the offset (we could not do
         * it before, because we need the date to resolve DST status).
         */
        if !namedTz.is_null() {
            /* daylight savings time modifier disallowed with full TZ */
            if (fmask & DTK_M(DTZMOD)) != 0 {
                return DTERR_BAD_FORMAT;
            }

            *tzp = DetermineTimeZoneOffset(tm, namedTz);
        }

        /*
         * Likewise, if we had a dynamic timezone abbreviation, resolve it
         * now.
         */
        if !abbrevTz.is_null() {
            /* daylight savings time modifier disallowed with dynamic TZ */
            if (fmask & DTK_M(DTZMOD)) != 0 {
                return DTERR_BAD_FORMAT;
            }

            *tzp = DetermineTimeZoneAbbrevOffset(tm, abbrev, abbrevTz);
        }

        /* timezone not specified? then use session timezone */
        if !tzp.is_null() && (fmask & DTK_M(TZ)) == 0 {
            /*
             * daylight savings time modifier but no standard timezone? then
             * error
             */
            if (fmask & DTK_M(DTZMOD)) != 0 {
                return DTERR_BAD_FORMAT;
            }

            *tzp = DetermineTimeZoneOffset(tm, session_timezone);
        }
    }

    0
}

/*
 * DetermineTimeZoneOffset()
 *
 * Given a struct pg_tm in which tm_year, tm_mon, tm_mday, tm_hour, tm_min,
 * and tm_sec fields are set, and a zic-style time zone definition, determine
 * the applicable GMT offset and daylight-savings status at that time.
 * Set the struct pg_tm's tm_isdst field accordingly, and return the GMT
 * offset as the function result.
 *
 * Note: if the date is out of the range we can deal with, we return zero
 * as the GMT offset and set tm_isdst = 0.  We don't throw an error here,
 * though probably some higher-level code will.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DetermineTimeZoneOffset(tm: *mut pg_tm, tzp: *mut pg_tz) -> c_int {
    let mut t: pg_time_t = 0;

    DetermineTimeZoneOffsetInternal(tm, tzp, &raw mut t)
}

/*
 * DetermineTimeZoneOffsetInternal()
 *
 * As above, but also return the actual UTC time imputed to the date/time
 * into *tp.
 *
 * In event of an out-of-range date, we punt by returning zero into *tp.
 * This is okay for the immediate callers but is a good reason for not
 * exposing this worker function globally.
 *
 * Note: it might seem that we should use mktime() for this, but bitter
 * experience teaches otherwise.  This code is much faster than most versions
 * of mktime(), anyway.
 */
unsafe fn DetermineTimeZoneOffsetInternal(
    tm: *mut pg_tm,
    tzp: *mut pg_tz,
    tp: *mut pg_time_t,
) -> c_int {
    let date: c_int;
    let sec: c_int;
    let day: pg_time_t;
    let mytime: pg_time_t;
    let mut prevtime: pg_time_t;
    let mut boundary: pg_time_t = 0;
    let beforetime: pg_time_t;
    let aftertime: pg_time_t;
    let mut before_gmtoff: c_long = 0;
    let mut after_gmtoff: c_long = 0;
    let mut before_isdst: c_int = 0;
    let mut after_isdst: c_int = 0;
    let res: c_int;

    /* Each "goto overflow" of the C is a "break 'overflow". */
    'overflow: {
        /*
         * First, generate the pg_time_t value corresponding to the given
         * y/m/d/h/m/s taken as GMT time.  If this overflows, punt and decide the
         * timezone is GMT.  (For a valid Julian date, integer overflow should be
         * impossible with 64-bit pg_time_t, but let's check for safety.)
         */
        if !IS_VALID_JULIAN((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday) {
            break 'overflow;
        }
        date = date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday).wrapping_sub(UNIX_EPOCH_JDATE);

        day = (date as pg_time_t).wrapping_mul(SECS_PER_DAY as pg_time_t);
        if day / SECS_PER_DAY as pg_time_t != date as pg_time_t {
            break 'overflow;
        }
        sec = (*tm).tm_sec.wrapping_add(
            ((*tm)
                .tm_min
                .wrapping_add((*tm).tm_hour.wrapping_mul(MINS_PER_HOUR)))
            .wrapping_mul(SECS_PER_MINUTE),
        );
        mytime = day.wrapping_add(sec as pg_time_t);
        /* since sec >= 0, overflow could only be from +day to -mytime */
        if mytime < 0 && day > 0 {
            break 'overflow;
        }

        /*
         * Find the DST time boundary just before or following the target time. We
         * assume that all zones have GMT offsets less than 24 hours, and that DST
         * boundaries can't be closer together than 48 hours, so backing up 24
         * hours and finding the "next" boundary will work.
         */
        prevtime = mytime.wrapping_sub(SECS_PER_DAY as pg_time_t);
        if mytime < 0 && prevtime > 0 {
            break 'overflow;
        }

        res = pg_next_dst_boundary(
            &raw mut prevtime,
            &raw mut before_gmtoff,
            &raw mut before_isdst,
            &raw mut boundary,
            &raw mut after_gmtoff,
            &raw mut after_isdst,
            tzp,
        );
        if res < 0 {
            break 'overflow; /* failure? */
        }

        if res == 0 {
            /* Non-DST zone, life is simple */
            (*tm).tm_isdst = before_isdst;
            *tp = mytime.wrapping_sub(before_gmtoff as pg_time_t);
            return -(before_gmtoff as c_int);
        }

        /*
         * Form the candidate pg_time_t values with local-time adjustment
         */
        beforetime = mytime.wrapping_sub(before_gmtoff as pg_time_t);
        if (before_gmtoff > 0 && mytime < 0 && beforetime > 0)
            || (before_gmtoff <= 0 && mytime > 0 && beforetime < 0)
        {
            break 'overflow;
        }
        aftertime = mytime.wrapping_sub(after_gmtoff as pg_time_t);
        if (after_gmtoff > 0 && mytime < 0 && aftertime > 0)
            || (after_gmtoff <= 0 && mytime > 0 && aftertime < 0)
        {
            break 'overflow;
        }

        /*
         * If both before or both after the boundary time, we know what to do. The
         * boundary time itself is considered to be after the transition, which
         * means we can accept aftertime == boundary in the second case.
         */
        if beforetime < boundary && aftertime < boundary {
            (*tm).tm_isdst = before_isdst;
            *tp = beforetime;
            return -(before_gmtoff as c_int);
        }
        if beforetime > boundary && aftertime >= boundary {
            (*tm).tm_isdst = after_isdst;
            *tp = aftertime;
            return -(after_gmtoff as c_int);
        }

        /*
         * It's an invalid or ambiguous time due to timezone transition.  In a
         * spring-forward transition, prefer the "before" interpretation; in a
         * fall-back transition, prefer "after".  (We used to define and implement
         * this test as "prefer the standard-time interpretation", but that rule
         * does not help to resolve the behavior when both times are reported as
         * standard time; which does happen, eg Europe/Moscow in Oct 2014.  Also,
         * in some zones such as Europe/Dublin, there is widespread confusion
         * about which time offset is "standard" time, so it's fortunate that our
         * behavior doesn't depend on that.)
         */
        if beforetime > aftertime {
            (*tm).tm_isdst = before_isdst;
            *tp = beforetime;
            return -(before_gmtoff as c_int);
        }
        (*tm).tm_isdst = after_isdst;
        *tp = aftertime;
        return -(after_gmtoff as c_int);
    }

    /* overflow: */
    /* Given date is out of range, so assume UTC */
    (*tm).tm_isdst = 0;
    *tp = 0;
    0
}

/*
 * DetermineTimeZoneAbbrevOffset()
 *
 * Determine the GMT offset and DST flag to be attributed to a dynamic
 * time zone abbreviation, that is one whose meaning has changed over time.
 * *tm contains the local time at which the meaning should be determined,
 * and tm->tm_isdst receives the DST flag.
 *
 * This differs from the behavior of DetermineTimeZoneOffset() in that a
 * standard-time or daylight-time abbreviation forces use of the corresponding
 * GMT offset even when the zone was then in DS or standard time respectively.
 * (However, that happens only if we can match the given abbreviation to some
 * abbreviation that appears in the IANA timezone data.  Otherwise, we fall
 * back to doing DetermineTimeZoneOffset().)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DetermineTimeZoneAbbrevOffset(
    tm: *mut pg_tm,
    abbr: *const c_char,
    tzp: *mut pg_tz,
) -> c_int {
    let mut t: pg_time_t = 0;
    let zone_offset: c_int;
    let mut abbr_offset: c_int = 0;
    let mut abbr_isdst: c_int = 0;

    /*
     * Compute the UTC time we want to probe at.  (In event of overflow, we'll
     * probe at the epoch, which is a bit random but probably doesn't matter.)
     */
    zone_offset = DetermineTimeZoneOffsetInternal(tm, tzp, &raw mut t);

    /*
     * Try to match the abbreviation to something in the zone definition.
     */
    if DetermineTimeZoneAbbrevOffsetInternal(
        t,
        abbr,
        tzp,
        &raw mut abbr_offset,
        &raw mut abbr_isdst,
    ) {
        /* Success, so use the abbrev-specific answers. */
        (*tm).tm_isdst = abbr_isdst;
        return abbr_offset;
    }

    /*
     * No match, so use the answers we already got from
     * DetermineTimeZoneOffsetInternal.
     */
    zone_offset
}

/*
 * DetermineTimeZoneAbbrevOffsetTS()
 *
 * As above but the probe time is specified as a TimestampTz (hence, UTC time),
 * and DST status is returned into *isdst rather than into tm->tm_isdst.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DetermineTimeZoneAbbrevOffsetTS(
    ts: TimestampTz,
    abbr: *const c_char,
    tzp: *mut pg_tz,
    isdst: *mut c_int,
) -> c_int {
    pg_func!(DetermineTimeZoneAbbrevOffsetTS);
    let t: pg_time_t = timestamptz_to_time_t(ts);
    let zone_offset: c_int;
    let mut abbr_offset: c_int = 0;
    let mut tz: c_int = 0;
    let mut tm: MaybeUninit<pg_tm> = MaybeUninit::uninit();
    let mut fsec: fsec_t = 0;

    /*
     * If the abbrev matches anything in the zone data, this is pretty easy.
     */
    if DetermineTimeZoneAbbrevOffsetInternal(t, abbr, tzp, &raw mut abbr_offset, isdst) {
        return abbr_offset;
    }

    /*
     * Else, break down the timestamp so we can use DetermineTimeZoneOffset.
     */
    if timestamp2tm(
        ts,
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

    zone_offset = DetermineTimeZoneOffset(tm.as_mut_ptr(), tzp);
    *isdst = (*tm.as_ptr()).tm_isdst;
    zone_offset
}

/*
 * DetermineTimeZoneAbbrevOffsetInternal()
 *
 * Workhorse for above two functions: work from a pg_time_t probe instant.
 * On success, return GMT offset and DST status into *offset and *isdst.
 */
unsafe fn DetermineTimeZoneAbbrevOffsetInternal(
    t: pg_time_t,
    abbr: *const c_char,
    tzp: *mut pg_tz,
    offset: *mut c_int,
    isdst: *mut c_int,
) -> bool {
    let mut upabbr: [c_char; (TZ_STRLEN_MAX + 1) as usize] = [0; (TZ_STRLEN_MAX + 1) as usize];
    let mut p: *mut c_uchar;
    let mut gmtoff: c_long = 0;

    /* We need to force the abbrev to upper case */
    strlcpy(upabbr.as_mut_ptr(), abbr, size_of_val(&upabbr) as _);
    p = upabbr.as_mut_ptr() as *mut c_uchar;
    while *p != 0 {
        *p = pg_toupper(*p);
        p = p.add(1);
    }

    /* Look up the abbrev's meaning at this time in this zone */
    if pg_interpret_timezone_abbrev(upabbr.as_ptr(), &raw const t, &raw mut gmtoff, isdst, tzp) {
        /* Change sign to agree with DetermineTimeZoneOffset() */
        *offset = (-gmtoff) as c_int;
        return true;
    }
    false
}

/*
 * TimeZoneAbbrevIsKnown()
 *
 * Detect whether the given string is a time zone abbreviation that's known
 * in the specified TZDB timezone, and if so whether it's fixed or varying
 * meaning.  The match is not case-sensitive.
 */
unsafe fn TimeZoneAbbrevIsKnown(
    abbr: *const c_char,
    tzp: *mut pg_tz,
    isfixed: *mut bool,
    offset: *mut c_int,
    isdst: *mut c_int,
) -> bool {
    let mut upabbr: [c_char; (TZ_STRLEN_MAX + 1) as usize] = [0; (TZ_STRLEN_MAX + 1) as usize];
    let mut p: *mut c_uchar;
    let mut gmtoff: c_long = 0;

    /* We need to force the abbrev to upper case */
    strlcpy(upabbr.as_mut_ptr(), abbr, size_of_val(&upabbr) as _);
    p = upabbr.as_mut_ptr() as *mut c_uchar;
    while *p != 0 {
        *p = pg_toupper(*p);
        p = p.add(1);
    }

    /* Look up the abbrev's meaning in this zone */
    if pg_timezone_abbrev_is_known(upabbr.as_ptr(), isfixed, &raw mut gmtoff, isdst, tzp) {
        /* Change sign to agree with DetermineTimeZoneOffset() */
        *offset = (-gmtoff) as c_int;
        return true;
    }
    false
}

/*
 * DecodeTimeOnly()
 * Interpret parsed string as time fields only.
 * Returns 0 if successful, DTERR code if bogus input detected.
 *
 * Inputs are field[] and ftype[] arrays, of length nf.
 * Other arguments are outputs.
 *
 * Note that support for time zone is here for
 * SQL TIME WITH TIME ZONE, but it reveals
 * bogosity with SQL date/time standards, since
 * we must infer a time zone from current time.
 * - thomas 2000-03-10
 * Allow specifying date to get a better time zone,
 * if time zones are allowed. - thomas 2001-12-26
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DecodeTimeOnly(
    field: *mut *mut c_char,
    ftype: *mut c_int,
    nf: c_int,
    dtype: *mut c_int,
    tm: *mut pg_tm,
    fsec: *mut fsec_t,
    tzp: *mut c_int,
    extra: *mut DateTimeErrorExtra,
) -> c_int {
    let mut fmask: c_int = 0;
    let mut tmask: c_int = 0;
    let mut type_: c_int = 0;
    let mut ptype: c_int = 0; /* "prefix type" for ISO and Julian formats */
    let mut i: c_int;
    let mut val: c_int = 0;
    let mut dterr: c_int;
    let mut isjulian: bool = false;
    let mut is2digits: bool = false;
    let mut bc: bool = false;
    let mut mer: c_int = HR24;
    let mut namedTz: *mut pg_tz = null_mut();
    let mut abbrevTz: *mut pg_tz = null_mut();
    let mut abbrev: *mut c_char = null_mut();
    let mut valtz: *mut pg_tz = null_mut();

    *dtype = DTK_TIME;
    (*tm).tm_hour = 0;
    (*tm).tm_min = 0;
    (*tm).tm_sec = 0;
    *fsec = 0;
    /* don't know daylight savings time status apriori */
    (*tm).tm_isdst = -1;

    if !tzp.is_null() {
        *tzp = 0;
    }

    i = 0;
    while i < nf {
        match *ftype.add(i as usize) {
            DTK_DATE => {
                /*
                 * Time zone not allowed? Then should not accept dates or time
                 * zones no matter what else!
                 */
                if tzp.is_null() {
                    return DTERR_BAD_FORMAT;
                }

                /* Under limited circumstances, we will accept a date... */
                if i == 0
                    && nf >= 2
                    && (*ftype.add((nf - 1) as usize) == DTK_DATE || *ftype.add(1) == DTK_TIME)
                {
                    dterr = DecodeDate(
                        *field.add(i as usize),
                        fmask,
                        &raw mut tmask,
                        &raw mut is2digits,
                        tm,
                    );
                    if dterr != 0 {
                        return dterr;
                    }
                }
                /* otherwise, this is a time and/or time zone */
                else if isdigit(**field.add(i as usize) as c_uchar as c_int) != 0 {
                    let cp: *mut c_char;

                    /*
                     * Starts with a digit but we already have a time
                     * field? Then we are in trouble with time already...
                     */
                    if (fmask & DTK_TIME_M) == DTK_TIME_M {
                        return DTERR_BAD_FORMAT;
                    }

                    /*
                     * Should not get here and fail. Sanity check only...
                     */
                    cp = strchr(*field.add(i as usize), b'-' as c_int);
                    if cp.is_null() {
                        return DTERR_BAD_FORMAT;
                    }

                    /* Get the time zone from the end of the string */
                    dterr = DecodeTimezone(cp, tzp);
                    if dterr != 0 {
                        return dterr;
                    }
                    *cp = b'\0' as c_char;

                    /*
                     * Then read the rest of the field as a concatenated
                     * time
                     */
                    dterr = DecodeNumberField(
                        strlen(*field.add(i as usize)) as c_int,
                        *field.add(i as usize),
                        fmask | DTK_DATE_M,
                        &raw mut tmask,
                        tm,
                        fsec,
                        &raw mut is2digits,
                    );
                    if dterr < 0 {
                        return dterr;
                    }
                    *ftype.add(i as usize) = dterr;

                    tmask |= DTK_M(TZ);
                } else {
                    namedTz = pg_tzset(*field.add(i as usize));
                    if namedTz.is_null() {
                        (*extra).dtee_timezone = *field.add(i as usize);
                        return DTERR_BAD_TIMEZONE;
                    }
                    /* we'll apply the zone setting below */
                    *ftype.add(i as usize) = DTK_TZ;
                    tmask = DTK_M(TZ);
                }
            }

            DTK_TIME => {
                /*
                 * This might be an ISO time following a "t" field.
                 */
                if ptype != 0 {
                    if ptype != DTK_TIME {
                        return DTERR_BAD_FORMAT;
                    }
                    ptype = 0;
                }

                dterr = DecodeTime(
                    *field.add(i as usize),
                    fmask | DTK_DATE_M,
                    INTERVAL_FULL_RANGE,
                    &raw mut tmask,
                    tm,
                    fsec,
                );
                if dterr != 0 {
                    return dterr;
                }
            }

            DTK_TZ => {
                let mut tz: c_int = 0;

                if tzp.is_null() {
                    return DTERR_BAD_FORMAT;
                }

                dterr = DecodeTimezone(*field.add(i as usize), &raw mut tz);
                if dterr != 0 {
                    return dterr;
                }
                *tzp = tz;
                tmask = DTK_M(TZ);
            }

            DTK_NUMBER => {
                /*
                 * Deal with cases where previous field labeled this one
                 */
                if ptype != 0 {
                    let mut cp: *mut c_char = null_mut();
                    let value: c_int;

                    *errno() = 0;
                    value = dt_strtoint(*field.add(i as usize), &raw mut cp, 10);
                    if *errno() == ERANGE {
                        return DTERR_FIELD_OVERFLOW;
                    }
                    if *cp != b'.' as c_char && *cp != b'\0' as c_char {
                        return DTERR_BAD_FORMAT;
                    }

                    match ptype {
                        DTK_JULIAN => {
                            /* previous field was a label for "julian date" */
                            if tzp.is_null() {
                                return DTERR_BAD_FORMAT;
                            }
                            if value < 0 {
                                return DTERR_FIELD_OVERFLOW;
                            }
                            tmask = DTK_DATE_M;
                            j2date(
                                value,
                                &raw mut (*tm).tm_year,
                                &raw mut (*tm).tm_mon,
                                &raw mut (*tm).tm_mday,
                            );
                            isjulian = true;

                            if *cp == b'.' as c_char {
                                let mut time: c_double = 0.0;

                                dterr = ParseFraction(cp, &raw mut time);
                                if dterr != 0 {
                                    return dterr;
                                }
                                time *= USECS_PER_DAY as c_double;
                                /*
                                 * In range: ParseFraction accepts only "."
                                 * followed by digits, so time is in
                                 * 0..USECS_PER_DAY.
                                 */
                                dt2time(
                                    time as Timestamp,
                                    &raw mut (*tm).tm_hour,
                                    &raw mut (*tm).tm_min,
                                    &raw mut (*tm).tm_sec,
                                    fsec,
                                );
                                tmask |= DTK_TIME_M;
                            }
                        }

                        DTK_TIME => {
                            /* previous field was "t" for ISO time */
                            dterr = DecodeNumberField(
                                strlen(*field.add(i as usize)) as c_int,
                                *field.add(i as usize),
                                fmask | DTK_DATE_M,
                                &raw mut tmask,
                                tm,
                                fsec,
                                &raw mut is2digits,
                            );
                            if dterr < 0 {
                                return dterr;
                            }
                            *ftype.add(i as usize) = dterr;

                            if tmask != DTK_TIME_M {
                                return DTERR_BAD_FORMAT;
                            }
                        }

                        _ => {
                            return DTERR_BAD_FORMAT;
                        }
                    }

                    ptype = 0;
                    *dtype = DTK_DATE;
                } else {
                    let cp: *mut c_char;
                    let flen: c_int;

                    flen = strlen(*field.add(i as usize)) as c_int;
                    cp = strchr(*field.add(i as usize), b'.' as c_int);

                    /* Embedded decimal? */
                    if !cp.is_null() {
                        /*
                         * Under limited circumstances, we will accept a
                         * date...
                         */
                        if i == 0 && nf >= 2 && *ftype.add((nf - 1) as usize) == DTK_DATE {
                            dterr = DecodeDate(
                                *field.add(i as usize),
                                fmask,
                                &raw mut tmask,
                                &raw mut is2digits,
                                tm,
                            );
                            if dterr != 0 {
                                return dterr;
                            }
                        }
                        /* embedded decimal and several digits before? */
                        else if (flen as usize).wrapping_sub(strlen(cp)) > 2 {
                            /*
                             * Interpret as a concatenated date or time Set
                             * the type field to allow decoding other fields
                             * later. Example: 20011223 or 040506
                             */
                            dterr = DecodeNumberField(
                                flen,
                                *field.add(i as usize),
                                fmask | DTK_DATE_M,
                                &raw mut tmask,
                                tm,
                                fsec,
                                &raw mut is2digits,
                            );
                            if dterr < 0 {
                                return dterr;
                            }
                            *ftype.add(i as usize) = dterr;
                        } else {
                            return DTERR_BAD_FORMAT;
                        }
                    } else if flen > 4 {
                        dterr = DecodeNumberField(
                            flen,
                            *field.add(i as usize),
                            fmask | DTK_DATE_M,
                            &raw mut tmask,
                            tm,
                            fsec,
                            &raw mut is2digits,
                        );
                        if dterr < 0 {
                            return dterr;
                        }
                        *ftype.add(i as usize) = dterr;
                    }
                    /* otherwise it is a single date/time field... */
                    else {
                        dterr = DecodeNumber(
                            flen,
                            *field.add(i as usize),
                            false,
                            fmask | DTK_DATE_M,
                            &raw mut tmask,
                            tm,
                            fsec,
                            &raw mut is2digits,
                        );
                        if dterr != 0 {
                            return dterr;
                        }
                    }
                }
            }

            DTK_STRING | DTK_SPECIAL => {
                /* timezone abbrevs take precedence over built-in tokens */
                dterr = DecodeTimezoneAbbrev(
                    i,
                    *field.add(i as usize),
                    &raw mut type_,
                    &raw mut val,
                    &raw mut valtz,
                    extra,
                );
                if dterr != 0 {
                    return dterr;
                }
                if type_ == UNKNOWN_FIELD {
                    type_ = DecodeSpecial(i, *field.add(i as usize), &raw mut val);
                }
                if type_ == IGNORE_DTF {
                    i += 1;
                    continue;
                }

                tmask = DTK_M(type_);
                match type_ {
                    RESERV => match val {
                        DTK_NOW => {
                            tmask = DTK_TIME_M;
                            *dtype = DTK_TIME;
                            GetCurrentTimeUsec(tm, fsec, null_mut());
                        }

                        DTK_ZULU => {
                            tmask = DTK_TIME_M | DTK_M(TZ);
                            *dtype = DTK_TIME;
                            (*tm).tm_hour = 0;
                            (*tm).tm_min = 0;
                            (*tm).tm_sec = 0;
                            (*tm).tm_isdst = 0;
                        }

                        _ => {
                            return DTERR_BAD_FORMAT;
                        }
                    },

                    DTZMOD => {
                        /*
                         * daylight savings time modifier (solves "MET DST"
                         * syntax)
                         */
                        tmask |= DTK_M(DTZ);
                        (*tm).tm_isdst = 1;
                        if tzp.is_null() {
                            return DTERR_BAD_FORMAT;
                        }
                        *tzp = (*tzp).wrapping_sub(val);
                    }

                    DTZ => {
                        /*
                         * set mask for TZ here _or_ check for DTZ later when
                         * getting default timezone
                         */
                        tmask |= DTK_M(TZ);
                        (*tm).tm_isdst = 1;
                        if tzp.is_null() {
                            return DTERR_BAD_FORMAT;
                        }
                        *tzp = val.wrapping_neg();
                        *ftype.add(i as usize) = DTK_TZ;
                    }

                    TZ => {
                        (*tm).tm_isdst = 0;
                        if tzp.is_null() {
                            return DTERR_BAD_FORMAT;
                        }
                        *tzp = val.wrapping_neg();
                        *ftype.add(i as usize) = DTK_TZ;
                    }

                    DYNTZ => {
                        tmask |= DTK_M(TZ);
                        if tzp.is_null() {
                            return DTERR_BAD_FORMAT;
                        }
                        /* we'll determine the actual offset later */
                        abbrevTz = valtz;
                        abbrev = *field.add(i as usize);
                        *ftype.add(i as usize) = DTK_TZ;
                    }

                    AMPM => {
                        mer = val;
                    }

                    ADBC => {
                        bc = val == BC;
                    }

                    UNITS => {
                        tmask = 0;
                        /* reject consecutive unhandled units */
                        if ptype != 0 {
                            return DTERR_BAD_FORMAT;
                        }
                        ptype = val;
                    }

                    ISOTIME => {
                        tmask = 0;
                        /* reject consecutive unhandled units */
                        if ptype != 0 {
                            return DTERR_BAD_FORMAT;
                        }
                        ptype = val;
                    }

                    UNKNOWN_FIELD => {
                        /*
                         * Before giving up and declaring error, check to see
                         * if it is an all-alpha timezone name.
                         */
                        namedTz = pg_tzset(*field.add(i as usize));
                        if namedTz.is_null() {
                            return DTERR_BAD_FORMAT;
                        }
                        /* we'll apply the zone setting below */
                        tmask = DTK_M(TZ);
                    }

                    _ => {
                        return DTERR_BAD_FORMAT;
                    }
                }
            }

            _ => {
                return DTERR_BAD_FORMAT;
            }
        }

        if (tmask & fmask) != 0 {
            return DTERR_BAD_FORMAT;
        }
        fmask |= tmask;
        i += 1;
    } /* end loop over fields */

    /* reject if prefix type appeared and was never handled */
    if ptype != 0 {
        return DTERR_BAD_FORMAT;
    }

    /* do final checking/adjustment of Y/M/D fields */
    dterr = ValidateDate(fmask, isjulian, is2digits, bc, tm);
    if dterr != 0 {
        return dterr;
    }

    /* handle AM/PM */
    if mer != HR24 && (*tm).tm_hour > HOURS_PER_DAY / 2 {
        return DTERR_FIELD_OVERFLOW;
    }
    if mer == AM && (*tm).tm_hour == HOURS_PER_DAY / 2 {
        (*tm).tm_hour = 0;
    } else if mer == PM && (*tm).tm_hour != HOURS_PER_DAY / 2 {
        (*tm).tm_hour = (*tm).tm_hour.wrapping_add(HOURS_PER_DAY / 2);
    }

    /* check for time overflow */
    if time_overflows((*tm).tm_hour, (*tm).tm_min, (*tm).tm_sec, *fsec) {
        return DTERR_FIELD_OVERFLOW;
    }

    if (fmask & DTK_TIME_M) != DTK_TIME_M {
        return DTERR_BAD_FORMAT;
    }

    /*
     * If we had a full timezone spec, compute the offset (we could not do it
     * before, because we may need the date to resolve DST status).
     */
    if !namedTz.is_null() {
        let mut gmtoff: c_long = 0;

        /* daylight savings time modifier disallowed with full TZ */
        if (fmask & DTK_M(DTZMOD)) != 0 {
            return DTERR_BAD_FORMAT;
        }

        /* if non-DST zone, we do not need to know the date */
        if pg_get_timezone_offset(namedTz, &raw mut gmtoff) {
            *tzp = (gmtoff as c_int).wrapping_neg();
        } else {
            /* a date has to be specified */
            if (fmask & DTK_DATE_M) != DTK_DATE_M {
                return DTERR_BAD_FORMAT;
            }
            *tzp = DetermineTimeZoneOffset(tm, namedTz);
        }
    }

    /*
     * Likewise, if we had a dynamic timezone abbreviation, resolve it now.
     */
    if !abbrevTz.is_null() {
        let mut tt: MaybeUninit<pg_tm> = MaybeUninit::uninit();
        let tmp: *mut pg_tm = tt.as_mut_ptr();

        /*
         * daylight savings time modifier but no standard timezone? then error
         */
        if (fmask & DTK_M(DTZMOD)) != 0 {
            return DTERR_BAD_FORMAT;
        }

        if (fmask & DTK_DATE_M) == 0 {
            GetCurrentDateTime(tmp);
        } else {
            /* a date has to be specified */
            if (fmask & DTK_DATE_M) != DTK_DATE_M {
                return DTERR_BAD_FORMAT;
            }
            (*tmp).tm_year = (*tm).tm_year;
            (*tmp).tm_mon = (*tm).tm_mon;
            (*tmp).tm_mday = (*tm).tm_mday;
        }
        (*tmp).tm_hour = (*tm).tm_hour;
        (*tmp).tm_min = (*tm).tm_min;
        (*tmp).tm_sec = (*tm).tm_sec;
        *tzp = DetermineTimeZoneAbbrevOffset(tmp, abbrev, abbrevTz);
        (*tm).tm_isdst = (*tmp).tm_isdst;
    }

    /* timezone not specified? then use session timezone */
    if !tzp.is_null() && (fmask & DTK_M(TZ)) == 0 {
        let mut tt: MaybeUninit<pg_tm> = MaybeUninit::uninit();
        let tmp: *mut pg_tm = tt.as_mut_ptr();

        /*
         * daylight savings time modifier but no standard timezone? then error
         */
        if (fmask & DTK_M(DTZMOD)) != 0 {
            return DTERR_BAD_FORMAT;
        }

        if (fmask & DTK_DATE_M) == 0 {
            GetCurrentDateTime(tmp);
        } else {
            /* a date has to be specified */
            if (fmask & DTK_DATE_M) != DTK_DATE_M {
                return DTERR_BAD_FORMAT;
            }
            (*tmp).tm_year = (*tm).tm_year;
            (*tmp).tm_mon = (*tm).tm_mon;
            (*tmp).tm_mday = (*tm).tm_mday;
        }
        (*tmp).tm_hour = (*tm).tm_hour;
        (*tmp).tm_min = (*tm).tm_min;
        (*tmp).tm_sec = (*tm).tm_sec;
        *tzp = DetermineTimeZoneOffset(tmp, session_timezone);
        (*tm).tm_isdst = (*tmp).tm_isdst;
    }

    0
}

/*
 * DecodeDate()
 * Decode date string which includes delimiters.
 * Return 0 if okay, a DTERR code if not.
 *
 *	str: field to be parsed
 *	fmask: bitmask for field types already seen
 *	*tmask: receives bitmask for fields found here
 *	*is2digits: set to true if we find 2-digit year
 *	*tm: field values are stored into appropriate members of this struct
 */
unsafe fn DecodeDate(
    mut str: *mut c_char,
    mut fmask: c_int,
    tmask: *mut c_int,
    is2digits: *mut bool,
    tm: *mut pg_tm,
) -> c_int {
    let mut fsec: fsec_t = 0;
    let mut nf: c_int = 0;
    let mut i: c_int;
    let mut len: c_int;
    let mut dterr: c_int;
    let mut haveTextMonth: bool = false;
    let mut type_: c_int;
    let mut val: c_int = 0;
    let mut dmask: c_int = 0;
    let mut field: [*mut c_char; MAXDATEFIELDS as usize] = [null_mut(); MAXDATEFIELDS as usize];

    *tmask = 0;

    /* parse this string... */
    while *str != b'\0' as c_char && nf < MAXDATEFIELDS {
        /* skip field separators */
        while *str != b'\0' as c_char && isalnum(*str as c_uchar as c_int) == 0 {
            str = str.add(1);
        }

        if *str == b'\0' as c_char {
            return DTERR_BAD_FORMAT; /* end of string after separator */
        }

        /* nf < MAXDATEFIELDS by the loop condition */
        field[nf as usize] = str;
        if isdigit(*str as c_uchar as c_int) != 0 {
            while isdigit(*str as c_uchar as c_int) != 0 {
                str = str.add(1);
            }
        } else if isalpha(*str as c_uchar as c_int) != 0 {
            while isalpha(*str as c_uchar as c_int) != 0 {
                str = str.add(1);
            }
        }

        /* Just get rid of any non-digit, non-alpha characters... */
        if *str != b'\0' as c_char {
            *str = b'\0' as c_char;
            str = str.add(1);
        }
        nf += 1;
    }

    /* look first for text fields, since that will be unambiguous month */
    i = 0;
    while i < nf {
        if isalpha(*field[i as usize] as c_uchar as c_int) != 0 {
            type_ = DecodeSpecial(i, field[i as usize], &raw mut val);
            if type_ == IGNORE_DTF {
                i += 1;
                continue;
            }

            dmask = DTK_M(type_);
            match type_ {
                MONTH => {
                    (*tm).tm_mon = val;
                    haveTextMonth = true;
                }

                _ => {
                    return DTERR_BAD_FORMAT;
                }
            }
            if (fmask & dmask) != 0 {
                return DTERR_BAD_FORMAT;
            }

            fmask |= dmask;
            *tmask |= dmask;

            /* mark this field as being completed */
            field[i as usize] = null_mut();
        }
        i += 1;
    }

    /* now pick up remaining numeric fields */
    i = 0;
    while i < nf {
        if field[i as usize].is_null() {
            i += 1;
            continue;
        }

        len = strlen(field[i as usize]) as c_int;
        if len <= 0 {
            return DTERR_BAD_FORMAT;
        }

        dterr = DecodeNumber(
            len,
            field[i as usize],
            haveTextMonth,
            fmask,
            &raw mut dmask,
            tm,
            &raw mut fsec,
            is2digits,
        );
        if dterr != 0 {
            return dterr;
        }

        if (fmask & dmask) != 0 {
            return DTERR_BAD_FORMAT;
        }

        fmask |= dmask;
        *tmask |= dmask;
        i += 1;
    }

    if (fmask & !(DTK_M(DOY) | DTK_M(TZ))) != DTK_DATE_M {
        return DTERR_BAD_FORMAT;
    }

    /* validation of the field values must wait until ValidateDate() */

    0
}

/*
 * ValidateDate()
 * Check valid year/month/day values, handle BC and DOY cases
 * Return 0 if okay, a DTERR code if not.
 */
#[unsafe(no_mangle)]
#[allow(clippy::collapsible_if)] /* the C's shape */
pub unsafe extern "C" fn ValidateDate(
    fmask: c_int,
    isjulian: bool,
    is2digits: bool,
    bc: bool,
    tm: *mut pg_tm,
) -> c_int {
    if (fmask & DTK_M(YEAR)) != 0 {
        if isjulian {
            /* tm_year is correct and should not be touched */
        } else if bc {
            /* there is no year zero in AD/BC notation */
            if (*tm).tm_year <= 0 {
                return DTERR_FIELD_OVERFLOW;
            }
            /* internally, we represent 1 BC as year zero, 2 BC as -1, etc */
            (*tm).tm_year = -((*tm).tm_year - 1);
        } else if is2digits {
            /* process 1 or 2-digit input as 1970-2069 AD, allow '0' and '00' */
            if (*tm).tm_year < 0 {
                /* just paranoia */
                return DTERR_FIELD_OVERFLOW;
            }
            if (*tm).tm_year < 70 {
                (*tm).tm_year += 2000;
            } else if (*tm).tm_year < 100 {
                (*tm).tm_year += 1900;
            }
        } else {
            /* there is no year zero in AD/BC notation */
            if (*tm).tm_year <= 0 {
                return DTERR_FIELD_OVERFLOW;
            }
        }
    }

    /* now that we have correct year, decode DOY */
    if (fmask & DTK_M(DOY)) != 0 {
        j2date(
            date2j((*tm).tm_year, 1, 1)
                .wrapping_add((*tm).tm_yday)
                .wrapping_sub(1),
            &raw mut (*tm).tm_year,
            &raw mut (*tm).tm_mon,
            &raw mut (*tm).tm_mday,
        );
    }

    /* check for valid month */
    if (fmask & DTK_M(MONTH)) != 0 {
        if (*tm).tm_mon < 1 || (*tm).tm_mon > MONTHS_PER_YEAR {
            return DTERR_MD_FIELD_OVERFLOW;
        }
    }

    /* minimal check for valid day */
    if (fmask & DTK_M(DAY)) != 0 {
        if (*tm).tm_mday < 1 || (*tm).tm_mday > 31 {
            return DTERR_MD_FIELD_OVERFLOW;
        }
    }

    if (fmask & DTK_DATE_M) == DTK_DATE_M {
        /*
         * Check for valid day of month, now that we know for sure the month
         * and year.  Note we don't use MD_FIELD_OVERFLOW here, since it seems
         * unlikely that "Feb 29" is a YMD-order error.
         */
        /*
         * The index is in range: DTK_DATE_M includes DTK_M(MONTH), so the
         * month was checked to be 1..12 above, and isleap() is 0 or 1.
         */
        if (*tm).tm_mday > day_tab[isleap((*tm).tm_year) as usize][((*tm).tm_mon - 1) as usize] {
            return DTERR_FIELD_OVERFLOW;
        }
    }

    0
}

/*
 * DecodeTimeCommon()
 * Decode time string which includes delimiters.
 * Return 0 if okay, a DTERR code if not.
 * tmask and itm are output parameters.
 *
 * This code is shared between the timestamp and interval cases.
 * We return a struct pg_itm (of which only the tm_usec, tm_sec, tm_min,
 * and tm_hour fields are used) and let the wrapper functions below
 * convert and range-check as necessary.
 */
#[allow(unused_variables)] /* fmask is unused, as in the C */
unsafe fn DecodeTimeCommon(
    str: *mut c_char,
    fmask: c_int,
    range: c_int,
    tmask: *mut c_int,
    itm: *mut pg_itm,
) -> c_int {
    let mut cp: *mut c_char = null_mut();
    let dterr: c_int;
    let mut fsec: fsec_t = 0;

    *tmask = DTK_TIME_M;

    *errno() = 0;
    (*itm).tm_hour = dt_strtoi64(str, &raw mut cp, 10);
    if *errno() == ERANGE {
        return DTERR_FIELD_OVERFLOW;
    }
    if *cp != b':' as c_char {
        return DTERR_BAD_FORMAT;
    }
    *errno() = 0;
    (*itm).tm_min = dt_strtoint(cp.add(1), &raw mut cp, 10);
    if *errno() == ERANGE {
        return DTERR_FIELD_OVERFLOW;
    }
    if *cp == b'\0' as c_char {
        (*itm).tm_sec = 0;
        /* If it's a MINUTE TO SECOND interval, take 2 fields as being mm:ss */
        if range == (INTERVAL_MASK(MINUTE) | INTERVAL_MASK(SECOND)) {
            if (*itm).tm_hour > INT_MAX as int64 || (*itm).tm_hour < INT_MIN as int64 {
                return DTERR_FIELD_OVERFLOW;
            }
            (*itm).tm_sec = (*itm).tm_min;
            /* In range: tested just above */
            (*itm).tm_min = (*itm).tm_hour as c_int;
            (*itm).tm_hour = 0;
        }
    } else if *cp == b'.' as c_char {
        /* always assume mm:ss.sss is MINUTE TO SECOND */
        dterr = ParseFractionalSecond(cp, &raw mut fsec);
        if dterr != 0 {
            return dterr;
        }
        if (*itm).tm_hour > INT_MAX as int64 || (*itm).tm_hour < INT_MIN as int64 {
            return DTERR_FIELD_OVERFLOW;
        }
        (*itm).tm_sec = (*itm).tm_min;
        /* In range: tested just above */
        (*itm).tm_min = (*itm).tm_hour as c_int;
        (*itm).tm_hour = 0;
    } else if *cp == b':' as c_char {
        *errno() = 0;
        (*itm).tm_sec = dt_strtoint(cp.add(1), &raw mut cp, 10);
        if *errno() == ERANGE {
            return DTERR_FIELD_OVERFLOW;
        }
        if *cp == b'.' as c_char {
            dterr = ParseFractionalSecond(cp, &raw mut fsec);
            if dterr != 0 {
                return dterr;
            }
        } else if *cp != b'\0' as c_char {
            return DTERR_BAD_FORMAT;
        }
    } else {
        return DTERR_BAD_FORMAT;
    }

    /* do a sanity check; but caller must check the range of tm_hour */
    if (*itm).tm_hour < 0
        || (*itm).tm_min < 0
        || (*itm).tm_min > MINS_PER_HOUR - 1
        || (*itm).tm_sec < 0
        || (*itm).tm_sec > SECS_PER_MINUTE
        || fsec < 0
        || fsec as int64 > USECS_PER_SEC
    {
        return DTERR_FIELD_OVERFLOW;
    }

    (*itm).tm_usec = fsec as c_int;

    0
}

/*
 * DecodeTime()
 * Decode time string which includes delimiters.
 * Return 0 if okay, a DTERR code if not.
 *
 * This version is used for timestamps.  The results are returned into
 * the tm_hour/tm_min/tm_sec fields of *tm, and microseconds into *fsec.
 */
unsafe fn DecodeTime(
    str: *mut c_char,
    fmask: c_int,
    range: c_int,
    tmask: *mut c_int,
    tm: *mut pg_tm,
    fsec: *mut fsec_t,
) -> c_int {
    let mut itm: MaybeUninit<pg_itm> = MaybeUninit::uninit();
    let dterr: c_int;

    dterr = DecodeTimeCommon(str, fmask, range, tmask, itm.as_mut_ptr());
    if dterr != 0 {
        return dterr;
    }

    if (*itm.as_ptr()).tm_hour > INT_MAX as int64 {
        return DTERR_FIELD_OVERFLOW;
    }
    /* In range: DecodeTimeCommon checked tm_hour >= 0, and it is tested above */
    (*tm).tm_hour = (*itm.as_ptr()).tm_hour as c_int;
    (*tm).tm_min = (*itm.as_ptr()).tm_min;
    (*tm).tm_sec = (*itm.as_ptr()).tm_sec;
    *fsec = (*itm.as_ptr()).tm_usec;

    0
}

/*
 * DecodeTimeForInterval()
 * Decode time string which includes delimiters.
 * Return 0 if okay, a DTERR code if not.
 *
 * This version is used for intervals.  The results are returned into
 * itm_in->tm_usec.
 */
unsafe fn DecodeTimeForInterval(
    str: *mut c_char,
    fmask: c_int,
    range: c_int,
    tmask: *mut c_int,
    itm_in: *mut pg_itm_in,
) -> c_int {
    let mut itm: MaybeUninit<pg_itm> = MaybeUninit::uninit();
    let dterr: c_int;

    dterr = DecodeTimeCommon(str, fmask, range, tmask, itm.as_mut_ptr());
    if dterr != 0 {
        return dterr;
    }

    (*itm_in).tm_usec = (*itm.as_ptr()).tm_usec as int64;
    if !int64_multiply_add(
        (*itm.as_ptr()).tm_hour,
        USECS_PER_HOUR,
        &raw mut (*itm_in).tm_usec,
    ) || !int64_multiply_add(
        (*itm.as_ptr()).tm_min as int64,
        USECS_PER_MINUTE,
        &raw mut (*itm_in).tm_usec,
    ) || !int64_multiply_add(
        (*itm.as_ptr()).tm_sec as int64,
        USECS_PER_SEC,
        &raw mut (*itm_in).tm_usec,
    ) {
        return DTERR_FIELD_OVERFLOW;
    }

    0
}

/*
 * DecodeNumber()
 * Interpret plain numeric field as a date value in context.
 * Return 0 if okay, a DTERR code if not.
 */
#[allow(clippy::too_many_arguments, clippy::manual_range_contains)]
unsafe fn DecodeNumber(
    flen: c_int,
    str: *mut c_char,
    haveTextMonth: bool,
    fmask: c_int,
    tmask: *mut c_int,
    tm: *mut pg_tm,
    fsec: *mut fsec_t,
    is2digits: *mut bool,
) -> c_int {
    let val: c_int;
    let mut cp: *mut c_char = null_mut();
    let mut dterr: c_int;

    *tmask = 0;

    *errno() = 0;
    val = dt_strtoint(str, &raw mut cp, 10);
    if *errno() == ERANGE {
        return DTERR_FIELD_OVERFLOW;
    }
    if cp == str {
        return DTERR_BAD_FORMAT;
    }

    if *cp == b'.' as c_char {
        /*
         * More than two digits before decimal point? Then could be a date or
         * a run-together time: 2001.360 20011225 040506.789
         */
        if cp.offset_from(str) > 2 {
            dterr = DecodeNumberField(flen, str, fmask | DTK_DATE_M, tmask, tm, fsec, is2digits);
            if dterr < 0 {
                return dterr;
            }
            return 0;
        }

        dterr = ParseFractionalSecond(cp, fsec);
        if dterr != 0 {
            return dterr;
        }
    } else if *cp != b'\0' as c_char {
        return DTERR_BAD_FORMAT;
    }

    /* Special case for day of year */
    if flen == 3 && (fmask & DTK_DATE_M) == DTK_M(YEAR) && val >= 1 && val <= 366 {
        *tmask = DTK_M(DOY) | DTK_M(MONTH) | DTK_M(DAY);
        (*tm).tm_yday = val;
        /* tm_mon and tm_mday can't actually be set yet ... */
        return 0;
    }

    /* Switch based on what we have so far */
    match fmask & DTK_DATE_M {
        0 => {
            /*
             * Nothing so far; make a decision about what we think the input
             * is.  There used to be lots of heuristics here, but the
             * consensus now is to be paranoid.  It *must* be either
             * YYYY-MM-DD (with a more-than-two-digit year field), or the
             * field order defined by DateOrder.
             */
            if flen >= 3 || DateOrder == DATEORDER_YMD {
                *tmask = DTK_M(YEAR);
                (*tm).tm_year = val;
            } else if DateOrder == DATEORDER_DMY {
                *tmask = DTK_M(DAY);
                (*tm).tm_mday = val;
            } else {
                *tmask = DTK_M(MONTH);
                (*tm).tm_mon = val;
            }
        }

        m if m == DTK_M(YEAR) => {
            /* Must be at second field of YY-MM-DD */
            *tmask = DTK_M(MONTH);
            (*tm).tm_mon = val;
        }

        m if m == DTK_M(MONTH) => {
            if haveTextMonth {
                /*
                 * We are at the first numeric field of a date that included a
                 * textual month name.  We want to support the variants
                 * MON-DD-YYYY, DD-MON-YYYY, and YYYY-MON-DD as unambiguous
                 * inputs.  We will also accept MON-DD-YY or DD-MON-YY in
                 * either DMY or MDY modes, as well as YY-MON-DD in YMD mode.
                 */
                if flen >= 3 || DateOrder == DATEORDER_YMD {
                    *tmask = DTK_M(YEAR);
                    (*tm).tm_year = val;
                } else {
                    *tmask = DTK_M(DAY);
                    (*tm).tm_mday = val;
                }
            } else {
                /* Must be at second field of MM-DD-YY */
                *tmask = DTK_M(DAY);
                (*tm).tm_mday = val;
            }
        }

        m if m == (DTK_M(YEAR) | DTK_M(MONTH)) => {
            if haveTextMonth {
                /* Need to accept DD-MON-YYYY even in YMD mode */
                if flen >= 3 && *is2digits {
                    /* Guess that first numeric field is day was wrong */
                    *tmask = DTK_M(DAY); /* YEAR is already set */
                    (*tm).tm_mday = (*tm).tm_year;
                    (*tm).tm_year = val;
                    *is2digits = false;
                } else {
                    *tmask = DTK_M(DAY);
                    (*tm).tm_mday = val;
                }
            } else {
                /* Must be at third field of YY-MM-DD */
                *tmask = DTK_M(DAY);
                (*tm).tm_mday = val;
            }
        }

        m if m == DTK_M(DAY) => {
            /* Must be at second field of DD-MM-YY */
            *tmask = DTK_M(MONTH);
            (*tm).tm_mon = val;
        }

        m if m == (DTK_M(MONTH) | DTK_M(DAY)) => {
            /* Must be at third field of DD-MM-YY or MM-DD-YY */
            *tmask = DTK_M(YEAR);
            (*tm).tm_year = val;
        }

        m if m == (DTK_M(YEAR) | DTK_M(MONTH) | DTK_M(DAY)) => {
            /* we have all the date, so it must be a time field */
            dterr = DecodeNumberField(flen, str, fmask, tmask, tm, fsec, is2digits);
            if dterr < 0 {
                return dterr;
            }
            return 0;
        }

        _ => {
            /* Anything else is bogus input */
            return DTERR_BAD_FORMAT;
        }
    }

    /*
     * When processing a year field, mark it for adjustment if it's only one
     * or two digits.
     */
    if *tmask == DTK_M(YEAR) {
        *is2digits = flen <= 2;
    }

    0
}

/*
 * DecodeNumberField()
 * Interpret numeric string as a concatenated date or time field.
 * Return a DTK token (>= 0) if successful, a DTERR code (< 0) if not.
 *
 * Use the context of previously decoded fields to help with
 * the interpretation.
 */
#[allow(clippy::collapsible_if, clippy::collapsible_else_if)] /* the C's shape */
unsafe fn DecodeNumberField(
    mut len: c_int,
    str: *mut c_char,
    fmask: c_int,
    tmask: *mut c_int,
    tm: *mut pg_tm,
    fsec: *mut fsec_t,
    is2digits: *mut bool,
) -> c_int {
    let cp: *mut c_char;

    /*
     * This function was originally meant to cope only with DTK_NUMBER fields,
     * but we now sometimes abuse it to parse (parts of) DTK_DATE fields,
     * which can contain letters and other punctuation.  Reject if it's not a
     * valid DTK_NUMBER, that is digits and decimal point(s).  (ParseFraction
     * will reject if there's more than one decimal point.)
     */
    if strspn(str, c"0123456789.".as_ptr()) != len as usize {
        return DTERR_BAD_FORMAT;
    }

    /*
     * Have a decimal point? Then this is a date or something with a seconds
     * field...
     */
    cp = strchr(str, b'.' as c_int);
    if !cp.is_null() {
        let dterr: c_int;

        /* Convert the fraction and store at *fsec */
        dterr = ParseFractionalSecond(cp, fsec);
        if dterr != 0 {
            return dterr;
        }
        /* Now truncate off the fraction for further processing */
        *cp = b'\0' as c_char;
        len = strlen(str) as c_int;
    }
    /* No decimal point and no complete date yet? */
    else if (fmask & DTK_DATE_M) != DTK_DATE_M {
        if len >= 6 {
            *tmask = DTK_DATE_M;

            /*
             * Start from end and consider first 2 as Day, next 2 as Month,
             * and the rest as Year.
             */
            (*tm).tm_mday = atoi(str.offset((len - 2) as isize));
            *str.offset((len - 2) as isize) = b'\0' as c_char;
            (*tm).tm_mon = atoi(str.offset((len - 4) as isize));
            *str.offset((len - 4) as isize) = b'\0' as c_char;
            (*tm).tm_year = atoi(str);
            if (len - 4) == 2 {
                *is2digits = true;
            }

            return DTK_DATE;
        }
    }

    /* not all time fields are specified? */
    if (fmask & DTK_TIME_M) != DTK_TIME_M {
        /* hhmmss */
        if len == 6 {
            *tmask = DTK_TIME_M;
            (*tm).tm_sec = atoi(str.add(4));
            *str.add(4) = b'\0' as c_char;
            (*tm).tm_min = atoi(str.add(2));
            *str.add(2) = b'\0' as c_char;
            (*tm).tm_hour = atoi(str);

            return DTK_TIME;
        }
        /* hhmm? */
        else if len == 4 {
            *tmask = DTK_TIME_M;
            (*tm).tm_sec = 0;
            (*tm).tm_min = atoi(str.add(2));
            *str.add(2) = b'\0' as c_char;
            (*tm).tm_hour = atoi(str);

            return DTK_TIME;
        }
    }

    DTERR_BAD_FORMAT
}

/*
 * DecodeTimezone()
 * Interpret string as a numeric timezone.
 *
 * Return 0 if okay (and set *tzp), a DTERR code if not okay.
 */
#[unsafe(no_mangle)]
#[allow(clippy::manual_range_contains)] /* the C's shape */
pub unsafe extern "C" fn DecodeTimezone(str: *const c_char, tzp: *mut c_int) -> c_int {
    let mut tz: c_int;
    let mut hr: c_int;
    let min: c_int;
    let mut sec: c_int = 0;
    let mut cp: *mut c_char = null_mut();

    /* leading character must be "+" or "-" */
    if *str != b'+' as c_char && *str != b'-' as c_char {
        return DTERR_BAD_FORMAT;
    }

    *errno() = 0;
    hr = dt_strtoint(str.add(1), &raw mut cp, 10);
    if *errno() == ERANGE {
        return DTERR_TZDISP_OVERFLOW;
    }

    /* explicit delimiter? */
    if *cp == b':' as c_char {
        *errno() = 0;
        min = dt_strtoint(cp.add(1), &raw mut cp, 10);
        if *errno() == ERANGE {
            return DTERR_TZDISP_OVERFLOW;
        }
        if *cp == b':' as c_char {
            *errno() = 0;
            sec = dt_strtoint(cp.add(1), &raw mut cp, 10);
            if *errno() == ERANGE {
                return DTERR_TZDISP_OVERFLOW;
            }
        }
    }
    /* otherwise, might have run things together... */
    else if *cp == b'\0' as c_char && strlen(str) > 3 {
        min = hr % 100;
        hr /= 100;
        /* we could, but don't, support a run-together hhmmss format */
    } else {
        min = 0;
    }

    /* Range-check the values; see notes in datatype/timestamp.h */
    if hr < 0 || hr > MAX_TZDISP_HOUR {
        return DTERR_TZDISP_OVERFLOW;
    }
    if min < 0 || min >= MINS_PER_HOUR {
        return DTERR_TZDISP_OVERFLOW;
    }
    if sec < 0 || sec >= SECS_PER_MINUTE {
        return DTERR_TZDISP_OVERFLOW;
    }

    /* Bounded by the range checks above */
    tz = (hr * MINS_PER_HOUR + min) * SECS_PER_MINUTE + sec;
    if *str == b'-' as c_char {
        tz = -tz;
    }

    *tzp = -tz;

    if *cp != b'\0' as c_char {
        return DTERR_BAD_FORMAT;
    }

    0
}

/*
 * DecodeTimezoneAbbrev()
 * Interpret string as a timezone abbreviation, if possible.
 *
 * Sets *ftype to an abbreviation type (TZ, DTZ, or DYNTZ), or UNKNOWN_FIELD if
 * string is not any known abbreviation.  On success, set *offset and *tz to
 * represent the UTC offset (for TZ or DTZ) or underlying zone (for DYNTZ).
 * Note that full timezone names (such as America/New_York) are not handled
 * here, mostly for historical reasons.
 *
 * The function result is 0 or a DTERR code; in the latter case, *extra
 * is filled as needed.  Note that unknown-abbreviation is not considered
 * an error case.  Also note that many callers assume that the DTERR code
 * is one that DateTimeParseError does not require "str" or "datatype"
 * strings for.
 *
 * Given string must be lowercased already.
 *
 * Implement a cache lookup since it is likely that dates
 *	will be related in format.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DecodeTimezoneAbbrev(
    field: c_int,
    lowtoken: *const c_char,
    ftype: *mut c_int,
    offset: *mut c_int,
    tz: *mut *mut pg_tz,
    extra: *mut DateTimeErrorExtra,
) -> c_int {
    /* &tzabbrevcache[field]; the C does not check field either */
    let tzc: *mut TzAbbrevCache = (&raw mut tzabbrevcache)
        .cast::<TzAbbrevCache>()
        .add(field as usize);
    let mut isfixed: bool = false;
    let mut isdst: c_int = 0;
    let tp: *const datetkn;

    /*
     * Do we have a cached result?  Use strncmp so that we match truncated
     * names, although we shouldn't really see that happen with normal
     * abbreviations.
     */
    if strncmp(lowtoken, (*tzc).abbrev.as_ptr(), TOKMAXLEN as usize) == 0 {
        *ftype = (*tzc).ftype as c_int;
        *offset = (*tzc).offset;
        *tz = (*tzc).tz;
        return 0;
    }

    /*
     * See if the current session_timezone recognizes it.  Checking this
     * before zoneabbrevtbl allows us to correctly handle abbreviations whose
     * meaning varies across zones, such as "LMT".
     */
    if !session_timezone.is_null()
        && TimeZoneAbbrevIsKnown(
            lowtoken,
            session_timezone,
            &raw mut isfixed,
            offset,
            &raw mut isdst,
        )
    {
        *ftype = if isfixed {
            if isdst != 0 { DTZ } else { TZ }
        } else {
            DYNTZ
        };
        *tz = if isfixed {
            null_mut()
        } else {
            session_timezone
        };
        /* flip sign to agree with the convention used in zoneabbrevtbl */
        *offset = (*offset).wrapping_neg();
        /* cache result; use strlcpy to truncate name if necessary */
        strlcpy((*tzc).abbrev.as_mut_ptr(), lowtoken, (TOKMAXLEN + 1) as _);
        (*tzc).ftype = *ftype as c_char;
        (*tzc).offset = *offset;
        (*tzc).tz = *tz;
        return 0;
    }

    /* Nope, so look in zoneabbrevtbl */
    if !zoneabbrevtbl.is_null() {
        tp = datebsearch(
            lowtoken,
            (*zoneabbrevtbl).abbrevs.as_ptr(),
            (*zoneabbrevtbl).numabbrevs,
        );
    } else {
        tp = null();
    }
    if tp.is_null() {
        *ftype = UNKNOWN_FIELD;
        *offset = 0;
        *tz = null_mut();
        /* failure results are not cached */
    } else {
        *ftype = (*tp).type_ as c_int;
        if (*tp).type_ as c_int == DYNTZ {
            *offset = 0;
            *tz = FetchDynamicTimeZone(zoneabbrevtbl, tp, extra);
            if (*tz).is_null() {
                return DTERR_BAD_ZONE_ABBREV;
            }
        } else {
            *offset = (*tp).value;
            *tz = null_mut();
        }

        /* cache result; use strlcpy to truncate name if necessary */
        strlcpy((*tzc).abbrev.as_mut_ptr(), lowtoken, (TOKMAXLEN + 1) as _);
        (*tzc).ftype = *ftype as c_char;
        (*tzc).offset = *offset;
        (*tzc).tz = *tz;
    }

    0
}

/*
 * Reset tzabbrevcache after a change in session_timezone.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ClearTimeZoneAbbrevCache() {
    memset(
        (&raw mut tzabbrevcache).cast(),
        0,
        size_of::<[TzAbbrevCache; MAXDATEFIELDS as usize]>(),
    );
}

/*
 * DecodeSpecial()
 * Decode text string using lookup table.
 *
 * Recognizes the keywords listed in datetktbl.
 * Note: at one time this would also recognize timezone abbreviations,
 * but no more; use DecodeTimezoneAbbrev for that.
 *
 * Given string must be lowercased already.
 *
 * Implement a cache lookup since it is likely that dates
 *	will be related in format.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DecodeSpecial(
    field: c_int,
    lowtoken: *const c_char,
    val: *mut c_int,
) -> c_int {
    let type_: c_int;
    let mut tp: *const datetkn;

    /* datecache[field]; the C does not check field either */
    tp = *(&raw const datecache)
        .cast::<*const datetkn>()
        .add(field as usize);
    /* use strncmp so that we match truncated tokens */
    if tp.is_null() || strncmp(lowtoken, (*tp).token.as_ptr(), TOKMAXLEN as usize) != 0 {
        tp = datebsearch(lowtoken, datetktbl.as_ptr(), szdatetktbl);
    }
    if tp.is_null() {
        type_ = UNKNOWN_FIELD;
        *val = 0;
    } else {
        *(&raw mut datecache)
            .cast::<*const datetkn>()
            .add(field as usize) = tp;
        type_ = (*tp).type_ as c_int;
        *val = (*tp).value;
    }

    type_
}

/*
 * DecodeTimezoneName()
 * Interpret string as a timezone abbreviation or name.
 * Throw error if the name is not recognized.
 *
 * The return value indicates what kind of zone identifier it is:
 *	TZNAME_FIXED_OFFSET: fixed offset from UTC
 *	TZNAME_DYNTZ: dynamic timezone abbreviation
 *	TZNAME_ZONE: full tzdb zone name
 *
 * For TZNAME_FIXED_OFFSET, *offset receives the UTC offset (in seconds,
 * with ISO sign convention: positive is east of Greenwich).
 * For the other two cases, *tz receives the timezone struct representing
 * the zone name or the abbreviation's underlying zone.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DecodeTimezoneName(
    tzname: *const c_char,
    offset: *mut c_int,
    tz: *mut *mut pg_tz,
) -> c_int {
    pg_func!(DecodeTimezoneName);
    let lowzone: *mut c_char;
    let dterr: c_int;
    let mut type_: c_int = 0;
    let mut extra: MaybeUninit<DateTimeErrorExtra> = MaybeUninit::uninit();

    /*
     * First we look in the timezone abbreviation table (to handle cases like
     * "EST"), and if that fails, we look in the timezone database (to handle
     * cases like "America/New_York").  This matches the order in which
     * timestamp input checks the cases; it's important because the timezone
     * database unwisely uses a few zone names that are identical to offset
     * abbreviations.
     */

    /* DecodeTimezoneAbbrev requires lowercase input */
    lowzone = downcase_truncate_identifier(tzname, strlen(tzname) as c_int, false);

    dterr = DecodeTimezoneAbbrev(0, lowzone, &raw mut type_, offset, tz, extra.as_mut_ptr());
    if dterr != 0 {
        DateTimeParseError(dterr, extra.as_mut_ptr(), null(), null(), null_mut());
    }

    if type_ == TZ || type_ == DTZ {
        /* fixed-offset abbreviation, return the offset */
        TZNAME_FIXED_OFFSET
    } else if type_ == DYNTZ {
        /* dynamic-offset abbreviation, return its referenced timezone */
        TZNAME_DYNTZ
    } else {
        /* try it as a full zone name */
        *tz = pg_tzset(tzname);
        if (*tz).is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("time zone \"%s\" not recognized", tzname)
            );
        }
        TZNAME_ZONE
    }
}

/*
 * DecodeTimezoneNameToTz()
 * Interpret string as a timezone abbreviation or name.
 * Throw error if the name is not recognized.
 *
 * This is a simple wrapper for DecodeTimezoneName that produces a pg_tz *
 * result in all cases.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DecodeTimezoneNameToTz(tzname: *const c_char) -> *mut pg_tz {
    let mut result: *mut pg_tz = null_mut();
    let mut offset: c_int = 0;

    if DecodeTimezoneName(tzname, &raw mut offset, &raw mut result) == TZNAME_FIXED_OFFSET {
        /* fixed-offset abbreviation, get a pg_tz descriptor for that */
        result = pg_tzset_offset(offset.wrapping_neg() as c_long); /* flip to POSIX sign convention */
    }
    result
}

/*
 * DecodeTimezoneAbbrevPrefix()
 * Interpret prefix of string as a timezone abbreviation, if possible.
 *
 * This has roughly the same functionality as DecodeTimezoneAbbrev(),
 * but the API is adapted to the needs of formatting.c.  Notably,
 * we will match the longest possible prefix of the given string
 * rather than insisting on a complete match, and downcasing is applied
 * here rather than in the caller.
 *
 * Returns the length of the timezone abbreviation, or -1 if not recognized.
 * On success, sets *offset to the GMT offset for the abbreviation if it
 * is a fixed-offset abbreviation, or sets *tz to the pg_tz struct for
 * a dynamic abbreviation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DecodeTimezoneAbbrevPrefix(
    mut str: *const c_char,
    offset: *mut c_int,
    tz: *mut *mut pg_tz,
) -> c_int {
    let mut lowtoken: [c_char; (TOKMAXLEN + 1) as usize] = [0; (TOKMAXLEN + 1) as usize];
    let mut len: c_int;

    *offset = 0; /* avoid uninitialized vars on failure */
    *tz = null_mut();

    /* Downcase as much of the string as we could need */
    len = 0;
    while len < TOKMAXLEN {
        if *str == b'\0' as c_char || isalpha(*str as c_uchar as c_int) == 0 {
            break;
        }
        /* len < TOKMAXLEN here */
        lowtoken[len as usize] = pg_tolower(*str as c_uchar) as c_char;
        str = str.add(1);
        len += 1;
    }
    /* len <= TOKMAXLEN here */
    lowtoken[len as usize] = b'\0' as c_char;

    /*
     * We could avoid doing repeated binary searches if we cared to duplicate
     * datebsearch here, but it's not clear that such an optimization would be
     * worth the trouble.  In common cases there's probably not anything after
     * the zone abbrev anyway.  So just search with successively truncated
     * strings.
     */
    while len > 0 {
        let mut isfixed: bool = false;
        let mut isdst: c_int = 0;
        let tp: *const datetkn;

        /* See if the current session_timezone recognizes it. */
        if !session_timezone.is_null()
            && TimeZoneAbbrevIsKnown(
                lowtoken.as_ptr(),
                session_timezone,
                &raw mut isfixed,
                offset,
                &raw mut isdst,
            )
        {
            if isfixed {
                /* flip sign to agree with the convention in zoneabbrevtbl */
                *offset = (*offset).wrapping_neg();
            } else {
                /* Caller must resolve the abbrev's current meaning */
                *tz = session_timezone;
            }
            return len;
        }

        /* Known in zoneabbrevtbl? */
        if !zoneabbrevtbl.is_null() {
            tp = datebsearch(
                lowtoken.as_ptr(),
                (*zoneabbrevtbl).abbrevs.as_ptr(),
                (*zoneabbrevtbl).numabbrevs,
            );
        } else {
            tp = null();
        }
        if !tp.is_null() {
            if (*tp).type_ as c_int == DYNTZ {
                let mut extra: MaybeUninit<DateTimeErrorExtra> = MaybeUninit::uninit();
                let tzp: *mut pg_tz = FetchDynamicTimeZone(zoneabbrevtbl, tp, extra.as_mut_ptr());

                if !tzp.is_null() {
                    /* Caller must resolve the abbrev's current meaning */
                    *tz = tzp;
                    return len;
                }
            } else {
                /* Fixed-offset zone abbrev, so it's easy */
                *offset = (*tp).value;
                return len;
            }
        }

        /* Nope, try the next shorter string. */
        len -= 1;
        lowtoken[len as usize] = b'\0' as c_char;
    }

    /* Did not find a match */
    -1
}

/*
 * ClearPgItmIn
 *
 * Zero out a pg_itm_in
 */
#[inline]
unsafe fn ClearPgItmIn(itm_in: *mut pg_itm_in) {
    (*itm_in).tm_usec = 0;
    (*itm_in).tm_mday = 0;
    (*itm_in).tm_mon = 0;
    (*itm_in).tm_year = 0;
}

/*
 * DecodeInterval()
 * Interpret previously parsed fields for general time interval.
 * Returns 0 if successful, DTERR code if bogus input detected.
 * dtype and itm_in are output parameters.
 *
 * Allow "date" field DTK_DATE since this could be just
 *	an unsigned floating point number. - thomas 1997-11-16
 *
 * Allow ISO-style time span, with implicit units on number of days
 *	preceding an hh:mm:ss field. - thomas 1998-04-30
 *
 * itm_in remains undefined for infinite interval values for which dtype alone
 * suffices.
 */
#[unsafe(no_mangle)]
#[allow(unused_assignments)] /* the C's "tmask = 0", overwritten in every case */
pub unsafe extern "C" fn DecodeInterval(
    field: *mut *mut c_char,
    ftype: *mut c_int,
    nf: c_int,
    range: c_int,
    dtype: *mut c_int,
    itm_in: *mut pg_itm_in,
) -> c_int {
    let mut force_negative: bool = false;
    let mut is_before: bool = false;
    let mut parsing_unit_val: bool = false;
    let mut cp: *mut c_char = null_mut();
    let mut fmask: c_int = 0;
    let mut tmask: c_int = 0;
    let mut type_: c_int;
    let mut uval: c_int = 0;
    let mut i: c_int;
    let mut dterr: c_int;
    let mut val: int64;
    let mut fval: c_double = 0.0;

    *dtype = DTK_DELTA;
    type_ = IGNORE_DTF;
    ClearPgItmIn(itm_in);

    /*----------
     * The SQL standard defines the interval literal
     *	 '-1 1:00:00'
     * to mean "negative 1 days and negative 1 hours", while Postgres
     * traditionally treats this as meaning "negative 1 days and positive
     * 1 hours".  In SQL_STANDARD intervalstyle, we apply the leading sign
     * to all fields if there are no other explicit signs.
     *
     * We leave the signs alone if there are additional explicit signs.
     * This protects us against misinterpreting postgres-style dump output,
     * since the postgres-style output code has always put an explicit sign on
     * all fields following a negative field.  But note that SQL-spec output
     * is ambiguous and can be misinterpreted on load!	(So it's best practice
     * to dump in postgres style, not SQL style.)
     *----------
     */
    if IntervalStyle == INTSTYLE_SQL_STANDARD && nf > 0 && **field == b'-' as c_char {
        force_negative = true;
        /* Check for additional explicit signs */
        i = 1;
        while i < nf {
            if **field.add(i as usize) == b'-' as c_char
                || **field.add(i as usize) == b'+' as c_char
            {
                force_negative = false;
                break;
            }
            i += 1;
        }
    }

    /* read through list backwards to pick up units before values */
    i = nf - 1;
    'fields: while i >= 0 {
        let ft: c_int = *ftype.add(i as usize);

        /* Each "break" out of the C's switch is a "break 'sw". */
        'sw: {
            match ft {
                DTK_TIME => {
                    dterr = DecodeTimeForInterval(
                        *field.add(i as usize),
                        fmask,
                        range,
                        &raw mut tmask,
                        itm_in,
                    );
                    if dterr != 0 {
                        return dterr;
                    }
                    if force_negative && (*itm_in).tm_usec > 0 {
                        (*itm_in).tm_usec = -(*itm_in).tm_usec;
                    }
                    type_ = DTK_DAY;
                    parsing_unit_val = false;
                }

                /*
                 * The C's DTK_TZ case falls through into the DTK_DATE and
                 * DTK_NUMBER cases: one or-pattern, with the DTK_TZ part
                 * first under a test of the field type.
                 */
                DTK_TZ | DTK_DATE | DTK_NUMBER => {
                    if ft == DTK_TZ {
                        /*
                         * Timezone means a token with a leading sign character and at
                         * least one digit; there could be ':', '.', '-' embedded in
                         * it as well.
                         */
                        Assert!(
                            **field.add(i as usize) == b'-' as c_char
                                || **field.add(i as usize) == b'+' as c_char
                        );

                        /*
                         * Check for signed hh:mm or hh:mm:ss.  If so, process exactly
                         * like DTK_TIME case above, plus handling the sign.
                         */
                        if !strchr((*field.add(i as usize)).add(1), b':' as c_int).is_null()
                            && DecodeTimeForInterval(
                                (*field.add(i as usize)).add(1),
                                fmask,
                                range,
                                &raw mut tmask,
                                itm_in,
                            ) == 0
                        {
                            if **field.add(i as usize) == b'-' as c_char {
                                /* flip the sign on time field */
                                if (*itm_in).tm_usec == PG_INT64_MIN {
                                    return DTERR_FIELD_OVERFLOW;
                                }
                                (*itm_in).tm_usec = -(*itm_in).tm_usec;
                            }

                            if force_negative && (*itm_in).tm_usec > 0 {
                                (*itm_in).tm_usec = -(*itm_in).tm_usec;
                            }

                            /*
                             * Set the next type to be a day, if units are not
                             * specified. This handles the case of '1 +02:03' since we
                             * are reading right to left.
                             */
                            type_ = DTK_DAY;
                            parsing_unit_val = false;
                            break 'sw;
                        }

                        /*
                         * Otherwise, fall through to DTK_NUMBER case, which can
                         * handle signed float numbers and signed year-month values.
                         */
                    }

                    if type_ == IGNORE_DTF {
                        /* use typmod to decide what rightmost field is */
                        match range {
                            r if r == INTERVAL_MASK(YEAR) => {
                                type_ = DTK_YEAR;
                            }
                            r if r == INTERVAL_MASK(MONTH)
                                || r == (INTERVAL_MASK(YEAR) | INTERVAL_MASK(MONTH)) =>
                            {
                                type_ = DTK_MONTH;
                            }
                            r if r == INTERVAL_MASK(DAY) => {
                                type_ = DTK_DAY;
                            }
                            r if r == INTERVAL_MASK(HOUR)
                                || r == (INTERVAL_MASK(DAY) | INTERVAL_MASK(HOUR)) =>
                            {
                                type_ = DTK_HOUR;
                            }
                            r if r == INTERVAL_MASK(MINUTE)
                                || r == (INTERVAL_MASK(HOUR) | INTERVAL_MASK(MINUTE))
                                || r == (INTERVAL_MASK(DAY)
                                    | INTERVAL_MASK(HOUR)
                                    | INTERVAL_MASK(MINUTE)) =>
                            {
                                type_ = DTK_MINUTE;
                            }
                            r if r == INTERVAL_MASK(SECOND)
                                || r == (INTERVAL_MASK(MINUTE) | INTERVAL_MASK(SECOND))
                                || r == (INTERVAL_MASK(HOUR)
                                    | INTERVAL_MASK(MINUTE)
                                    | INTERVAL_MASK(SECOND))
                                || r == (INTERVAL_MASK(DAY)
                                    | INTERVAL_MASK(HOUR)
                                    | INTERVAL_MASK(MINUTE)
                                    | INTERVAL_MASK(SECOND)) =>
                            {
                                type_ = DTK_SECOND;
                            }
                            _ => {
                                type_ = DTK_SECOND;
                            }
                        }
                    }

                    *errno() = 0;
                    val = dt_strtoi64(*field.add(i as usize), &raw mut cp, 10);
                    if *errno() == ERANGE {
                        return DTERR_FIELD_OVERFLOW;
                    }

                    if *cp == b'-' as c_char {
                        /* SQL "years-months" syntax */
                        let mut val2: c_int;

                        val2 = dt_strtoint(cp.add(1), &raw mut cp, 10);
                        if *errno() == ERANGE || val2 < 0 || val2 >= MONTHS_PER_YEAR {
                            return DTERR_FIELD_OVERFLOW;
                        }
                        if *cp != b'\0' as c_char {
                            return DTERR_BAD_FORMAT;
                        }
                        type_ = DTK_MONTH;
                        if **field.add(i as usize) == b'-' as c_char {
                            val2 = -val2;
                        }
                        if pg_mul_s64_overflow(val, MONTHS_PER_YEAR as int64, &raw mut val) {
                            return DTERR_FIELD_OVERFLOW;
                        }
                        if pg_add_s64_overflow(val, val2 as int64, &raw mut val) {
                            return DTERR_FIELD_OVERFLOW;
                        }
                        fval = 0.0;
                    } else if *cp == b'.' as c_char {
                        dterr = ParseFraction(cp, &raw mut fval);
                        if dterr != 0 {
                            return dterr;
                        }
                        if **field.add(i as usize) == b'-' as c_char {
                            fval = -fval;
                        }
                    } else if *cp == b'\0' as c_char {
                        fval = 0.0;
                    } else {
                        return DTERR_BAD_FORMAT;
                    }

                    tmask = 0; /* DTK_M(type); */

                    if force_negative {
                        /* val and fval should be of same sign, but test anyway */
                        if val > 0 {
                            val = -val;
                        }
                        if fval > 0.0 {
                            fval = -fval;
                        }
                    }

                    match type_ {
                        DTK_MICROSEC => {
                            if !AdjustMicroseconds(val, fval, 1, itm_in) {
                                return DTERR_FIELD_OVERFLOW;
                            }
                            tmask = DTK_M(MICROSECOND);
                        }

                        DTK_MILLISEC => {
                            if !AdjustMicroseconds(val, fval, 1000, itm_in) {
                                return DTERR_FIELD_OVERFLOW;
                            }
                            tmask = DTK_M(MILLISECOND);
                        }

                        DTK_SECOND => {
                            if !AdjustMicroseconds(val, fval, USECS_PER_SEC, itm_in) {
                                return DTERR_FIELD_OVERFLOW;
                            }

                            /*
                             * If any subseconds were specified, consider this
                             * microsecond and millisecond input as well.
                             */
                            if fval == 0.0 {
                                tmask = DTK_M(SECOND);
                            } else {
                                tmask = DTK_ALL_SECS_M;
                            }
                        }

                        DTK_MINUTE => {
                            if !AdjustMicroseconds(val, fval, USECS_PER_MINUTE, itm_in) {
                                return DTERR_FIELD_OVERFLOW;
                            }
                            tmask = DTK_M(MINUTE);
                        }

                        DTK_HOUR => {
                            if !AdjustMicroseconds(val, fval, USECS_PER_HOUR, itm_in) {
                                return DTERR_FIELD_OVERFLOW;
                            }
                            tmask = DTK_M(HOUR);
                            type_ = DTK_DAY; /* set for next field */
                        }

                        DTK_DAY => {
                            if !AdjustDays(val, 1, itm_in)
                                || !AdjustFractMicroseconds(fval, USECS_PER_DAY, itm_in)
                            {
                                return DTERR_FIELD_OVERFLOW;
                            }
                            tmask = DTK_M(DAY);
                        }

                        DTK_WEEK => {
                            if !AdjustDays(val, 7, itm_in) || !AdjustFractDays(fval, 7, itm_in) {
                                return DTERR_FIELD_OVERFLOW;
                            }
                            tmask = DTK_M(WEEK);
                        }

                        DTK_MONTH => {
                            if !AdjustMonths(val, itm_in)
                                || !AdjustFractDays(fval, DAYS_PER_MONTH, itm_in)
                            {
                                return DTERR_FIELD_OVERFLOW;
                            }
                            tmask = DTK_M(MONTH);
                        }

                        DTK_YEAR => {
                            if !AdjustYears(val, 1, itm_in) || !AdjustFractYears(fval, 1, itm_in) {
                                return DTERR_FIELD_OVERFLOW;
                            }
                            tmask = DTK_M(YEAR);
                        }

                        DTK_DECADE => {
                            if !AdjustYears(val, 10, itm_in) || !AdjustFractYears(fval, 10, itm_in)
                            {
                                return DTERR_FIELD_OVERFLOW;
                            }
                            tmask = DTK_M(DECADE);
                        }

                        DTK_CENTURY => {
                            if !AdjustYears(val, 100, itm_in)
                                || !AdjustFractYears(fval, 100, itm_in)
                            {
                                return DTERR_FIELD_OVERFLOW;
                            }
                            tmask = DTK_M(CENTURY);
                        }

                        DTK_MILLENNIUM => {
                            if !AdjustYears(val, 1000, itm_in)
                                || !AdjustFractYears(fval, 1000, itm_in)
                            {
                                return DTERR_FIELD_OVERFLOW;
                            }
                            tmask = DTK_M(MILLENNIUM);
                        }

                        _ => {
                            return DTERR_BAD_FORMAT;
                        }
                    }
                    parsing_unit_val = false;
                }

                DTK_STRING | DTK_SPECIAL => {
                    /* reject consecutive unhandled units */
                    if parsing_unit_val {
                        return DTERR_BAD_FORMAT;
                    }
                    type_ = DecodeUnits(i, *field.add(i as usize), &raw mut uval);
                    if type_ == UNKNOWN_FIELD {
                        type_ = DecodeSpecial(i, *field.add(i as usize), &raw mut uval);
                    }
                    if type_ == IGNORE_DTF {
                        i -= 1;
                        continue 'fields;
                    }

                    tmask = 0; /* DTK_M(type); */
                    match type_ {
                        UNITS => {
                            type_ = uval;
                            parsing_unit_val = true;
                        }

                        AGO => {
                            /*
                             * "ago" is only allowed to appear at the end of the
                             * interval.
                             */
                            if i != nf - 1 {
                                return DTERR_BAD_FORMAT;
                            }
                            is_before = true;
                            type_ = uval;
                        }

                        RESERV => {
                            tmask = DTK_DATE_M | DTK_TIME_M;

                            /*
                             * Only reserved words corresponding to infinite
                             * intervals are accepted.
                             */
                            if uval != DTK_LATE && uval != DTK_EARLY {
                                return DTERR_BAD_FORMAT;
                            }

                            /*
                             * Infinity cannot be followed by anything else. We
                             * could allow "ago" to reverse the sign of infinity
                             * but using signed infinity is more intuitive.
                             */
                            if i != nf - 1 {
                                return DTERR_BAD_FORMAT;
                            }

                            *dtype = uval;
                        }

                        _ => {
                            return DTERR_BAD_FORMAT;
                        }
                    }
                }

                _ => {
                    return DTERR_BAD_FORMAT;
                }
            }
        }

        if (tmask & fmask) != 0 {
            return DTERR_BAD_FORMAT;
        }
        fmask |= tmask;
        i -= 1;
    }

    /* ensure that at least one time field has been found */
    if fmask == 0 {
        return DTERR_BAD_FORMAT;
    }

    /* reject if unit appeared and was never handled */
    if parsing_unit_val {
        return DTERR_BAD_FORMAT;
    }

    /* finally, AGO negates everything */
    if is_before {
        if (*itm_in).tm_usec == PG_INT64_MIN
            || (*itm_in).tm_mday == INT_MIN
            || (*itm_in).tm_mon == INT_MIN
            || (*itm_in).tm_year == INT_MIN
        {
            return DTERR_FIELD_OVERFLOW;
        }

        (*itm_in).tm_usec = -(*itm_in).tm_usec;
        (*itm_in).tm_mday = -(*itm_in).tm_mday;
        (*itm_in).tm_mon = -(*itm_in).tm_mon;
        (*itm_in).tm_year = -(*itm_in).tm_year;
    }

    0
}

/*
 * Helper functions to avoid duplicated code in DecodeISO8601Interval.
 *
 * Parse a decimal value and break it into integer and fractional parts.
 * Set *endptr to end+1 of the parsed substring.
 * Returns 0 or DTERR code.
 */
unsafe fn ParseISO8601Number(
    str: *mut c_char,
    endptr: *mut *mut c_char,
    ipart: *mut int64,
    fpart: *mut c_double,
) -> c_int {
    let val: c_double;

    /*
     * Historically this has accepted anything that strtod() would take,
     * notably including "e" notation, so continue doing that.  This is
     * slightly annoying because the precision of double is less than that of
     * int64, so we would lose accuracy for inputs larger than 2^53 or so.
     * However, historically we rejected inputs outside the int32 range,
     * making that concern moot.  What we do now is reject abs(val) above
     * 1.0e15 (a round number a bit less than 2^50), so that any accepted
     * value will have an exact integer part, and thereby a fraction part with
     * abs(*fpart) less than 1.  In the absence of field complaints it doesn't
     * seem worth working harder.
     */
    if !(isdigit(*str as c_uchar as c_int) != 0 || *str == b'-' as c_char || *str == b'.' as c_char)
    {
        return DTERR_BAD_FORMAT;
    }
    *errno() = 0;
    val = strtod(str, endptr);
    /* did we not see anything that looks like a double? */
    if *endptr == str || *errno() != 0 {
        return DTERR_BAD_FORMAT;
    }
    /* watch out for overflow, including infinities; reject NaN too */
    if isnan(val) != 0 || val < -1.0e15 || val > 1.0e15 {
        return DTERR_FIELD_OVERFLOW;
    }
    /*
     * be very sure we truncate towards zero (cf dtrunc()).  The test above
     * keeps val within +-1.0e15, so both conversions to int64 are in range.
     */
    if val >= 0.0 {
        *ipart = floor(val) as int64;
    } else {
        *ipart = (-floor(-val)) as int64;
    }
    *fpart = val - *ipart as c_double;
    /* Callers expect this to hold */
    Assert!(*fpart > -1.0 && *fpart < 1.0);
    0
}

/*
 * Determine number of integral digits in a valid ISO 8601 number field
 * (we should ignore sign and any fraction part)
 */
unsafe fn ISO8601IntegerWidth(mut fieldstart: *mut c_char) -> c_int {
    /* We might have had a leading '-' */
    if *fieldstart == b'-' as c_char {
        fieldstart = fieldstart.add(1);
    }
    strspn(fieldstart, c"0123456789".as_ptr()) as c_int
}

/*
 * DecodeISO8601Interval()
 *	Decode an ISO 8601 time interval of the "format with designators"
 *	(section 4.4.3.2) or "alternative format" (section 4.4.3.3)
 *	Examples:  P1D	for 1 day
 *			   PT1H for 1 hour
 *			   P2Y6M7DT1H30M for 2 years, 6 months, 7 days 1 hour 30 min
 *			   P0002-06-07T01:30:00 the same value in alternative format
 *
 * Returns 0 if successful, DTERR code if bogus input detected.
 * Note: error code should be DTERR_BAD_FORMAT if input doesn't look like
 * ISO8601, otherwise this could cause unexpected error messages.
 * dtype and itm_in are output parameters.
 *
 *	A couple exceptions from the spec:
 *	 - a week field ('W') may coexist with other units
 *	 - allows decimals in fields other than the least significant unit.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DecodeISO8601Interval(
    mut str: *mut c_char,
    dtype: *mut c_int,
    itm_in: *mut pg_itm_in,
) -> c_int {
    let mut datepart: bool = true;
    let mut havefield: bool = false;

    *dtype = DTK_DELTA;
    ClearPgItmIn(itm_in);

    if strlen(str) < 2 || *str != b'P' as c_char {
        return DTERR_BAD_FORMAT;
    }

    str = str.add(1);
    while *str != 0 {
        let fieldstart: *mut c_char;
        let mut val: int64 = 0;
        let mut fval: c_double = 0.0;
        let unit: c_char;
        let mut dterr: c_int;

        if *str == b'T' as c_char {
            /* T indicates the beginning of the time part */
            datepart = false;
            havefield = false;
            str = str.add(1);
            continue;
        }

        fieldstart = str;
        dterr = ParseISO8601Number(str, &raw mut str, &raw mut val, &raw mut fval);
        if dterr != 0 {
            return dterr;
        }

        /*
         * Note: we could step off the end of the string here.  Code below
         * *must* exit the loop if unit == '\0'.
         */
        unit = *str;
        str = str.add(1);

        /* The switches below compare the char's bits: unit as u8. */
        if datepart {
            match unit as u8 {
                /* before T: Y M W D */
                b'Y' => {
                    if !AdjustYears(val, 1, itm_in) || !AdjustFractYears(fval, 1, itm_in) {
                        return DTERR_FIELD_OVERFLOW;
                    }
                }
                b'M' => {
                    if !AdjustMonths(val, itm_in) || !AdjustFractDays(fval, DAYS_PER_MONTH, itm_in)
                    {
                        return DTERR_FIELD_OVERFLOW;
                    }
                }
                b'W' => {
                    if !AdjustDays(val, 7, itm_in) || !AdjustFractDays(fval, 7, itm_in) {
                        return DTERR_FIELD_OVERFLOW;
                    }
                }
                b'D' => {
                    if !AdjustDays(val, 1, itm_in)
                        || !AdjustFractMicroseconds(fval, USECS_PER_DAY, itm_in)
                    {
                        return DTERR_FIELD_OVERFLOW;
                    }
                }
                /*
                 * The C's cases 'T' and '\0' fall through into case '-':
                 * one or-pattern, with the 'T'/'\0' part first under a test
                 * of the unit.
                 */
                b'T' | b'\0' | b'-' => {
                    if unit as u8 == b'T' || unit as u8 == b'\0' {
                        /* ISO 8601 4.4.3.3 Alternative Format / Basic */
                        if ISO8601IntegerWidth(fieldstart) == 8 && !havefield {
                            if !AdjustYears(val / 10000, 1, itm_in)
                                || !AdjustMonths((val / 100) % 100, itm_in)
                                || !AdjustDays(val % 100, 1, itm_in)
                                || !AdjustFractMicroseconds(fval, USECS_PER_DAY, itm_in)
                            {
                                return DTERR_FIELD_OVERFLOW;
                            }
                            if unit == b'\0' as c_char {
                                return 0;
                            }
                            datepart = false;
                            havefield = false;
                            continue;
                        }
                        /* Else fall through to extended alternative format */
                    }
                    /* ISO 8601 4.4.3.3 Alternative Format, Extended */
                    if havefield {
                        return DTERR_BAD_FORMAT;
                    }

                    if !AdjustYears(val, 1, itm_in) || !AdjustFractYears(fval, 1, itm_in) {
                        return DTERR_FIELD_OVERFLOW;
                    }
                    if unit == b'\0' as c_char {
                        return 0;
                    }
                    if unit == b'T' as c_char {
                        datepart = false;
                        havefield = false;
                        continue;
                    }

                    dterr = ParseISO8601Number(str, &raw mut str, &raw mut val, &raw mut fval);
                    if dterr != 0 {
                        return dterr;
                    }
                    if !AdjustMonths(val, itm_in) || !AdjustFractDays(fval, DAYS_PER_MONTH, itm_in)
                    {
                        return DTERR_FIELD_OVERFLOW;
                    }
                    if *str == b'\0' as c_char {
                        return 0;
                    }
                    if *str == b'T' as c_char {
                        datepart = false;
                        havefield = false;
                        continue;
                    }
                    if *str != b'-' as c_char {
                        return DTERR_BAD_FORMAT;
                    }
                    str = str.add(1);

                    dterr = ParseISO8601Number(str, &raw mut str, &raw mut val, &raw mut fval);
                    if dterr != 0 {
                        return dterr;
                    }
                    if !AdjustDays(val, 1, itm_in)
                        || !AdjustFractMicroseconds(fval, USECS_PER_DAY, itm_in)
                    {
                        return DTERR_FIELD_OVERFLOW;
                    }
                    if *str == b'\0' as c_char {
                        return 0;
                    }
                    if *str == b'T' as c_char {
                        datepart = false;
                        havefield = false;
                        continue;
                    }
                    return DTERR_BAD_FORMAT;
                }
                _ => {
                    /* not a valid date unit suffix */
                    return DTERR_BAD_FORMAT;
                }
            }
        } else {
            match unit as u8 {
                /* after T: H M S */
                b'H' => {
                    if !AdjustMicroseconds(val, fval, USECS_PER_HOUR, itm_in) {
                        return DTERR_FIELD_OVERFLOW;
                    }
                }
                b'M' => {
                    if !AdjustMicroseconds(val, fval, USECS_PER_MINUTE, itm_in) {
                        return DTERR_FIELD_OVERFLOW;
                    }
                }
                b'S' => {
                    if !AdjustMicroseconds(val, fval, USECS_PER_SEC, itm_in) {
                        return DTERR_FIELD_OVERFLOW;
                    }
                }
                /*
                 * The C's case '\0' falls through into case ':': one
                 * or-pattern, with the '\0' part first under a test of the
                 * unit.
                 */
                b'\0' | b':' => {
                    if unit == b'\0' as c_char {
                        /* ISO 8601 4.4.3.3 Alternative Format */
                        if ISO8601IntegerWidth(fieldstart) == 6 && !havefield {
                            if !AdjustMicroseconds(val / 10000, 0.0, USECS_PER_HOUR, itm_in)
                                || !AdjustMicroseconds(
                                    (val / 100) % 100,
                                    0.0,
                                    USECS_PER_MINUTE,
                                    itm_in,
                                )
                                || !AdjustMicroseconds(val % 100, 0.0, USECS_PER_SEC, itm_in)
                                || !AdjustFractMicroseconds(fval, 1, itm_in)
                            {
                                return DTERR_FIELD_OVERFLOW;
                            }
                            return 0;
                        }
                        /* Else fall through to extended alternative format */
                    }
                    /* ISO 8601 4.4.3.3 Alternative Format, Extended */
                    if havefield {
                        return DTERR_BAD_FORMAT;
                    }

                    if !AdjustMicroseconds(val, fval, USECS_PER_HOUR, itm_in) {
                        return DTERR_FIELD_OVERFLOW;
                    }
                    if unit == b'\0' as c_char {
                        return 0;
                    }

                    dterr = ParseISO8601Number(str, &raw mut str, &raw mut val, &raw mut fval);
                    if dterr != 0 {
                        return dterr;
                    }
                    if !AdjustMicroseconds(val, fval, USECS_PER_MINUTE, itm_in) {
                        return DTERR_FIELD_OVERFLOW;
                    }
                    if *str == b'\0' as c_char {
                        return 0;
                    }
                    if *str != b':' as c_char {
                        return DTERR_BAD_FORMAT;
                    }
                    str = str.add(1);

                    dterr = ParseISO8601Number(str, &raw mut str, &raw mut val, &raw mut fval);
                    if dterr != 0 {
                        return dterr;
                    }
                    if !AdjustMicroseconds(val, fval, USECS_PER_SEC, itm_in) {
                        return DTERR_FIELD_OVERFLOW;
                    }
                    if *str == b'\0' as c_char {
                        return 0;
                    }
                    return DTERR_BAD_FORMAT;
                }

                _ => {
                    /* not a valid time unit suffix */
                    return DTERR_BAD_FORMAT;
                }
            }
        }

        havefield = true;
    }

    0
}

/*
 * DecodeUnits()
 * Decode text string using lookup table.
 *
 * This routine recognizes keywords associated with time interval units.
 *
 * Given string must be lowercased already.
 *
 * Implement a cache lookup since it is likely that dates
 *	will be related in format.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DecodeUnits(
    field: c_int,
    lowtoken: *const c_char,
    val: *mut c_int,
) -> c_int {
    let type_: c_int;
    let mut tp: *const datetkn;

    /* deltacache[field]; the C does not check field either */
    tp = *(&raw const deltacache)
        .cast::<*const datetkn>()
        .add(field as usize);
    /* use strncmp so that we match truncated tokens */
    if tp.is_null() || strncmp(lowtoken, (*tp).token.as_ptr(), TOKMAXLEN as usize) != 0 {
        tp = datebsearch(lowtoken, deltatktbl.as_ptr(), szdeltatktbl);
    }
    if tp.is_null() {
        type_ = UNKNOWN_FIELD;
        *val = 0;
    } else {
        *(&raw mut deltacache)
            .cast::<*const datetkn>()
            .add(field as usize) = tp;
        type_ = (*tp).type_ as c_int;
        *val = (*tp).value;
    }

    type_
} /* DecodeUnits() */

/*
 * Report an error detected by one of the datetime input processing routines.
 *
 * dterr is the error code, and *extra contains any auxiliary info we need
 * for the error report.  extra can be NULL if not needed for the particular
 * dterr value.
 *
 * str is the original input string, and datatype is the name of the datatype
 * we were trying to accept.  (For some DTERR codes, these are not used and
 * can be NULL.)
 *
 * If escontext points to an ErrorSaveContext node, that is filled instead
 * of throwing an error.
 *
 * Note: it might seem useless to distinguish DTERR_INTERVAL_OVERFLOW and
 * DTERR_TZDISP_OVERFLOW from DTERR_FIELD_OVERFLOW, but SQL99 mandates three
 * separate SQLSTATE codes, so ...
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DateTimeParseError(
    dterr: c_int,
    extra: *mut DateTimeErrorExtra,
    str: *const c_char,
    datatype: *const c_char,
    escontext: *mut Node,
) {
    pg_func!(DateTimeParseError);

    match dterr {
        DTERR_FIELD_OVERFLOW => {
            errsave!(
                escontext,
                errcode(ERRCODE_DATETIME_FIELD_OVERFLOW),
                errmsg!("date/time field value out of range: \"%s\"", str)
            );
        }
        DTERR_MD_FIELD_OVERFLOW => {
            /* <nanny>same as above, but add hint about DateStyle</nanny> */
            errsave!(
                escontext,
                errcode(ERRCODE_DATETIME_FIELD_OVERFLOW),
                errmsg!("date/time field value out of range: \"%s\"", str),
                errhint!("Perhaps you need a different \"DateStyle\" setting.")
            );
        }
        DTERR_INTERVAL_OVERFLOW => {
            errsave!(
                escontext,
                errcode(ERRCODE_INTERVAL_FIELD_OVERFLOW),
                errmsg!("interval field value out of range: \"%s\"", str)
            );
        }
        DTERR_TZDISP_OVERFLOW => {
            errsave!(
                escontext,
                errcode(ERRCODE_INVALID_TIME_ZONE_DISPLACEMENT_VALUE),
                errmsg!("time zone displacement out of range: \"%s\"", str)
            );
        }
        DTERR_BAD_TIMEZONE => {
            errsave!(
                escontext,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("time zone \"%s\" not recognized", (*extra).dtee_timezone)
            );
        }
        DTERR_BAD_ZONE_ABBREV => {
            errsave!(
                escontext,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("time zone \"%s\" not recognized", (*extra).dtee_timezone),
                errdetail!(
                    "This time zone name appears in the configuration file for time zone abbreviation \"%s\".",
                    (*extra).dtee_abbrev
                )
            );
        }
        /* DTERR_BAD_FORMAT and default */
        _ => {
            errsave!(
                escontext,
                errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                errmsg!("invalid input syntax for type %s: \"%s\"", datatype, str)
            );
        }
    }
}

/*
 * datebsearch()
 * Binary search -- from Knuth (6.2.1) Algorithm B.  Special case like this
 * is WAY faster than the generic bsearch().
 */
unsafe fn datebsearch(key: *const c_char, mut base: *const datetkn, nel: c_int) -> *const datetkn {
    if nel > 0 {
        /*
         * last can step to one element before the table (and base to one
         * past it), as in the C: the pointer steps wrap rather than assert
         * that they stay inside the table.  Neither is dereferenced then.
         */
        let mut last: *const datetkn = base.wrapping_add(nel as usize).wrapping_sub(1);
        let mut position: *const datetkn;
        let mut result: c_int;

        while last >= base {
            position = base.offset(last.offset_from(base) >> 1);
            /* precheck the first character for a bit of extra speed */
            result = *key as c_int - (*position).token[0] as c_int;
            if result == 0 {
                /* use strncmp so that we match truncated tokens */
                result = strncmp(key, (*position).token.as_ptr(), TOKMAXLEN as usize);
                if result == 0 {
                    return position;
                }
            }
            if result < 0 {
                last = position.wrapping_sub(1);
            } else {
                base = position.wrapping_add(1);
            }
        }
    }
    null()
}

/*
 * EncodeTimezone()
 *		Copies representation of a numeric timezone offset to str.
 *
 * Returns a pointer to the new end of string.  No NUL terminator is put
 * there; callers are responsible for NUL terminating str themselves.
 */
unsafe fn EncodeTimezone(mut str: *mut c_char, tz: c_int, style: c_int) -> *mut c_char {
    let hour: c_int;
    let mut min: c_int;
    let mut sec: c_int;

    /* abs(INT_MIN) is INT_MIN, as in the C; nothing below can overflow */
    sec = abs(tz);
    min = sec / SECS_PER_MINUTE;
    sec -= min * SECS_PER_MINUTE;
    hour = min / MINS_PER_HOUR;
    min -= hour * MINS_PER_HOUR;

    /* TZ is negated compared to sign we wish to display ... */
    *str = (if tz <= 0 { b'+' } else { b'-' }) as c_char;
    str = str.add(1);

    if sec != 0 {
        str = pg_ultostr_zeropad(str, hour as uint32, 2);
        *str = b':' as c_char;
        str = str.add(1);
        str = pg_ultostr_zeropad(str, min as uint32, 2);
        *str = b':' as c_char;
        str = str.add(1);
        str = pg_ultostr_zeropad(str, sec as uint32, 2);
    } else if min != 0 || style == USE_XSD_DATES {
        str = pg_ultostr_zeropad(str, hour as uint32, 2);
        *str = b':' as c_char;
        str = str.add(1);
        str = pg_ultostr_zeropad(str, min as uint32, 2);
    } else {
        str = pg_ultostr_zeropad(str, hour as uint32, 2);
    }
    str
}

/*
 * EncodeDateOnly()
 * Encode date as local time.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EncodeDateOnly(tm: *mut pg_tm, style: c_int, mut str: *mut c_char) {
    Assert!((*tm).tm_mon >= 1 && (*tm).tm_mon <= MONTHS_PER_YEAR);

    /*
     * The year printed is (tm->tm_year > 0) ? tm->tm_year : -(tm->tm_year - 1),
     * an int converted to uint32 for pg_ultostr_zeropad.
     */
    match style {
        USE_ISO_DATES | USE_XSD_DATES => {
            /* compatible with ISO date formats */
            str = pg_ultostr_zeropad(
                str,
                (if (*tm).tm_year > 0 {
                    (*tm).tm_year
                } else {
                    (*tm).tm_year.wrapping_sub(1).wrapping_neg()
                }) as uint32,
                4,
            );
            *str = b'-' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(str, (*tm).tm_mon as uint32, 2);
            *str = b'-' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(str, (*tm).tm_mday as uint32, 2);
        }

        USE_SQL_DATES => {
            /* compatible with Oracle/Ingres date formats */
            if DateOrder == DATEORDER_DMY {
                str = pg_ultostr_zeropad(str, (*tm).tm_mday as uint32, 2);
                *str = b'/' as c_char;
                str = str.add(1);
                str = pg_ultostr_zeropad(str, (*tm).tm_mon as uint32, 2);
            } else {
                str = pg_ultostr_zeropad(str, (*tm).tm_mon as uint32, 2);
                *str = b'/' as c_char;
                str = str.add(1);
                str = pg_ultostr_zeropad(str, (*tm).tm_mday as uint32, 2);
            }
            *str = b'/' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(
                str,
                (if (*tm).tm_year > 0 {
                    (*tm).tm_year
                } else {
                    (*tm).tm_year.wrapping_sub(1).wrapping_neg()
                }) as uint32,
                4,
            );
        }

        USE_GERMAN_DATES => {
            /* German-style date format */
            str = pg_ultostr_zeropad(str, (*tm).tm_mday as uint32, 2);
            *str = b'.' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(str, (*tm).tm_mon as uint32, 2);
            *str = b'.' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(
                str,
                (if (*tm).tm_year > 0 {
                    (*tm).tm_year
                } else {
                    (*tm).tm_year.wrapping_sub(1).wrapping_neg()
                }) as uint32,
                4,
            );
        }

        /* USE_POSTGRES_DATES and default */
        _ => {
            /* traditional date-only style for Postgres */
            if DateOrder == DATEORDER_DMY {
                str = pg_ultostr_zeropad(str, (*tm).tm_mday as uint32, 2);
                *str = b'-' as c_char;
                str = str.add(1);
                str = pg_ultostr_zeropad(str, (*tm).tm_mon as uint32, 2);
            } else {
                str = pg_ultostr_zeropad(str, (*tm).tm_mon as uint32, 2);
                *str = b'-' as c_char;
                str = str.add(1);
                str = pg_ultostr_zeropad(str, (*tm).tm_mday as uint32, 2);
            }
            *str = b'-' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(
                str,
                (if (*tm).tm_year > 0 {
                    (*tm).tm_year
                } else {
                    (*tm).tm_year.wrapping_sub(1).wrapping_neg()
                }) as uint32,
                4,
            );
        }
    }

    if (*tm).tm_year <= 0 {
        memcpy(str.cast(), c" BC".as_ptr().cast(), 3); /* Don't copy NUL */
        str = str.add(3);
    }
    *str = b'\0' as c_char;
}

/*
 * EncodeTimeOnly()
 * Encode time fields only.
 *
 * tm and fsec are the value to encode, print_tz determines whether to include
 * a time zone (the difference between time and timetz types), tz is the
 * numeric time zone offset, style is the date style, str is where to write the
 * output.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EncodeTimeOnly(
    tm: *mut pg_tm,
    fsec: fsec_t,
    print_tz: bool,
    tz: c_int,
    style: c_int,
    mut str: *mut c_char,
) {
    str = pg_ultostr_zeropad(str, (*tm).tm_hour as uint32, 2);
    *str = b':' as c_char;
    str = str.add(1);
    str = pg_ultostr_zeropad(str, (*tm).tm_min as uint32, 2);
    *str = b':' as c_char;
    str = str.add(1);
    str = AppendSeconds(str, (*tm).tm_sec, fsec, MAX_TIME_PRECISION, true);
    if print_tz {
        str = EncodeTimezone(str, tz, style);
    }
    *str = b'\0' as c_char;
}

/*
 * EncodeDateTime()
 * Encode date and time interpreted as local time.
 *
 * tm and fsec are the value to encode, print_tz determines whether to include
 * a time zone (the difference between timestamp and timestamptz types), tz is
 * the numeric time zone offset, tzn is the textual time zone, which if
 * specified will be used instead of tz by some styles, style is the date
 * style, str is where to write the output.
 *
 * Supported date styles:
 *	Postgres - day mon hh:mm:ss yyyy tz
 *	SQL - mm/dd/yyyy hh:mm:ss.ss tz
 *	ISO - yyyy-mm-dd hh:mm:ss+/-tz
 *	German - dd.mm.yyyy hh:mm:ss tz
 *	XSD - yyyy-mm-ddThh:mm:ss.ss+/-tz
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EncodeDateTime(
    tm: *mut pg_tm,
    fsec: fsec_t,
    mut print_tz: bool,
    tz: c_int,
    tzn: *const c_char,
    style: c_int,
    mut str: *mut c_char,
) {
    let day: c_int;

    Assert!((*tm).tm_mon >= 1 && (*tm).tm_mon <= MONTHS_PER_YEAR);

    /*
     * Negative tm_isdst means we have no valid time zone translation.
     */
    if (*tm).tm_isdst < 0 {
        print_tz = false;
    }

    /*
     * The year printed is (tm->tm_year > 0) ? tm->tm_year : -(tm->tm_year - 1),
     * an int converted to uint32 for pg_ultostr_zeropad.
     */
    match style {
        USE_ISO_DATES | USE_XSD_DATES => {
            /* Compatible with ISO-8601 date formats */
            str = pg_ultostr_zeropad(
                str,
                (if (*tm).tm_year > 0 {
                    (*tm).tm_year
                } else {
                    (*tm).tm_year.wrapping_sub(1).wrapping_neg()
                }) as uint32,
                4,
            );
            *str = b'-' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(str, (*tm).tm_mon as uint32, 2);
            *str = b'-' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(str, (*tm).tm_mday as uint32, 2);
            *str = (if style == USE_ISO_DATES { b' ' } else { b'T' }) as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(str, (*tm).tm_hour as uint32, 2);
            *str = b':' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(str, (*tm).tm_min as uint32, 2);
            *str = b':' as c_char;
            str = str.add(1);
            str = AppendTimestampSeconds(str, tm, fsec);
            if print_tz {
                str = EncodeTimezone(str, tz, style);
            }
        }

        USE_SQL_DATES => {
            /* Compatible with Oracle/Ingres date formats */
            if DateOrder == DATEORDER_DMY {
                str = pg_ultostr_zeropad(str, (*tm).tm_mday as uint32, 2);
                *str = b'/' as c_char;
                str = str.add(1);
                str = pg_ultostr_zeropad(str, (*tm).tm_mon as uint32, 2);
            } else {
                str = pg_ultostr_zeropad(str, (*tm).tm_mon as uint32, 2);
                *str = b'/' as c_char;
                str = str.add(1);
                str = pg_ultostr_zeropad(str, (*tm).tm_mday as uint32, 2);
            }
            *str = b'/' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(
                str,
                (if (*tm).tm_year > 0 {
                    (*tm).tm_year
                } else {
                    (*tm).tm_year.wrapping_sub(1).wrapping_neg()
                }) as uint32,
                4,
            );
            *str = b' ' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(str, (*tm).tm_hour as uint32, 2);
            *str = b':' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(str, (*tm).tm_min as uint32, 2);
            *str = b':' as c_char;
            str = str.add(1);
            str = AppendTimestampSeconds(str, tm, fsec);

            /*
             * Note: the uses of %.*s in this function would be risky if the
             * timezone names ever contain non-ASCII characters, since we are
             * not being careful to do encoding-aware clipping.  However, all
             * TZ abbreviations in the IANA database are plain ASCII.
             */
            if print_tz {
                if !tzn.is_null() {
                    sprintf!(str, " %.*s", MAXTZLEN, tzn);
                    str = str.add(strlen(str));
                } else {
                    str = EncodeTimezone(str, tz, style);
                }
            }
        }

        USE_GERMAN_DATES => {
            /* German variant on European style */
            str = pg_ultostr_zeropad(str, (*tm).tm_mday as uint32, 2);
            *str = b'.' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(str, (*tm).tm_mon as uint32, 2);
            *str = b'.' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(
                str,
                (if (*tm).tm_year > 0 {
                    (*tm).tm_year
                } else {
                    (*tm).tm_year.wrapping_sub(1).wrapping_neg()
                }) as uint32,
                4,
            );
            *str = b' ' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(str, (*tm).tm_hour as uint32, 2);
            *str = b':' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(str, (*tm).tm_min as uint32, 2);
            *str = b':' as c_char;
            str = str.add(1);
            str = AppendTimestampSeconds(str, tm, fsec);

            if print_tz {
                if !tzn.is_null() {
                    sprintf!(str, " %.*s", MAXTZLEN, tzn);
                    str = str.add(strlen(str));
                } else {
                    str = EncodeTimezone(str, tz, style);
                }
            }
        }

        /* USE_POSTGRES_DATES and default */
        _ => {
            /* Backward-compatible with traditional Postgres abstime dates */
            day = date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday);
            (*tm).tm_wday = j2day(day);
            /* days[tm->tm_wday] and months[tm->tm_mon - 1], unchecked as in the C */
            memcpy(
                str.cast(),
                (*days.0.as_ptr().offset((*tm).tm_wday as isize)).cast(),
                3,
            );
            str = str.add(3);
            *str = b' ' as c_char;
            str = str.add(1);
            if DateOrder == DATEORDER_DMY {
                str = pg_ultostr_zeropad(str, (*tm).tm_mday as uint32, 2);
                *str = b' ' as c_char;
                str = str.add(1);
                memcpy(
                    str.cast(),
                    (*months.0.as_ptr().offset(((*tm).tm_mon - 1) as isize)).cast(),
                    3,
                );
                str = str.add(3);
            } else {
                memcpy(
                    str.cast(),
                    (*months.0.as_ptr().offset(((*tm).tm_mon - 1) as isize)).cast(),
                    3,
                );
                str = str.add(3);
                *str = b' ' as c_char;
                str = str.add(1);
                str = pg_ultostr_zeropad(str, (*tm).tm_mday as uint32, 2);
            }
            *str = b' ' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(str, (*tm).tm_hour as uint32, 2);
            *str = b':' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(str, (*tm).tm_min as uint32, 2);
            *str = b':' as c_char;
            str = str.add(1);
            str = AppendTimestampSeconds(str, tm, fsec);
            *str = b' ' as c_char;
            str = str.add(1);
            str = pg_ultostr_zeropad(
                str,
                (if (*tm).tm_year > 0 {
                    (*tm).tm_year
                } else {
                    (*tm).tm_year.wrapping_sub(1).wrapping_neg()
                }) as uint32,
                4,
            );

            if print_tz {
                if !tzn.is_null() {
                    sprintf!(str, " %.*s", MAXTZLEN, tzn);
                    str = str.add(strlen(str));
                } else {
                    /*
                     * We have a time zone, but no string version. Use the
                     * numeric form, but be sure to include a leading space to
                     * avoid formatting something which would be rejected by
                     * the date/time parser later. - thomas 2001-10-19
                     */
                    *str = b' ' as c_char;
                    str = str.add(1);
                    str = EncodeTimezone(str, tz, style);
                }
            }
        }
    }

    if (*tm).tm_year <= 0 {
        memcpy(str.cast(), c" BC".as_ptr().cast(), 3); /* Don't copy NUL */
        str = str.add(3);
    }
    *str = b'\0' as c_char;
}

/*
 * Helper functions to avoid duplicated code in EncodeInterval.
 */

/* Append an ISO-8601-style interval field, but only if value isn't zero */
unsafe fn AddISO8601IntPart(cp: *mut c_char, value: int64, units: c_char) -> *mut c_char {
    if value == 0 {
        return cp;
    }
    /* the char is promoted to int for %c */
    sprintf!(cp, "%lld%c", value, units as c_int);
    cp.add(strlen(cp))
}

/* Append a postgres-style interval field, but only if value isn't zero */
unsafe fn AddPostgresIntPart(
    cp: *mut c_char,
    value: int64,
    units: *const c_char,
    is_zero: *mut bool,
    is_before: *mut bool,
) -> *mut c_char {
    if value == 0 {
        return cp;
    }
    sprintf!(
        cp,
        "%s%s%lld %s%s",
        (if !*is_zero { c" " } else { c"" }).as_ptr(),
        (if *is_before && value > 0 { c"+" } else { c"" }).as_ptr(),
        value,
        units,
        (if value != 1 { c"s" } else { c"" }).as_ptr()
    );

    /*
     * Each nonzero field sets is_before for (only) the next one.  This is a
     * tad bizarre but it's how it worked before...
     */
    *is_before = value < 0;
    *is_zero = false;
    cp.add(strlen(cp))
}

/* Append a verbose-style interval field, but only if value isn't zero */
unsafe fn AddVerboseIntPart(
    cp: *mut c_char,
    mut value: int64,
    units: *const c_char,
    is_zero: *mut bool,
    is_before: *mut bool,
) -> *mut c_char {
    if value == 0 {
        return cp;
    }
    /* first nonzero value sets is_before */
    if *is_zero {
        *is_before = value < 0;
        value = i64abs(value);
    } else if *is_before {
        value = value.wrapping_neg();
    }
    sprintf!(
        cp,
        " %lld %s%s",
        value,
        units,
        (if value == 1 { c"" } else { c"s" }).as_ptr()
    );
    *is_zero = false;
    cp.add(strlen(cp))
}

/*
 * EncodeInterval()
 * Interpret time structure as a delta time and convert to string.
 *
 * Support "traditional Postgres" and ISO-8601 styles.
 * Actually, afaik ISO does not address time interval formatting,
 *	but this looks similar to the spec for absolute date/time.
 * - thomas 1998-04-30
 *
 * Actually, afaik, ISO 8601 does specify formats for "time
 * intervals...[of the]...format with time-unit designators", which
 * are pretty ugly.  The format looks something like
 *	   P1Y1M1DT1H1M1.12345S
 * but useful for exchanging data with computers instead of humans.
 * - ron 2003-07-14
 *
 * And ISO's SQL 2008 standard specifies standards for
 * "year-month literal"s (that look like '2-3') and
 * "day-time literal"s (that look like ('4 5:6:7')
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EncodeInterval(itm: *mut pg_itm, style: c_int, str: *mut c_char) {
    let mut cp: *mut c_char = str;
    let mut year: c_int = (*itm).tm_year;
    let mut mon: c_int = (*itm).tm_mon;
    let mut mday: int64 = (*itm).tm_mday as int64; /* tm_mday could be INT_MIN */
    let mut hour: int64 = (*itm).tm_hour;
    let mut min: c_int = (*itm).tm_min;
    let mut sec: c_int = (*itm).tm_sec;
    let mut fsec: c_int = (*itm).tm_usec;
    let mut is_before: bool = false;
    let mut is_zero: bool = true;

    /*
     * The sign of year and month are guaranteed to match, since they are
     * stored internally as "month". But we'll need to check for is_before and
     * is_zero when determining the signs of day and hour/minute/seconds
     * fields.
     */
    match style {
        /* SQL Standard interval format */
        INTSTYLE_SQL_STANDARD => {
            let has_negative: bool =
                year < 0 || mon < 0 || mday < 0 || hour < 0 || min < 0 || sec < 0 || fsec < 0;
            let has_positive: bool =
                year > 0 || mon > 0 || mday > 0 || hour > 0 || min > 0 || sec > 0 || fsec > 0;
            let has_year_month: bool = year != 0 || mon != 0;
            let has_day_time: bool = mday != 0 || hour != 0 || min != 0 || sec != 0 || fsec != 0;
            let has_day: bool = mday != 0;
            let sql_standard_value: bool =
                !(has_negative && has_positive) && !(has_year_month && has_day_time);

            /*
             * SQL Standard wants only 1 "<sign>" preceding the whole
             * interval ... but can't do that if mixed signs.
             */
            if has_negative && sql_standard_value {
                *cp = b'-' as c_char;
                cp = cp.add(1);
                year = year.wrapping_neg();
                mon = mon.wrapping_neg();
                mday = mday.wrapping_neg();
                hour = hour.wrapping_neg();
                min = min.wrapping_neg();
                sec = sec.wrapping_neg();
                fsec = fsec.wrapping_neg();
            }

            if !has_negative && !has_positive {
                sprintf!(cp, "0");
            } else if !sql_standard_value {
                /*
                 * For non sql-standard interval values, force outputting
                 * the signs to avoid ambiguities with intervals with
                 * mixed sign components.
                 */
                let year_sign: c_char = (if year < 0 || mon < 0 { b'-' } else { b'+' }) as c_char;
                let day_sign: c_char = (if mday < 0 { b'-' } else { b'+' }) as c_char;
                let sec_sign: c_char = (if hour < 0 || min < 0 || sec < 0 || fsec < 0 {
                    b'-'
                } else {
                    b'+'
                }) as c_char;

                /* the chars are promoted to int for %c */
                sprintf!(
                    cp,
                    "%c%d-%d %c%lld %c%lld:%02d:",
                    year_sign as c_int,
                    abs(year),
                    abs(mon),
                    day_sign as c_int,
                    i64abs(mday),
                    sec_sign as c_int,
                    i64abs(hour),
                    abs(min)
                );
                cp = cp.add(strlen(cp));
                cp = AppendSeconds(cp, sec, fsec, MAX_INTERVAL_PRECISION, true);
                *cp = b'\0' as c_char;
            } else if has_year_month {
                sprintf!(cp, "%d-%d", year, mon);
            } else if has_day {
                sprintf!(cp, "%lld %lld:%02d:", mday, hour, min);
                cp = cp.add(strlen(cp));
                cp = AppendSeconds(cp, sec, fsec, MAX_INTERVAL_PRECISION, true);
                *cp = b'\0' as c_char;
            } else {
                sprintf!(cp, "%lld:%02d:", hour, min);
                cp = cp.add(strlen(cp));
                cp = AppendSeconds(cp, sec, fsec, MAX_INTERVAL_PRECISION, true);
                *cp = b'\0' as c_char;
            }
        }

        /* ISO 8601 "time-intervals by duration only" */
        INTSTYLE_ISO_8601 => {
            /* special-case zero to avoid printing nothing */
            if year == 0 && mon == 0 && mday == 0 && hour == 0 && min == 0 && sec == 0 && fsec == 0
            {
                sprintf!(cp, "PT0S");
            } else {
                *cp = b'P' as c_char;
                cp = cp.add(1);
                cp = AddISO8601IntPart(cp, year as int64, b'Y' as c_char);
                cp = AddISO8601IntPart(cp, mon as int64, b'M' as c_char);
                cp = AddISO8601IntPart(cp, mday, b'D' as c_char);
                if hour != 0 || min != 0 || sec != 0 || fsec != 0 {
                    *cp = b'T' as c_char;
                    cp = cp.add(1);
                }
                cp = AddISO8601IntPart(cp, hour, b'H' as c_char);
                cp = AddISO8601IntPart(cp, min as int64, b'M' as c_char);
                if sec != 0 || fsec != 0 {
                    if sec < 0 || fsec < 0 {
                        *cp = b'-' as c_char;
                        cp = cp.add(1);
                    }
                    cp = AppendSeconds(cp, sec, fsec, MAX_INTERVAL_PRECISION, false);
                    *cp = b'S' as c_char;
                    cp = cp.add(1);
                    *cp = b'\0' as c_char;
                    /* the C's "*cp++ = '\0'": cp is not read again */
                }
            }
        }

        /* Compatible with postgresql < 8.4 when DateStyle = 'iso' */
        INTSTYLE_POSTGRES => {
            cp = AddPostgresIntPart(
                cp,
                year as int64,
                c"year".as_ptr(),
                &raw mut is_zero,
                &raw mut is_before,
            );

            /*
             * Ideally we should spell out "month" like we do for "year" and
             * "day".  However, for backward compatibility, we can't easily
             * fix this.  bjm 2011-05-24
             */
            cp = AddPostgresIntPart(
                cp,
                mon as int64,
                c"mon".as_ptr(),
                &raw mut is_zero,
                &raw mut is_before,
            );
            cp = AddPostgresIntPart(
                cp,
                mday,
                c"day".as_ptr(),
                &raw mut is_zero,
                &raw mut is_before,
            );
            if is_zero || hour != 0 || min != 0 || sec != 0 || fsec != 0 {
                let minus: bool = hour < 0 || min < 0 || sec < 0 || fsec < 0;

                sprintf!(
                    cp,
                    "%s%s%02lld:%02d:",
                    (if is_zero { c"" } else { c" " }).as_ptr(),
                    (if minus {
                        c"-"
                    } else if is_before {
                        c"+"
                    } else {
                        c""
                    })
                    .as_ptr(),
                    i64abs(hour),
                    abs(min)
                );
                cp = cp.add(strlen(cp));
                cp = AppendSeconds(cp, sec, fsec, MAX_INTERVAL_PRECISION, true);
                *cp = b'\0' as c_char;
            }
        }

        /* Compatible with postgresql < 8.4 when DateStyle != 'iso' */
        /* INTSTYLE_POSTGRES_VERBOSE and default */
        _ => {
            strcpy(cp, c"@".as_ptr());
            cp = cp.add(1);
            cp = AddVerboseIntPart(
                cp,
                year as int64,
                c"year".as_ptr(),
                &raw mut is_zero,
                &raw mut is_before,
            );
            cp = AddVerboseIntPart(
                cp,
                mon as int64,
                c"mon".as_ptr(),
                &raw mut is_zero,
                &raw mut is_before,
            );
            cp = AddVerboseIntPart(
                cp,
                mday,
                c"day".as_ptr(),
                &raw mut is_zero,
                &raw mut is_before,
            );
            cp = AddVerboseIntPart(
                cp,
                hour,
                c"hour".as_ptr(),
                &raw mut is_zero,
                &raw mut is_before,
            );
            cp = AddVerboseIntPart(
                cp,
                min as int64,
                c"min".as_ptr(),
                &raw mut is_zero,
                &raw mut is_before,
            );
            if sec != 0 || fsec != 0 {
                *cp = b' ' as c_char;
                cp = cp.add(1);
                if sec < 0 || (sec == 0 && fsec < 0) {
                    if is_zero {
                        is_before = true;
                    } else if !is_before {
                        *cp = b'-' as c_char;
                        cp = cp.add(1);
                    }
                } else if is_before {
                    *cp = b'-' as c_char;
                    cp = cp.add(1);
                }
                cp = AppendSeconds(cp, sec, fsec, MAX_INTERVAL_PRECISION, false);
                /* We output "ago", not negatives, so use abs(). */
                sprintf!(
                    cp,
                    " sec%s",
                    (if abs(sec) != 1 || fsec != 0 {
                        c"s"
                    } else {
                        c""
                    })
                    .as_ptr()
                );
                is_zero = false;
            }
            /* identically zero? then put in a unitless zero... */
            if is_zero {
                strcat(cp, c" 0".as_ptr());
            }
            if is_before {
                strcat(cp, c" ago".as_ptr());
            }
        }
    }
}

/*
 * We've been burnt by stupid errors in the ordering of the datetkn tables
 * once too often.  Arrange to check them during postmaster start.
 */
unsafe fn CheckDateTokenTable(tablename: *const c_char, base: *const datetkn, nel: c_int) -> bool {
    pg_func!(CheckDateTokenTable);
    let mut ok: bool = true;
    let mut i: c_int;

    i = 0;
    while i < nel {
        /* check for token strings that don't fit */
        if strlen((*base.add(i as usize)).token.as_ptr()) > TOKMAXLEN as usize {
            /* %.*s is safe since all our tokens are ASCII */
            elog!(
                LOG,
                "token too long in %s table: \"%.*s\"",
                tablename,
                TOKMAXLEN + 1,
                (*base.add(i as usize)).token.as_ptr()
            );
            ok = false;
            break; /* don't risk applying strcmp */
        }
        /* check for out of order */
        if i > 0
            && strcmp(
                (*base.add((i - 1) as usize)).token.as_ptr(),
                (*base.add(i as usize)).token.as_ptr(),
            ) >= 0
        {
            elog!(
                LOG,
                "ordering error in %s table: \"%s\" >= \"%s\"",
                tablename,
                (*base.add((i - 1) as usize)).token.as_ptr(),
                (*base.add(i as usize)).token.as_ptr()
            );
            ok = false;
        }
        i += 1;
    }
    ok
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckDateTokenTables() -> bool {
    let mut ok: bool = true;

    Assert!(UNIX_EPOCH_JDATE == date2j(1970, 1, 1));
    Assert!(POSTGRES_EPOCH_JDATE == date2j(2000, 1, 1));

    ok &= CheckDateTokenTable(c"datetktbl".as_ptr(), datetktbl.as_ptr(), szdatetktbl);
    ok &= CheckDateTokenTable(c"deltatktbl".as_ptr(), deltatktbl.as_ptr(), szdeltatktbl);
    ok
}

/*
 * Common code for temporal prosupport functions: simplify, if possible,
 * a call to a temporal type's length-coercion function.
 *
 * Types time, timetz, timestamp and timestamptz each have a range of allowed
 * precisions.  An unspecified precision is rigorously equivalent to the
 * highest specifiable precision.  We can replace the function call with a
 * no-op RelabelType if it is coercing to the same or higher precision as the
 * input is known to have.
 *
 * The input Node is always a FuncExpr, but to reduce the #include footprint
 * of datetime.h, we declare it as Node *.
 *
 * Note: timestamp_scale throws an error when the typmod is out of range, but
 * we can't get there from a cast: our typmodin will have caught it already.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TemporalSimplify(max_precis: int32, node: *mut Node) -> *mut Node {
    let expr: *mut FuncExpr = castNode::<FuncExpr, Node>(T_FuncExpr, node);
    let mut ret: *mut Node = null_mut();
    let typmod: *mut Node;

    Assert!(list_length((*expr).args) >= 2);

    typmod = *lsecond((*expr).args) as *mut Node;

    if IsA(typmod, T_Const) && !(*(typmod as *mut Const)).constisnull {
        let source: *mut Node = *linitial((*expr).args) as *mut Node;
        let old_precis: int32 = exprTypmod(source);
        let new_precis: int32 = DatumGetInt32((*(typmod as *mut Const)).constvalue);

        if new_precis < 0
            || new_precis == max_precis
            || (old_precis >= 0 && new_precis >= old_precis)
        {
            ret = relabel_to_typmod(source, new_precis);
        }
    }

    ret
}

/*
 * This function gets called during timezone config file load or reload
 * to create the final array of timezone tokens.  The argument array
 * is already sorted in name order.
 *
 * The result is a TimeZoneAbbrevTable (which must be a single guc_malloc'd
 * chunk) or NULL on alloc failure.  No other error conditions are defined.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConvertTimeZoneAbbrevs(
    abbrevs: *mut tzEntry,
    n: c_int,
) -> *mut TimeZoneAbbrevTable {
    let tbl: *mut TimeZoneAbbrevTable;
    let mut tbl_size: Size;
    let mut i: c_int;

    /*
     * Space for fixed fields and datetkn array.  n is converted to size_t
     * and the size computed in size_t, wrapping as the C does.
     */
    tbl_size = offset_of!(TimeZoneAbbrevTable, abbrevs)
        .wrapping_add((n as Size).wrapping_mul(size_of::<datetkn>()));
    tbl_size = MAXALIGN(tbl_size);
    /* Count up space for dynamic abbreviations */
    i = 0;
    while i < n {
        let abbr: *mut tzEntry = abbrevs.add(i as usize);

        if !(*abbr).zone.is_null() {
            let dsize: Size;

            dsize = offset_of!(DynamicZoneAbbrev, zone)
                .wrapping_add(strlen((*abbr).zone))
                .wrapping_add(1);
            tbl_size = tbl_size.wrapping_add(MAXALIGN(dsize));
        }
        i += 1;
    }

    /* Alloc the result ... */
    tbl = guc_malloc(LOG, tbl_size) as *mut TimeZoneAbbrevTable;
    if tbl.is_null() {
        return null_mut();
    }

    /* ... and fill it in */
    (*tbl).tblsize = tbl_size;
    (*tbl).numabbrevs = n;
    /* in this loop, tbl_size reprises the space calculation above */
    tbl_size = offset_of!(TimeZoneAbbrevTable, abbrevs)
        .wrapping_add((n as Size).wrapping_mul(size_of::<datetkn>()));
    tbl_size = MAXALIGN(tbl_size);
    i = 0;
    while i < n {
        let abbr: *mut tzEntry = abbrevs.add(i as usize);
        let dtoken: *mut datetkn = (&raw mut (*tbl).abbrevs).cast::<datetkn>().add(i as usize);

        /* use strlcpy to truncate name if necessary */
        strlcpy(
            (&raw mut (*dtoken).token).cast::<c_char>(),
            (*abbr).abbrev,
            (TOKMAXLEN + 1) as _,
        );
        if !(*abbr).zone.is_null() {
            /* Allocate a DynamicZoneAbbrev for this abbreviation */
            let dtza: *mut DynamicZoneAbbrev;
            let dsize: Size;

            dtza = (tbl as *mut c_char).add(tbl_size) as *mut DynamicZoneAbbrev;
            (*dtza).tz = null_mut();
            strcpy((&raw mut (*dtza).zone).cast::<c_char>(), (*abbr).zone);

            (*dtoken).type_ = DYNTZ as c_char;
            /* value is offset from table start to DynamicZoneAbbrev */
            (*dtoken).value = tbl_size as int32;

            dsize = offset_of!(DynamicZoneAbbrev, zone)
                .wrapping_add(strlen((*abbr).zone))
                .wrapping_add(1);
            tbl_size = tbl_size.wrapping_add(MAXALIGN(dsize));
        } else {
            (*dtoken).type_ = (if (*abbr).is_dst { DTZ } else { TZ }) as c_char;
            (*dtoken).value = (*abbr).offset;
        }
        i += 1;
    }

    /* Assert the two loops above agreed on size calculations */
    Assert!((*tbl).tblsize == tbl_size);

    /* Check the ordering, if testing */
    Assert!(CheckDateTokenTable(
        c"timezone abbreviations".as_ptr(),
        (&raw const (*tbl).abbrevs).cast::<datetkn>(),
        n
    ));

    tbl
}

/*
 * Install a TimeZoneAbbrevTable as the active table.
 *
 * Caller is responsible that the passed table doesn't go away while in use.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstallTimeZoneAbbrevs(tbl: *mut TimeZoneAbbrevTable) {
    zoneabbrevtbl = tbl;
    /* reset tzabbrevcache, which may contain results from old table */
    memset(
        (&raw mut tzabbrevcache).cast(),
        0,
        size_of::<[TzAbbrevCache; MAXDATEFIELDS as usize]>(),
    );
}

/*
 * Helper subroutine to locate pg_tz timezone for a dynamic abbreviation.
 *
 * On failure, returns NULL and fills *extra for a DTERR_BAD_ZONE_ABBREV error.
 */
unsafe fn FetchDynamicTimeZone(
    tbl: *mut TimeZoneAbbrevTable,
    tp: *const datetkn,
    extra: *mut DateTimeErrorExtra,
) -> *mut pg_tz {
    let dtza: *mut DynamicZoneAbbrev;

    /* Just some sanity checks to prevent indexing off into nowhere */
    Assert!((*tp).type_ as c_int == DYNTZ);
    /* tp->value < tbl->tblsize is computed in size_t */
    Assert!((*tp).value > 0 && ((*tp).value as Size) < (*tbl).tblsize);

    dtza = (tbl as *mut c_char).offset((*tp).value as isize) as *mut DynamicZoneAbbrev;

    /* Look up the underlying zone if we haven't already */
    if (*dtza).tz.is_null() {
        (*dtza).tz = pg_tzset((&raw const (*dtza).zone).cast::<c_char>());
        if (*dtza).tz.is_null() {
            /* Ooops, bogus zone name in config file entry */
            (*extra).dtee_timezone = (&raw const (*dtza).zone).cast::<c_char>();
            (*extra).dtee_abbrev = (*tp).token.as_ptr();
        }
    }
    (*dtza).tz
}

/*
 * This set-returning function reads all the time zone abbreviations
 * defined by the IANA data for the current timezone setting,
 * and returns a set of (abbrev, utc_offset, is_dst).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_timezone_abbrevs_zone(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_timezone_abbrevs_zone);
    let mut funcctx: *mut FuncCallContext;
    let mut pindex: *mut c_int;
    let result: Datum;
    let tuple: HeapTuple;
    let mut values: [Datum; 3] = [0; 3];
    let nulls: [bool; 3] = [false; 3];
    let now: TimestampTz = GetCurrentTransactionStartTimestamp();
    let t: pg_time_t = timestamptz_to_time_t(now);
    let mut abbrev: *const c_char;
    let mut gmtoff: c_long = 0;
    let mut isdst: c_int = 0;
    let mut itm_in: MaybeUninit<pg_itm_in> = MaybeUninit::uninit();
    let resInterval: *mut Interval;

    /* stuff done only on the first call of the function */
    if SRF_IS_FIRSTCALL(fcinfo) {
        let mut tupdesc: TupleDesc = null_mut();
        let oldcontext: MemoryContext;

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /*
         * switch to memory context appropriate for multiple function calls
         */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /* allocate memory for user context */
        pindex = palloc_object::<c_int>();
        *pindex = 0;
        (*funcctx).user_fctx = pindex.cast();

        if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
            elog!(ERROR, "return type must be a row type");
        }
        (*funcctx).tuple_desc = tupdesc;

        MemoryContextSwitchTo(oldcontext);
    }

    /* stuff done on every call of the function */
    funcctx = SRF_PERCALL_SETUP(fcinfo);
    pindex = (*funcctx).user_fctx as *mut c_int;

    loop {
        abbrev = pg_get_next_timezone_abbrev(pindex, session_timezone);
        if abbrev.is_null() {
            break;
        }

        /* Ignore abbreviations that aren't all-alphabetic */
        if strspn(abbrev, c"ABCDEFGHIJKLMNOPQRSTUVWXYZ".as_ptr()) != strlen(abbrev) {
            continue;
        }

        /* Determine the current meaning of the abbrev */
        if !pg_interpret_timezone_abbrev(
            abbrev,
            &raw const t,
            &raw mut gmtoff,
            &raw mut isdst,
            session_timezone,
        ) {
            continue; /* hm, not actually used in this zone? */
        }

        values[0] = CStringGetTextDatum(abbrev);

        /* Convert offset (in seconds) to an interval; can't overflow */
        MemSet(itm_in.as_mut_ptr(), 0, size_of::<pg_itm_in>());
        (*itm_in.as_mut_ptr()).tm_usec = (gmtoff as int64).wrapping_mul(USECS_PER_SEC);
        resInterval = palloc_object::<Interval>();
        itmin2interval(itm_in.as_mut_ptr(), resInterval);
        values[1] = IntervalPGetDatum(resInterval);

        values[2] = BoolGetDatum(isdst != 0);

        tuple = heap_form_tuple((*funcctx).tuple_desc, values.as_ptr(), nulls.as_ptr());
        result = HeapTupleGetDatum(tuple);

        SRF_RETURN_NEXT!(fcinfo, funcctx, result);
    }

    SRF_RETURN_DONE!(fcinfo, funcctx);
}

/*
 * This set-returning function reads all the time zone abbreviations
 * defined by the timezone_abbreviations setting,
 * and returns a set of (abbrev, utc_offset, is_dst).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_timezone_abbrevs_abbrevs(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_timezone_abbrevs_abbrevs);
    let mut funcctx: *mut FuncCallContext;
    let mut pindex: *mut c_int;
    let result: Datum;
    let tuple: HeapTuple;
    let mut values: [Datum; 3] = [0; 3];
    let nulls: [bool; 3] = [false; 3];
    let tp: *const datetkn;
    let mut buffer: [c_char; (TOKMAXLEN + 1) as usize] = [0; (TOKMAXLEN + 1) as usize];
    let gmtoffset: c_int;
    let is_dst: bool;
    let mut p: *mut c_uchar;
    let mut itm_in: MaybeUninit<pg_itm_in> = MaybeUninit::uninit();
    let resInterval: *mut Interval;

    /* stuff done only on the first call of the function */
    if SRF_IS_FIRSTCALL(fcinfo) {
        let mut tupdesc: TupleDesc = null_mut();
        let oldcontext: MemoryContext;

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /*
         * switch to memory context appropriate for multiple function calls
         */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /* allocate memory for user context */
        pindex = palloc_object::<c_int>();
        *pindex = 0;
        (*funcctx).user_fctx = pindex.cast();

        if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
            elog!(ERROR, "return type must be a row type");
        }
        (*funcctx).tuple_desc = tupdesc;

        MemoryContextSwitchTo(oldcontext);
    }

    /* stuff done on every call of the function */
    funcctx = SRF_PERCALL_SETUP(fcinfo);
    pindex = (*funcctx).user_fctx as *mut c_int;

    if zoneabbrevtbl.is_null() || *pindex >= (*zoneabbrevtbl).numabbrevs {
        SRF_RETURN_DONE!(fcinfo, funcctx);
    }

    tp = (&raw const (*zoneabbrevtbl).abbrevs)
        .cast::<datetkn>()
        .add(*pindex as usize);

    match (*tp).type_ as c_int {
        TZ => {
            gmtoffset = (*tp).value;
            is_dst = false;
        }
        DTZ => {
            gmtoffset = (*tp).value;
            is_dst = true;
        }
        DYNTZ => {
            /* Determine the current meaning of the abbrev */
            let tzp: *mut pg_tz;
            let mut extra: MaybeUninit<DateTimeErrorExtra> = MaybeUninit::uninit();
            let now: TimestampTz;
            let mut isdst: c_int = 0;

            tzp = FetchDynamicTimeZone(zoneabbrevtbl, tp, extra.as_mut_ptr());
            if tzp.is_null() {
                DateTimeParseError(
                    DTERR_BAD_ZONE_ABBREV,
                    extra.as_mut_ptr(),
                    null(),
                    null(),
                    null_mut(),
                );
            }
            now = GetCurrentTransactionStartTimestamp();
            gmtoffset =
                DetermineTimeZoneAbbrevOffsetTS(now, (*tp).token.as_ptr(), tzp, &raw mut isdst)
                    .wrapping_neg();
            is_dst = isdst != 0;
        }
        _ => {
            elog!(ERROR, "unrecognized timezone type %d", (*tp).type_ as c_int);
            /* gmtoffset = 0; is_dst = false; keep compiler quiet: unreachable here */
        }
    }

    /*
     * Convert name to text, using upcasing conversion that is the inverse of
     * what ParseDateTime() uses.
     */
    strlcpy(
        buffer.as_mut_ptr(),
        (*tp).token.as_ptr(),
        size_of_val(&buffer) as _,
    );
    p = buffer.as_mut_ptr() as *mut c_uchar;
    while *p != 0 {
        *p = pg_toupper(*p);
        p = p.add(1);
    }

    values[0] = CStringGetTextDatum(buffer.as_ptr());

    /* Convert offset (in seconds) to an interval; can't overflow */
    MemSet(itm_in.as_mut_ptr(), 0, size_of::<pg_itm_in>());
    (*itm_in.as_mut_ptr()).tm_usec = (gmtoffset as int64).wrapping_mul(USECS_PER_SEC);
    resInterval = palloc_object::<Interval>();
    itmin2interval(itm_in.as_mut_ptr(), resInterval);
    values[1] = IntervalPGetDatum(resInterval);

    values[2] = BoolGetDatum(is_dst);

    *pindex += 1;

    tuple = heap_form_tuple((*funcctx).tuple_desc, values.as_ptr(), nulls.as_ptr());
    result = HeapTupleGetDatum(tuple);

    SRF_RETURN_NEXT!(fcinfo, funcctx, result);
}

/*
 * This set-returning function reads all the available full time zones
 * and returns a set of (name, abbrev, utc_offset, is_dst).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_timezone_names(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let tzenum: *mut pg_tzenum;
    let mut tz: *mut pg_tz;
    let mut values: [Datum; 4] = [0; 4];
    let nulls: [bool; 4] = [false; 4];
    let mut tzoff: c_int = 0;
    let mut tm: MaybeUninit<pg_tm> = MaybeUninit::uninit();
    let mut fsec: fsec_t = 0;
    let mut tzn: *const c_char = null();
    let mut resInterval: *mut Interval;
    let mut itm_in: MaybeUninit<pg_itm_in> = MaybeUninit::uninit();

    InitMaterializedSRF(fcinfo, 0);

    /* initialize timezone scanning code */
    tzenum = pg_tzenumerate_start();

    /* search for another zone to display */
    loop {
        tz = pg_tzenumerate_next(tzenum);
        if tz.is_null() {
            break;
        }

        /* Convert now() to local time in this zone */
        if timestamp2tm(
            GetCurrentTransactionStartTimestamp(),
            &raw mut tzoff,
            tm.as_mut_ptr(),
            &raw mut fsec,
            &raw mut tzn,
            tz,
        ) != 0
        {
            continue; /* ignore if conversion fails */
        }

        /*
         * IANA's rather silly "Factory" time zone used to emit ridiculously
         * long "abbreviations" such as "Local time zone must be set--see zic
         * manual page" or "Local time zone must be set--use tzsetup".  While
         * modern versions of tzdb emit the much saner "-00", it seems some
         * benighted packagers are hacking the IANA data so that it continues
         * to produce these strings.  To prevent producing a weirdly wide
         * abbrev column, reject ridiculously long abbreviations.
         */
        if !tzn.is_null() && strlen(tzn) > 31 {
            continue;
        }

        values[0] = CStringGetTextDatum(pg_get_timezone_name(tz));
        values[1] = CStringGetTextDatum(if !tzn.is_null() { tzn } else { c"".as_ptr() });

        /* Convert tzoff to an interval; can't overflow */
        MemSet(itm_in.as_mut_ptr(), 0, size_of::<pg_itm_in>());
        /* (int64) -tzoff * USECS_PER_SEC: the cast applies to -tzoff */
        (*itm_in.as_mut_ptr()).tm_usec =
            (tzoff.wrapping_neg() as int64).wrapping_mul(USECS_PER_SEC);
        resInterval = palloc_object::<Interval>();
        itmin2interval(itm_in.as_mut_ptr(), resInterval);
        values[2] = IntervalPGetDatum(resInterval);

        values[3] = BoolGetDatum((*tm.as_ptr()).tm_isdst > 0);

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
    }

    pg_tzenumerate_end(tzenum);
    0 as Datum
}

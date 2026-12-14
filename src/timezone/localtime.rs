/* Convert timestamp from pg_time_t to struct pg_tm.  */

/*
 * This file is in the public domain, so clarified as of
 * 1996-06-05 by Arthur David Olson.
 *
 * IDENTIFICATION
 *	  src/timezone/localtime.rs
 *
 * Ported from localtime.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * Port notes.
 *
 * The C has no #ifdef FRONTEND: it includes c.h, and initdb compiles the
 * same text.  struct state, struct ttinfo, struct lsinfo and the full
 * struct pg_tz are src/timezone/pgtz.h's, bound in pg_sys::pgtz (RULES.md,
 * section 4); the exported functions that take a pg_tz are written with
 * pg_sys::pg_tz, which pgtime.h leaves opaque, and convert the pointer on
 * entry, as pgtz.rs does.
 *
 * int_fast32_t is the bindings' type, which is the platform's: 32 bits on
 * macOS, 64 in glibc.  Arithmetic on it wraps (wrapping_*) wherever the
 * value comes from data, so that each platform overflows as its C does.
 */

/*
 * Leap second handling from Bradley White.
 * POSIX-style TZ environment variable handling from Guy Harris.
 */

/* this file needs to build in both frontend and backend contexts */

use core::ffi::{CStr, c_char, c_int, c_long, c_uchar, c_void};
use core::mem::{ManuallyDrop, size_of};
use core::ptr::{null, null_mut};

use pg_sys::libc::{
    EINVAL, ENOENT, INT_MAX, INT_MIN, errno, memcpy, memmove, strcmp, strcpy, strlen,
};
use pg_sys::pgtz::{
    AVGSECSPERYEAR, DAYSPERLYEAR, DAYSPERNYEAR, DAYSPERWEEK, EPOCH_WDAY, EPOCH_YEAR, HOURSPERDAY,
    MINSPERHOUR, MONSPERYEAR, SECSPERDAY, SECSPERHOUR, SECSPERMIN, SECSPERREPEAT,
    SECSPERREPEAT_BITS, TIME_T_MAX, TIME_T_MIN, TM_YEAR_BASE, TWOS_COMPLEMENT, TYPE_BIT,
    TYPE_SIGNED, TZ_MAX_CHARS, TZ_MAX_LEAPS, TZ_MAX_TIMES, TZ_MAX_TYPES, TZDEFAULT, YEARSPERREPEAT,
    int_fast32_t, int_fast64_t, is_digit, isleap, lsinfo, pg_tz, state, ttinfo, tzhead,
    uint_fast64_t,
};
use pg_sys::*;

pg_check_decl!(tzload(_, _, _, _));
pg_check_decl!(tzparse(_, _, _));
pg_check_decl!(pg_localtime(_, _));
pg_check_decl!(pg_gmtime(_));
pg_check_decl!(pg_next_dst_boundary(_, _, _, _, _, _, _));
pg_check_decl!(pg_interpret_timezone_abbrev(_, _, _, _, _));
pg_check_decl!(pg_timezone_abbrev_is_known(_, _, _, _, _));
pg_check_decl!(pg_get_next_timezone_abbrev(_, _));
pg_check_decl!(pg_get_timezone_offset(_, _));
pg_check_decl!(pg_get_timezone_name(_));
pg_check_decl!(pg_tz_acceptable(_));

/*
 * Someone might make incorrect use of a time zone abbreviation:
 *	1.	They might reference tzname[0] before calling tzset (explicitly
 *		or implicitly).
 *	2.	They might reference tzname[1] before calling tzset (explicitly
 *		or implicitly).
 *	3.	They might reference tzname[1] after setting to a time zone
 *		in which Daylight Saving Time is never observed.
 *	4.	They might reference tzname[0] after setting to a time zone
 *		in which Standard Time is never observed.
 *	5.	They might reference tm.tm_zone after calling offtime.
 * What's best to do in the above cases is open to debate;
 * for now, we just set things up so that in any of the five cases
 * WILDABBR is used. Another possibility: initialize tzname[0] to the
 * string "tzname[0] used before set", and similarly for the other cases.
 * And another: initialize tzname[0] to "ERA", with an explanation in the
 * manual page of what this "time zone abbreviation" means (doing this so
 * that tzname[0] has the "normal" length of three characters).
 */
/* #ifndef WILDABBR: nothing defines it */
const WILDABBR: &CStr = c"   ";

static wildabbr: &CStr = WILDABBR;

static gmt: &CStr = c"GMT";

/*
 * The DST rules to use if a POSIX TZ string has no rules.
 * Default to US rules as of 2017-05-07.
 * POSIX does not specify the default DST rules;
 * for historical reasons, US rules are a common default.
 */
const TZDEFRULESTRING: &CStr = c",M3.2.0,M11.1.0";

/* structs ttinfo, lsinfo, state have been moved to pgtz.h */

#[derive(Clone, Copy)]
#[repr(C)]
enum r_type {
    JULIAN_DAY,            /* Jn = Julian day */
    DAY_OF_YEAR,           /* n = day of year */
    MONTH_NTH_DAY_OF_WEEK, /* Mm.n.d = month, week, day of week */
}
use r_type::*;

#[derive(Clone, Copy)]
#[repr(C)]
struct rule {
    r_type: r_type,       /* type of rule */
    r_day: c_int,         /* day number of rule */
    r_week: c_int,        /* week number of rule */
    r_mon: c_int,         /* month number of rule */
    r_time: int_fast32_t, /* transition time of rule */
}

/*
 * Prototypes for static functions.
 */

/*
 * Section 4.12.3 of X3.159-1989 requires that
 *	Except for the strftime function, these functions [asctime,
 *	ctime, gmtime, localtime] return values in one of two static
 *	objects: a broken-down time structure and an array of char.
 * Thanks to Paul Eggert for noting this.
 */

static mut tm: pg_tm = unsafe { core::mem::zeroed() };

/* sizeof of the pointee, as the C's `sizeof p->field`; makes no reference */
#[inline(always)]
const fn size_of_pointee<T>(_: *const T) -> usize {
    size_of::<T>()
}

/* Initialize *S to a value based on UTOFF, ISDST, and DESIGIDX.  */
unsafe fn init_ttinfo(s: *mut ttinfo, utoff: int_fast32_t, isdst: bool, desigidx: c_int) {
    (*s).tt_utoff = utoff;
    (*s).tt_isdst = isdst;
    (*s).tt_desigidx = desigidx;
    (*s).tt_ttisstd = false;
    (*s).tt_ttisut = false;
}

unsafe fn detzcode(codep: *const c_char) -> int_fast32_t {
    let mut result: int_fast32_t;
    let mut i: c_int;
    let one: int_fast32_t = 1;
    let halfmaxval: int_fast32_t = one << (32 - 2);
    let maxval: int_fast32_t = halfmaxval - 1 + halfmaxval;
    let minval: int_fast32_t = -1 - maxval;

    result = (*codep.add(0) as c_int & 0x7f) as int_fast32_t;
    i = 1;
    while i < 4 {
        /* at most 31 bits: the shifted value stays below 2^31 */
        result = (result << 8) | (*codep.add(i as usize) as c_int & 0xff) as int_fast32_t;
        i += 1;
    }

    if (*codep.add(0) as c_int & 0x80) != 0 {
        /*
         * Do two's-complement negation even on non-two's-complement machines.
         * If the result would be minval - 1, return minval.
         */
        result -= (TWOS_COMPLEMENT::<int_fast32_t>() == 0 && result != 0) as int_fast32_t;
        result += minval;
    }
    return result;
}

unsafe fn detzcode64(codep: *const c_char) -> int_fast64_t {
    let mut result: uint_fast64_t;
    let mut i: c_int;
    let one: int_fast64_t = 1;
    let halfmaxval: int_fast64_t = one << (64 - 2);
    let maxval: int_fast64_t = halfmaxval - 1 + halfmaxval;
    let minval: int_fast64_t = (-TWOS_COMPLEMENT::<int_fast64_t>()) as int_fast64_t - maxval;

    result = (*codep.add(0) as c_int & 0x7f) as uint_fast64_t;
    i = 1;
    while i < 8 {
        result = (result << 8) | (*codep.add(i as usize) as c_int & 0xff) as uint_fast64_t;
        i += 1;
    }

    if (*codep.add(0) as c_int & 0x80) != 0 {
        /*
         * Do two's-complement negation even on non-two's-complement machines.
         * If the result would be minval - 1, return minval.
         */
        result -= (TWOS_COMPLEMENT::<int_fast64_t>() == 0 && result != 0) as uint_fast64_t;
        result = result.wrapping_add(minval as uint_fast64_t);
    }
    return result as int_fast64_t;
}

unsafe fn differ_by_repeat(t1: pg_time_t, t0: pg_time_t) -> bool {
    if TYPE_BIT::<pg_time_t>() - (TYPE_SIGNED::<pg_time_t>() as usize) < SECSPERREPEAT_BITS as usize
    {
        return false; /* return 0 */
    }
    return t1.wrapping_sub(t0) == SECSPERREPEAT;
}

/* Input buffer for data read from a compiled tz file.  */
#[derive(Clone, Copy)]
#[repr(C)]
union input_buffer {
    /* The first part of the buffer, interpreted as a header.  */
    tzhead: tzhead,

    /* The entire buffer.  */
    buf: [c_char; 2 * size_of::<tzhead>() + 2 * size_of::<state>() + 4 * TZ_MAX_TIMES as usize],
}

/* Local storage needed for 'tzloadbody'.  */
#[repr(C)]
union local_storage {
    /* The results of analyzing the file's contents after it is opened.  */
    u: ManuallyDrop<file_analysis>,
    /* We don't need the "fullname" member */
}

#[repr(C)]
struct file_analysis {
    /* The input buffer.  */
    u: input_buffer,

    /* A temporary state used for parsing a TZ string in the file.  */
    st: state,
}

/*
 * The layouts are the C's (sizeof and offsetof printed by a C program
 * compiled as the server compiles localtime.c, on each platform).
 */
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const _: () = {
    assert!(size_of::<input_buffer>() == 54968);
    assert!(size_of::<local_storage>() == 78408);
    assert!(core::mem::offset_of!(file_analysis, st) == 54968);
};
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const _: () = {
    assert!(size_of::<input_buffer>() == 59064);
    assert!(size_of::<local_storage>() == 84552);
    assert!(core::mem::offset_of!(file_analysis, st) == 59064);
};

/*
 * Load tz data from the file named NAME into *SP.  Read extended
 * format if DOEXTEND.  Use *LSP for temporary storage.  Return 0 on
 * success, an errno value on failure.
 * PG: If "canonname" is not NULL, then on success the canonical spelling of
 * given name is stored there (the buffer must be > TZ_STRLEN_MAX bytes!).
 */
/* at is 64 bits wide, so the C's range tests against TIME_T_MIN and TIME_T_MAX are constant */
#[allow(clippy::absurd_extreme_comparisons)]
unsafe fn tzloadbody(
    mut name: *const c_char,
    canonname: *mut c_char,
    sp: *mut state,
    doextend: bool,
    lsp: *mut local_storage,
) -> c_int {
    let mut i: c_int;
    let fid: c_int;
    let mut stored: c_int;
    let mut nread: isize;
    let up: *mut input_buffer = &raw mut (*(&raw mut (*lsp).u).cast::<file_analysis>()).u;
    let tzheadsize: c_int = size_of::<tzhead>() as c_int;

    (*sp).goahead = false;
    (*sp).goback = (*sp).goahead;

    if name.is_null() {
        name = TZDEFAULT.as_ptr();
        if name.is_null() {
            return EINVAL;
        }
    }

    if *name.add(0) == b':' as c_char {
        name = name.add(1);
    }

    fid = pg_open_tzfile(name, canonname);
    if fid < 0 {
        return ENOENT; /* pg_open_tzfile may not set errno */
    }

    nread = read(
        fid,
        (&raw mut (*up).buf).cast::<c_void>(),
        size_of_pointee(&raw const (*up).buf),
    );
    if nread < tzheadsize as isize {
        let err: c_int = if nread < 0 { *errno() } else { EINVAL };

        close(fid);
        return err;
    }
    if close(fid) < 0 {
        return *errno();
    }
    stored = 4;
    while stored <= 8 {
        let ttisstdcnt: int_fast32_t =
            detzcode((&raw const (*up).tzhead.tzh_ttisstdcnt).cast::<c_char>());
        let ttisutcnt: int_fast32_t =
            detzcode((&raw const (*up).tzhead.tzh_ttisutcnt).cast::<c_char>());
        let mut prevtr: int_fast64_t = 0;
        let mut prevcorr: int_fast32_t = 0;
        let mut leapcnt: int_fast32_t =
            detzcode((&raw const (*up).tzhead.tzh_leapcnt).cast::<c_char>());
        let mut timecnt: int_fast32_t =
            detzcode((&raw const (*up).tzhead.tzh_timecnt).cast::<c_char>());
        let typecnt: int_fast32_t =
            detzcode((&raw const (*up).tzhead.tzh_typecnt).cast::<c_char>());
        let charcnt: int_fast32_t =
            detzcode((&raw const (*up).tzhead.tzh_charcnt).cast::<c_char>());
        let mut p: *const c_char = (&raw const (*up).buf)
            .cast::<c_char>()
            .add(tzheadsize as usize);

        /*
         * Although tzfile(5) currently requires typecnt to be nonzero,
         * support future formats that may allow zero typecnt in files that
         * have a TZ string and no transitions.
         */
        if !(0 <= leapcnt
            && leapcnt < TZ_MAX_LEAPS as int_fast32_t
            && 0 <= typecnt
            && typecnt < TZ_MAX_TYPES as int_fast32_t
            && 0 <= timecnt
            && timecnt < TZ_MAX_TIMES as int_fast32_t
            && 0 <= charcnt
            && charcnt < TZ_MAX_CHARS as int_fast32_t
            && (ttisstdcnt == typecnt || ttisstdcnt == 0)
            && (ttisutcnt == typecnt || ttisutcnt == 0))
        {
            return EINVAL;
        }
        /*
         * Computed in int_fast32_t (int and int_fast32_t give int_fast32_t on
         * both platforms) and compared in ssize_t; every count is checked just
         * above, so nothing overflows.
         */
        if nread
            < (tzheadsize as int_fast32_t /* struct tzhead */
                + timecnt * stored as int_fast32_t /* ats */
                + timecnt /* types */
                + typecnt * 6 /* ttinfos */
                + charcnt /* chars */
                + leapcnt * (stored + 4) as int_fast32_t /* lsinfos */
                + ttisstdcnt /* ttisstds */
                + ttisutcnt) as isize
        /* ttisuts */
        {
            return EINVAL;
        }
        (*sp).leapcnt = leapcnt as c_int;
        (*sp).timecnt = timecnt as c_int;
        (*sp).typecnt = typecnt as c_int;
        (*sp).charcnt = charcnt as c_int;

        /*
         * Read transitions, discarding those out of pg_time_t range. But
         * pretend the last transition before TIME_T_MIN occurred at
         * TIME_T_MIN.
         */
        timecnt = 0;
        i = 0;
        while i < (*sp).timecnt {
            let at: int_fast64_t = if stored == 4 {
                detzcode(p) as int_fast64_t
            } else {
                detzcode64(p)
            };

            (*sp).types[i as usize] = (at <= TIME_T_MAX) as c_uchar;
            if (*sp).types[i as usize] != 0 {
                let attime: pg_time_t = if if TYPE_SIGNED::<pg_time_t>() != 0 {
                    at < TIME_T_MIN
                } else {
                    at < 0
                } {
                    TIME_T_MIN
                } else {
                    at
                };

                if timecnt != 0 && attime <= (*sp).ats[(timecnt - 1) as usize] {
                    if attime < (*sp).ats[(timecnt - 1) as usize] {
                        return EINVAL;
                    }
                    (*sp).types[(i - 1) as usize] = 0;
                    timecnt -= 1;
                }
                (*sp).ats[timecnt as usize] = attime;
                timecnt += 1;
            }
            p = p.add(stored as usize);
            i += 1;
        }

        timecnt = 0;
        i = 0;
        while i < (*sp).timecnt {
            let typ: c_uchar = *p as c_uchar;
            p = p.add(1);

            if (*sp).typecnt <= typ as c_int {
                return EINVAL;
            }
            if (*sp).types[i as usize] != 0 {
                (*sp).types[timecnt as usize] = typ;
                timecnt += 1;
            }
            i += 1;
        }
        (*sp).timecnt = timecnt as c_int;
        i = 0;
        while i < (*sp).typecnt {
            let ttisp: *mut ttinfo;
            let isdst: c_uchar;
            let desigidx: c_uchar;

            ttisp = &raw mut (*sp).ttis[i as usize];
            (*ttisp).tt_utoff = detzcode(p);
            p = p.add(4);
            isdst = *p as c_uchar;
            p = p.add(1);
            if !(isdst < 2) {
                return EINVAL;
            }
            (*ttisp).tt_isdst = isdst != 0;
            desigidx = *p as c_uchar;
            p = p.add(1);
            if !((desigidx as c_int) < (*sp).charcnt) {
                return EINVAL;
            }
            (*ttisp).tt_desigidx = desigidx as c_int;
            i += 1;
        }
        i = 0;
        while i < (*sp).charcnt {
            (*sp).chars[i as usize] = *p;
            p = p.add(1);
            i += 1;
        }
        (*sp).chars[i as usize] = b'\0' as c_char; /* ensure '\0' at end */

        /* Read leap seconds, discarding those out of pg_time_t range.  */
        leapcnt = 0;
        i = 0;
        while i < (*sp).leapcnt {
            let tr: int_fast64_t = if stored == 4 {
                detzcode(p) as int_fast64_t
            } else {
                detzcode64(p)
            };
            let corr: int_fast32_t = detzcode(p.add(stored as usize));

            p = p.add((stored + 4) as usize);
            /* Leap seconds cannot occur before the Epoch.  */
            if tr < 0 {
                return EINVAL;
            }
            if tr <= TIME_T_MAX {
                /*
                 * Leap seconds cannot occur more than once per UTC month, and
                 * UTC months are at least 28 days long (minus 1 second for a
                 * negative leap second).  Each leap second's correction must
                 * differ from the previous one's by 1 second.
                 */
                /* tr and prevtr are both >= 0: the difference cannot overflow */
                if tr - prevtr < (28 * SECSPERDAY - 1) as int_fast64_t
                    || (corr != prevcorr.wrapping_sub(1) && corr != prevcorr.wrapping_add(1))
                {
                    return EINVAL;
                }
                prevtr = tr;
                (*sp).lsis[leapcnt as usize].ls_trans = prevtr;
                prevcorr = corr;
                (*sp).lsis[leapcnt as usize].ls_corr = prevcorr as int_fast64_t;
                leapcnt += 1;
            }
            i += 1;
        }
        (*sp).leapcnt = leapcnt as c_int;

        i = 0;
        while i < (*sp).typecnt {
            let ttisp: *mut ttinfo;

            ttisp = &raw mut (*sp).ttis[i as usize];
            if ttisstdcnt == 0 {
                (*ttisp).tt_ttisstd = false;
            } else {
                if *p as c_int != true as c_int && *p as c_int != false as c_int {
                    return EINVAL;
                }
                (*ttisp).tt_ttisstd = *p != 0;
                p = p.add(1);
            }
            i += 1;
        }
        i = 0;
        while i < (*sp).typecnt {
            let ttisp: *mut ttinfo;

            ttisp = &raw mut (*sp).ttis[i as usize];
            if ttisutcnt == 0 {
                (*ttisp).tt_ttisut = false;
            } else {
                if *p as c_int != true as c_int && *p as c_int != false as c_int {
                    return EINVAL;
                }
                (*ttisp).tt_ttisut = *p != 0;
                p = p.add(1);
            }
            i += 1;
        }

        /*
         * If this is an old file, we're done.
         */
        if (*up).tzhead.tzh_version[0] == b'\0' as c_char {
            break;
        }
        nread -= p.offset_from((&raw const (*up).buf).cast::<c_char>());
        memmove(
            (&raw mut (*up).buf).cast::<c_void>(),
            p.cast::<c_void>(),
            nread as usize,
        );
        stored *= 2;
    }
    if doextend
        && nread > 2
        && (*up).buf[0] == b'\n' as c_char
        && (*up).buf[(nread - 1) as usize] == b'\n' as c_char
        && (*sp).typecnt + 2 <= TZ_MAX_TYPES
    {
        let ts: *mut state = &raw mut (*(&raw mut (*lsp).u).cast::<file_analysis>()).st;

        (*up).buf[(nread - 1) as usize] = b'\0' as c_char;
        if tzparse((&raw const (*up).buf[1]).cast::<c_char>(), ts, false) {
            /*
             * Attempt to reuse existing abbreviations. Without this,
             * America/Anchorage would be right on the edge after 2037 when
             * TZ_MAX_CHARS is 50, as sp->charcnt equals 40 (for LMT AST AWT
             * APT AHST AHDT YST AKDT AKST) and ts->charcnt equals 10 (for
             * AKST AKDT).  Reusing means sp->charcnt can stay 40 in this
             * example.
             */
            let mut gotabbr: c_int = 0;
            let mut charcnt: c_int = (*sp).charcnt;

            i = 0;
            while i < (*ts).typecnt {
                let tsabbr: *mut c_char = (&raw mut (*ts).chars)
                    .cast::<c_char>()
                    .offset((*ts).ttis[i as usize].tt_desigidx as isize);
                let mut j: c_int;

                j = 0;
                while j < charcnt {
                    if strcmp(
                        (&raw const (*sp).chars).cast::<c_char>().add(j as usize),
                        tsabbr,
                    ) == 0
                    {
                        (*ts).ttis[i as usize].tt_desigidx = j;
                        gotabbr += 1;
                        break;
                    }
                    j += 1;
                }
                if !(j < charcnt) {
                    let tsabbrlen: c_int = strlen(tsabbr) as c_int;

                    if j + tsabbrlen < TZ_MAX_CHARS {
                        strcpy(
                            (&raw mut (*sp).chars).cast::<c_char>().add(j as usize),
                            tsabbr,
                        );
                        charcnt = j + tsabbrlen + 1;
                        (*ts).ttis[i as usize].tt_desigidx = j;
                        gotabbr += 1;
                    }
                }
                i += 1;
            }
            if gotabbr == (*ts).typecnt {
                (*sp).charcnt = charcnt;

                /*
                 * Ignore any trailing, no-op transitions generated by zic as
                 * they don't help here and can run afoul of bugs in zic 2016j
                 * or earlier.
                 */
                while 1 < (*sp).timecnt
                    && ((*sp).types[((*sp).timecnt - 1) as usize]
                        == (*sp).types[((*sp).timecnt - 2) as usize])
                {
                    (*sp).timecnt -= 1;
                }

                i = 0;
                while i < (*ts).timecnt {
                    if (*sp).timecnt == 0
                        || ((*sp).ats[((*sp).timecnt - 1) as usize]
                            < (*ts).ats[i as usize]
                                .wrapping_add(leapcorr(sp, (*ts).ats[i as usize])))
                    {
                        break;
                    }
                    i += 1;
                }
                while i < (*ts).timecnt && (*sp).timecnt < TZ_MAX_TIMES {
                    (*sp).ats[(*sp).timecnt as usize] =
                        (*ts).ats[i as usize].wrapping_add(leapcorr(sp, (*ts).ats[i as usize]));
                    (*sp).types[(*sp).timecnt as usize] =
                        ((*sp).typecnt + (*ts).types[i as usize] as c_int) as c_uchar;
                    (*sp).timecnt += 1;
                    i += 1;
                }
                i = 0;
                while i < (*ts).typecnt {
                    (*sp).ttis[(*sp).typecnt as usize] = (*ts).ttis[i as usize];
                    (*sp).typecnt += 1;
                    i += 1;
                }
            }
        }
    }
    if (*sp).typecnt == 0 {
        return EINVAL;
    }
    if (*sp).timecnt > 1 {
        i = 1;
        while i < (*sp).timecnt {
            if typesequiv(
                sp,
                (*sp).types[i as usize] as c_int,
                (*sp).types[0] as c_int,
            ) && differ_by_repeat((*sp).ats[i as usize], (*sp).ats[0])
            {
                (*sp).goback = true;
                break;
            }
            i += 1;
        }
        i = (*sp).timecnt - 2;
        while i >= 0 {
            if typesequiv(
                sp,
                (*sp).types[((*sp).timecnt - 1) as usize] as c_int,
                (*sp).types[i as usize] as c_int,
            ) && differ_by_repeat(
                (*sp).ats[((*sp).timecnt - 1) as usize],
                (*sp).ats[i as usize],
            ) {
                (*sp).goahead = true;
                break;
            }
            i -= 1;
        }
    }

    /*
     * Infer sp->defaulttype from the data.  Although this default type is
     * always zero for data from recent tzdb releases, things are trickier for
     * data from tzdb 2018e or earlier.
     *
     * The first set of heuristics work around bugs in 32-bit data generated
     * by tzdb 2013c or earlier.  The workaround is for zones like
     * Australia/Macquarie where timestamps before the first transition have a
     * time type that is not the earliest standard-time type.  See:
     * https://mm.icann.org/pipermail/tz/2013-May/019368.html
     */

    /*
     * If type 0 is unused in transitions, it's the type to use for early
     * times.
     */
    i = 0;
    while i < (*sp).timecnt {
        if (*sp).types[i as usize] == 0 {
            break;
        }
        i += 1;
    }
    i = if i < (*sp).timecnt { -1 } else { 0 };

    /*
     * Absent the above, if there are transition times and the first
     * transition is to a daylight time find the standard type less than and
     * closest to the type of the first transition.
     */
    if i < 0 && (*sp).timecnt > 0 && (*sp).ttis[(*sp).types[0] as usize].tt_isdst {
        i = (*sp).types[0] as c_int;
        loop {
            i -= 1;
            if !(i >= 0) {
                break;
            }
            if !(*sp).ttis[i as usize].tt_isdst {
                break;
            }
        }
    }

    /*
     * The next heuristics are for data generated by tzdb 2018e or earlier,
     * for zones like EST5EDT where the first transition is to DST.
     */

    /*
     * If no result yet, find the first standard type. If there is none, punt
     * to type zero.
     */
    if i < 0 {
        i = 0;
        while (*sp).ttis[i as usize].tt_isdst {
            i += 1;
            if i >= (*sp).typecnt {
                i = 0;
                break;
            }
        }
    }

    /*
     * A simple 'sp->defaulttype = 0;' would suffice here if we didn't have to
     * worry about 2018e-or-earlier data.  Even simpler would be to remove the
     * defaulttype member and just use 0 in its place.
     */
    (*sp).defaulttype = i;

    return 0;
}

/*
 * Load tz data from the file named NAME into *SP.  Read extended
 * format if DOEXTEND.  Return 0 on success, an errno value on failure.
 * PG: If "canonname" is not NULL, then on success the canonical spelling of
 * given name is stored there (the buffer must be > TZ_STRLEN_MAX bytes!).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tzload(
    name: *const c_char,
    canonname: *mut c_char,
    sp: *mut state,
    doextend: bool,
) -> c_int {
    /*
     * PG: by default, we allocate the "union local_storage" space via malloc,
     * since it's about 70kB which seems like a lot of stack space, and we're
     * hardly concerned about an extra malloc/free cycle here.  But under
     * USE_VALGRIND, put the variable on the stack, to intentionally increase
     * the amount of stack space allocated in the postmaster.  This prevents a
     * bad interaction between Valgrind and Python 3.14, for reasons that are
     * obscure and most likely no fault of ours.
     */
    let r: c_int;
    let lsp: *mut local_storage;
    #[cfg(USE_VALGRIND)]
    let mut ls: core::mem::MaybeUninit<local_storage> = core::mem::MaybeUninit::uninit();

    #[cfg(USE_VALGRIND)]
    {
        lsp = ls.as_mut_ptr();
    }
    #[cfg(not(USE_VALGRIND))]
    {
        lsp = malloc(size_of::<local_storage>() as _).cast::<local_storage>();
        if lsp.is_null() {
            return *errno();
        }
    }
    r = tzloadbody(name, canonname, sp, doextend, lsp);
    #[cfg(not(USE_VALGRIND))]
    free(lsp.cast::<c_void>());
    return r;
}

unsafe fn typesequiv(sp: *const state, a: c_int, b: c_int) -> bool {
    let result: bool;

    if sp.is_null() || a < 0 || a >= (*sp).typecnt || b < 0 || b >= (*sp).typecnt {
        result = false;
    } else {
        let ap: *const ttinfo = &raw const (*sp).ttis[a as usize];
        let bp: *const ttinfo = &raw const (*sp).ttis[b as usize];

        result = (*ap).tt_utoff == (*bp).tt_utoff
            && (*ap).tt_isdst == (*bp).tt_isdst
            && (*ap).tt_ttisstd == (*bp).tt_ttisstd
            && (*ap).tt_ttisut == (*bp).tt_ttisut
            && (strcmp(
                (&raw const (*sp).chars)
                    .cast::<c_char>()
                    .offset((*ap).tt_desigidx as isize),
                (&raw const (*sp).chars)
                    .cast::<c_char>()
                    .offset((*bp).tt_desigidx as isize),
            ) == 0);
    }
    return result;
}

static mon_lengths: [[c_int; MONSPERYEAR as usize]; 2] = [
    [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31],
    [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31],
];

static year_lengths: [c_int; 2] = [DAYSPERNYEAR, DAYSPERLYEAR];

/*
 * Given a pointer into a timezone string, scan until a character that is not
 * a valid character in a time zone abbreviation is found.
 * Return a pointer to that character.
 */

unsafe fn getzname(mut strp: *const c_char) -> *const c_char {
    let mut c: c_char;

    loop {
        c = *strp;
        if !(c != b'\0' as c_char
            && !is_digit(c)
            && c != b',' as c_char
            && c != b'-' as c_char
            && c != b'+' as c_char)
        {
            break;
        }
        strp = strp.add(1);
    }
    return strp;
}

/*
 * Given a pointer into an extended timezone string, scan until the ending
 * delimiter of the time zone abbreviation is located.
 * Return a pointer to the delimiter.
 *
 * As with getzname above, the legal character set is actually quite
 * restricted, with other characters producing undefined results.
 * We don't do any checking here; checking is done later in common-case code.
 */

unsafe fn getqzname(mut strp: *const c_char, delim: c_int) -> *const c_char {
    let mut c: c_int;

    loop {
        c = *strp as c_int;
        if !(c != b'\0' as c_int && c != delim) {
            break;
        }
        strp = strp.add(1);
    }
    return strp;
}

/*
 * Given a pointer into a timezone string, extract a number from that string.
 * Check that the number is within a specified range; if it is not, return
 * NULL.
 * Otherwise, return a pointer to the first character not part of the number.
 */

unsafe fn getnum(
    mut strp: *const c_char,
    nump: *mut c_int,
    min: c_int,
    max: c_int,
) -> *const c_char {
    let mut c: c_char;
    let mut num: c_int;

    if strp.is_null() {
        return null();
    }
    c = *strp;
    if !is_digit(c) {
        return null();
    }
    num = 0;
    loop {
        /* num <= max before the step, and every max is below 400 */
        num = num * 10 + (c as c_int - b'0' as c_int);
        if num > max {
            return null(); /* illegal value */
        }
        strp = strp.add(1);
        c = *strp;
        if !is_digit(c) {
            break;
        }
    }
    if num < min {
        return null(); /* illegal value */
    }
    *nump = num;
    return strp;
}

/*
 * Given a pointer into a timezone string, extract a number of seconds,
 * in hh[:mm[:ss]] form, from the string.
 * If any error occurs, return NULL.
 * Otherwise, return a pointer to the first character not part of the number
 * of seconds.
 */

unsafe fn getsecs(mut strp: *const c_char, secsp: *mut int_fast32_t) -> *const c_char {
    let mut num: c_int = 0;

    /*
     * 'HOURSPERDAY * DAYSPERWEEK - 1' allows quasi-Posix rules like
     * "M10.4.6/26", which does not conform to Posix, but which specifies the
     * equivalent of "02:00 on the first Sunday on or after 23 Oct".
     */
    strp = getnum(strp, &raw mut num, 0, HOURSPERDAY * DAYSPERWEEK - 1);
    if strp.is_null() {
        return null();
    }
    /* num is at most 167, so these sums stay below 604,861 */
    *secsp = num as int_fast32_t * SECSPERHOUR as int_fast32_t;
    if *strp == b':' as c_char {
        strp = strp.add(1);
        strp = getnum(strp, &raw mut num, 0, MINSPERHOUR - 1);
        if strp.is_null() {
            return null();
        }
        *secsp += (num * SECSPERMIN) as int_fast32_t;
        if *strp == b':' as c_char {
            strp = strp.add(1);
            /* 'SECSPERMIN' allows for leap seconds.  */
            strp = getnum(strp, &raw mut num, 0, SECSPERMIN);
            if strp.is_null() {
                return null();
            }
            *secsp += num as int_fast32_t;
        }
    }
    return strp;
}

/*
 * Given a pointer into a timezone string, extract an offset, in
 * [+-]hh[:mm[:ss]] form, from the string.
 * If any error occurs, return NULL.
 * Otherwise, return a pointer to the first character not part of the time.
 */

unsafe fn getoffset(mut strp: *const c_char, offsetp: *mut int_fast32_t) -> *const c_char {
    let mut neg: bool = false;

    if *strp == b'-' as c_char {
        neg = true;
        strp = strp.add(1);
    } else if *strp == b'+' as c_char {
        strp = strp.add(1);
    }
    strp = getsecs(strp, offsetp);
    if strp.is_null() {
        return null(); /* illegal time */
    }
    if neg {
        /* getsecs() gives at most 604,860 */
        *offsetp = -*offsetp;
    }
    return strp;
}

/*
 * Given a pointer into a timezone string, extract a rule in the form
 * date[/time]. See POSIX section 8 for the format of "date" and "time".
 * If a valid rule is not found, return NULL.
 * Otherwise, return a pointer to the first character not part of the rule.
 */

unsafe fn getrule(mut strp: *const c_char, rulep: *mut rule) -> *const c_char {
    if *strp == b'J' as c_char {
        /*
         * Julian day.
         */
        (*rulep).r_type = JULIAN_DAY;
        strp = strp.add(1);
        strp = getnum(strp, &raw mut (*rulep).r_day, 1, DAYSPERNYEAR);
    } else if *strp == b'M' as c_char {
        /*
         * Month, week, day.
         */
        (*rulep).r_type = MONTH_NTH_DAY_OF_WEEK;
        strp = strp.add(1);
        strp = getnum(strp, &raw mut (*rulep).r_mon, 1, MONSPERYEAR);
        if strp.is_null() {
            return null();
        }
        /* if (*strp++ != '.') */
        if *strp != b'.' as c_char {
            return null();
        }
        strp = strp.add(1);
        strp = getnum(strp, &raw mut (*rulep).r_week, 1, 5);
        if strp.is_null() {
            return null();
        }
        /* if (*strp++ != '.') */
        if *strp != b'.' as c_char {
            return null();
        }
        strp = strp.add(1);
        strp = getnum(strp, &raw mut (*rulep).r_day, 0, DAYSPERWEEK - 1);
    } else if is_digit(*strp) {
        /*
         * Day of year.
         */
        (*rulep).r_type = DAY_OF_YEAR;
        strp = getnum(strp, &raw mut (*rulep).r_day, 0, DAYSPERLYEAR - 1);
    } else {
        return null(); /* invalid format */
    }
    if strp.is_null() {
        return null();
    }
    if *strp == b'/' as c_char {
        /*
         * Time specified.
         */
        strp = strp.add(1);
        strp = getoffset(strp, &raw mut (*rulep).r_time);
    } else {
        (*rulep).r_time = (2 * SECSPERHOUR) as int_fast32_t; /* default = 2:00:00 */
    }
    return strp;
}

/*
 * Given a year, a rule, and the offset from UT at the time that rule takes
 * effect, calculate the year-relative time that rule takes effect.
 */

unsafe fn transtime(year: c_int, rulep: *const rule, offset: int_fast32_t) -> int_fast32_t {
    let leapyear: bool;
    let mut value: int_fast32_t;
    let mut i: c_int;
    let mut d: c_int;
    let m1: c_int;
    let yy0: c_int;
    let yy1: c_int;
    let yy2: c_int;
    let mut dow: c_int;

    /* INITIALIZE(value): a value no path reads */
    #[allow(unused_assignments)]
    {
        value = 0;
    }
    leapyear = isleap(year) != 0;
    match (*rulep).r_type {
        JULIAN_DAY => {
            /*
             * Jn - Julian day, 1 == January 1, 60 == March 1 even in leap
             * years. In non-leap years, or if the day number is 59 or less,
             * just add SECSPERDAY times the day number-1 to the time of
             * January 1, midnight, to get the day.
             */
            value = ((*rulep).r_day - 1) as int_fast32_t * SECSPERDAY;
            if leapyear && (*rulep).r_day >= 60 {
                value += SECSPERDAY;
            }
        }

        DAY_OF_YEAR => {
            /*
             * n - day of year. Just add SECSPERDAY times the day number to
             * the time of January 1, midnight, to get the day.
             */
            value = (*rulep).r_day as int_fast32_t * SECSPERDAY;
        }

        MONTH_NTH_DAY_OF_WEEK => {
            /*
             * Mm.n.d - nth "dth day" of month m.
             */

            /*
             * Use Zeller's Congruence to get day-of-week of first day of
             * month.
             */
            m1 = ((*rulep).r_mon + 9) % 12 + 1;
            yy0 = if (*rulep).r_mon <= 2 { year - 1 } else { year };
            yy1 = yy0 / 100;
            yy2 = yy0 % 100;
            dow = ((26 * m1 - 2) / 10 + 1 + yy2 + yy2 / 4 + yy1 / 4 - 2 * yy1) % 7;
            if dow < 0 {
                dow += DAYSPERWEEK;
            }

            /*
             * "dow" is the day-of-week of the first day of the month. Get the
             * day-of-month (zero-origin) of the first "dow" day of the month.
             */
            d = (*rulep).r_day - dow;
            if d < 0 {
                d += DAYSPERWEEK;
            }
            i = 1;
            while i < (*rulep).r_week {
                if d + DAYSPERWEEK >= mon_lengths[leapyear as usize][((*rulep).r_mon - 1) as usize]
                {
                    break;
                }
                d += DAYSPERWEEK;
                i += 1;
            }

            /*
             * "d" is the day-of-month (zero-origin) of the day we want.
             */
            value = d as int_fast32_t * SECSPERDAY;
            i = 0;
            while i < (*rulep).r_mon - 1 {
                value += mon_lengths[leapyear as usize][i as usize] as int_fast32_t * SECSPERDAY;
                i += 1;
            }
        }
    }

    /*
     * "value" is the year-relative time of 00:00:00 UT on the day in
     * question. To get the year-relative time of the specified local time on
     * that day, add the transition time and the current offset from UT.
     */
    return value.wrapping_add((*rulep).r_time).wrapping_add(offset);
}

/*
 * Given a POSIX section 8-style TZ string, fill in the rule tables as
 * appropriate.
 * Returns true on success, false on failure.
 */
/* the swap of starttime and endtime is the C's */
#[allow(clippy::manual_swap)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tzparse(mut name: *const c_char, sp: *mut state, lastditch: bool) -> bool {
    let mut stdname: *const c_char;
    let mut dstname: *const c_char = null();
    let stdlen: usize;
    let dstlen: usize;
    let mut charcnt: usize;
    let mut stdoffset: int_fast32_t = 0;
    let mut dstoffset: int_fast32_t = 0;
    let mut cp: *mut c_char;
    let load_ok: bool;

    stdname = name;
    if lastditch {
        /* Unlike IANA, don't assume name is exactly "GMT" */
        stdlen = strlen(name); /* length of standard zone name */
        name = name.add(stdlen);
        stdoffset = 0;
    } else {
        if *name == b'<' as c_char {
            name = name.add(1);
            stdname = name;
            name = getqzname(name, b'>' as c_int);
            if *name != b'>' as c_char {
                return false;
            }
            stdlen = name.offset_from(stdname) as usize;
            name = name.add(1);
        } else {
            name = getzname(name);
            stdlen = name.offset_from(stdname) as usize;
        }
        if *name == b'\0' as c_char {
            /* we allow empty STD abbrev, unlike IANA */
            return false;
        }
        name = getoffset(name, &raw mut stdoffset);
        if name.is_null() {
            return false;
        }
    }
    charcnt = stdlen + 1;
    if size_of_pointee(&raw const (*sp).chars) < charcnt {
        return false;
    }

    /*
     * The IANA code always tries to tzload(TZDEFRULES) here.  We do not want
     * to do that; it would be bad news in the lastditch case, where we can't
     * assume pg_open_tzfile() is sane yet.  Moreover, if we did load it and
     * it contains leap-second-dependent info, that would cause problems too.
     * Finally, IANA has deprecated the TZDEFRULES feature, so it presumably
     * will die at some point.  Desupporting it now seems like good
     * future-proofing.
     */
    load_ok = false;
    (*sp).goahead = false;
    (*sp).goback = (*sp).goahead; /* simulate failed tzload() */
    (*sp).leapcnt = 0; /* intentionally assume no leap seconds */

    if *name != b'\0' as c_char {
        if *name == b'<' as c_char {
            name = name.add(1);
            dstname = name;
            name = getqzname(name, b'>' as c_int);
            if *name != b'>' as c_char {
                return false;
            }
            dstlen = name.offset_from(dstname) as usize;
            name = name.add(1);
        } else {
            dstname = name;
            name = getzname(name);
            dstlen = name.offset_from(dstname) as usize; /* length of DST abbr. */
        }
        if dstlen == 0 {
            return false;
        }
        charcnt += dstlen + 1;
        if size_of_pointee(&raw const (*sp).chars) < charcnt {
            return false;
        }
        if *name != b'\0' as c_char && *name != b',' as c_char && *name != b';' as c_char {
            name = getoffset(name, &raw mut dstoffset);
            if name.is_null() {
                return false;
            }
        } else {
            dstoffset = stdoffset.wrapping_sub(SECSPERHOUR as int_fast32_t);
        }
        if *name == b'\0' as c_char && !load_ok {
            name = TZDEFRULESTRING.as_ptr();
        }
        if *name == b',' as c_char || *name == b';' as c_char {
            /* uninitialized in the C; getrule() fills in what transtime() reads */
            let mut start: rule = core::mem::zeroed();
            let mut end: rule = core::mem::zeroed();
            let mut year: c_int;
            let mut yearlim: c_int;
            let mut timecnt: c_int;
            let mut janfirst: pg_time_t;
            let mut janoffset: int_fast32_t = 0;
            let mut yearbeg: c_int;

            name = name.add(1);
            name = getrule(name, &raw mut start);
            if name.is_null() {
                return false;
            }
            /* if (*name++ != ',') */
            if *name != b',' as c_char {
                return false;
            }
            name = name.add(1);
            name = getrule(name, &raw mut end);
            if name.is_null() {
                return false;
            }
            if *name != b'\0' as c_char {
                return false;
            }
            (*sp).typecnt = 2; /* standard time and DST */

            /*
             * Two transitions per year, from EPOCH_YEAR forward.
             */
            init_ttinfo(&raw mut (*sp).ttis[0], -stdoffset, false, 0);
            init_ttinfo(
                &raw mut (*sp).ttis[1],
                -dstoffset,
                true,
                (stdlen + 1) as c_int,
            );
            (*sp).defaulttype = 0;
            timecnt = 0;
            janfirst = 0;
            yearbeg = EPOCH_YEAR;

            loop {
                let yearsecs: int_fast32_t =
                    year_lengths[isleap(yearbeg - 1) as usize] as int_fast32_t * SECSPERDAY;

                yearbeg -= 1;
                if increment_overflow_time(&raw mut janfirst, -yearsecs) {
                    janoffset = -yearsecs;
                    break;
                }
                if !(EPOCH_YEAR - YEARSPERREPEAT / 2 < yearbeg) {
                    break;
                }
            }

            yearlim = yearbeg + YEARSPERREPEAT + 1;
            year = yearbeg;
            while year < yearlim {
                let mut starttime: int_fast32_t = transtime(year, &raw const start, stdoffset);
                let mut endtime: int_fast32_t = transtime(year, &raw const end, dstoffset);
                let yearsecs: int_fast32_t =
                    year_lengths[isleap(year) as usize] as int_fast32_t * SECSPERDAY;
                let reversed: bool = endtime < starttime;

                if reversed {
                    let swap: int_fast32_t = starttime;

                    starttime = endtime;
                    endtime = swap;
                }
                if reversed
                    || (starttime < endtime
                        && (endtime.wrapping_sub(starttime)
                            < (yearsecs.wrapping_add(stdoffset.wrapping_sub(dstoffset)))))
                {
                    if TZ_MAX_TIMES - 2 < timecnt {
                        break;
                    }
                    (*sp).ats[timecnt as usize] = janfirst;
                    if !increment_overflow_time(
                        &raw mut (*sp).ats[timecnt as usize],
                        janoffset.wrapping_add(starttime),
                    ) {
                        (*sp).types[timecnt as usize] = (!reversed) as c_uchar;
                        timecnt += 1;
                    }
                    (*sp).ats[timecnt as usize] = janfirst;
                    if !increment_overflow_time(
                        &raw mut (*sp).ats[timecnt as usize],
                        janoffset.wrapping_add(endtime),
                    ) {
                        (*sp).types[timecnt as usize] = reversed as c_uchar;
                        timecnt += 1;
                        yearlim = year + YEARSPERREPEAT + 1;
                    }
                }
                if increment_overflow_time(&raw mut janfirst, janoffset.wrapping_add(yearsecs)) {
                    break;
                }
                janoffset = 0;
                year += 1;
            }
            (*sp).timecnt = timecnt;
            if timecnt == 0 {
                (*sp).ttis[0] = (*sp).ttis[1];
                (*sp).typecnt = 1; /* Perpetual DST.  */
            } else if YEARSPERREPEAT < year - yearbeg {
                (*sp).goahead = true;
                (*sp).goback = (*sp).goahead;
            }
        } else {
            let mut theirstdoffset: int_fast32_t;
            let mut theirdstoffset: int_fast32_t;
            let mut theiroffset: int_fast32_t;
            let isdst: bool;
            let mut i: c_int;
            let mut j: c_int;

            if *name != b'\0' as c_char {
                return false;
            }

            /*
             * Initial values of theirstdoffset and theirdstoffset.
             */
            theirstdoffset = 0;
            i = 0;
            while i < (*sp).timecnt {
                j = (*sp).types[i as usize] as c_int;
                if !(*sp).ttis[j as usize].tt_isdst {
                    theirstdoffset = (*sp).ttis[j as usize].tt_utoff.wrapping_neg();
                    break;
                }
                i += 1;
            }
            theirdstoffset = 0;
            i = 0;
            while i < (*sp).timecnt {
                j = (*sp).types[i as usize] as c_int;
                if (*sp).ttis[j as usize].tt_isdst {
                    theirdstoffset = (*sp).ttis[j as usize].tt_utoff.wrapping_neg();
                    break;
                }
                i += 1;
            }

            /*
             * Initially we're assumed to be in standard time.
             */
            isdst = false;
            /* read by no path: the loop below assigns before it reads */
            #[allow(unused_assignments)]
            {
                theiroffset = theirstdoffset;
            }

            /*
             * Now juggle transition times and types tracking offsets as you
             * do.
             */
            i = 0;
            while i < (*sp).timecnt {
                j = (*sp).types[i as usize] as c_int;
                (*sp).types[i as usize] = (*sp).ttis[j as usize].tt_isdst as c_uchar;
                if (*sp).ttis[j as usize].tt_ttisut {
                    /* No adjustment to transition time */
                } else {
                    /*
                     * If daylight saving time is in effect, and the
                     * transition time was not specified as standard time, add
                     * the daylight saving time offset to the transition time;
                     * otherwise, add the standard time offset to the
                     * transition time.
                     */
                    /*
                     * Transitions from DST to DDST will effectively disappear
                     * since POSIX provides for only one DST offset.
                     */
                    if isdst && !(*sp).ttis[j as usize].tt_ttisstd {
                        (*sp).ats[i as usize] = (*sp).ats[i as usize]
                            .wrapping_add(dstoffset.wrapping_sub(theirdstoffset) as pg_time_t);
                    } else {
                        (*sp).ats[i as usize] = (*sp).ats[i as usize]
                            .wrapping_add(stdoffset.wrapping_sub(theirstdoffset) as pg_time_t);
                    }
                }
                theiroffset = (*sp).ttis[j as usize].tt_utoff.wrapping_neg();
                if (*sp).ttis[j as usize].tt_isdst {
                    theirdstoffset = theiroffset;
                } else {
                    theirstdoffset = theiroffset;
                }
                i += 1;
            }

            /*
             * Finally, fill in ttis.
             */
            init_ttinfo(&raw mut (*sp).ttis[0], -stdoffset, false, 0);
            init_ttinfo(
                &raw mut (*sp).ttis[1],
                -dstoffset,
                true,
                (stdlen + 1) as c_int,
            );
            (*sp).typecnt = 2;
            (*sp).defaulttype = 0;
        }
    } else {
        dstlen = 0;
        (*sp).typecnt = 1; /* only standard time */
        (*sp).timecnt = 0;
        init_ttinfo(&raw mut (*sp).ttis[0], -stdoffset, false, 0);
        (*sp).defaulttype = 0;
    }
    (*sp).charcnt = charcnt as c_int;
    cp = (&raw mut (*sp).chars).cast::<c_char>();
    memcpy(cp.cast::<c_void>(), stdname.cast::<c_void>(), stdlen);
    cp = cp.add(stdlen);
    *cp = b'\0' as c_char;
    cp = cp.add(1);
    if dstlen != 0 {
        memcpy(cp.cast::<c_void>(), dstname.cast::<c_void>(), dstlen);
        *cp.add(dstlen) = b'\0' as c_char;
    }
    return true;
}

unsafe fn gmtload(sp: *mut state) {
    if tzload(gmt.as_ptr(), null_mut(), sp, true) != 0 {
        tzparse(gmt.as_ptr(), sp, true);
    }
}

/*
 * The easy way to behave "as if no library function calls" localtime
 * is to not call it, so we drop its guts into "localsub", which can be
 * freely called. (And no, the PANS doesn't require the above behavior,
 * but it *is* desirable.)
 */
unsafe fn localsub(sp: *const state, timep: *const pg_time_t, tmp: *mut pg_tm) -> *mut pg_tm {
    let ttisp: *const ttinfo;
    let i: c_int;
    let result: *mut pg_tm;
    let t: pg_time_t = *timep;

    if sp.is_null() {
        return gmtsub(timep, 0, tmp);
    }
    if ((*sp).goback && t < (*sp).ats[0])
        || ((*sp).goahead && t > (*sp).ats[((*sp).timecnt - 1) as usize])
    {
        let mut newt: pg_time_t = t;
        let mut seconds: pg_time_t;
        let years: pg_time_t;

        if t < (*sp).ats[0] {
            seconds = (*sp).ats[0].wrapping_sub(t);
        } else {
            seconds = t.wrapping_sub((*sp).ats[((*sp).timecnt - 1) as usize]);
        }
        seconds = seconds.wrapping_sub(1);
        /* |seconds / SECSPERREPEAT| < 2^30: neither step overflows */
        years = (seconds / SECSPERREPEAT + 1) * YEARSPERREPEAT as pg_time_t;
        seconds = years.wrapping_mul(AVGSECSPERYEAR as pg_time_t);
        if t < (*sp).ats[0] {
            newt = newt.wrapping_add(seconds);
        } else {
            newt = newt.wrapping_sub(seconds);
        }
        if newt < (*sp).ats[0] || newt > (*sp).ats[((*sp).timecnt - 1) as usize] {
            return null_mut(); /* "cannot happen" */
        }
        result = localsub(sp, &raw const newt, tmp);
        if !result.is_null() {
            let mut newy: int_fast64_t;

            newy = (*result).tm_year as int_fast64_t;
            /* tm_year is an int and |years| < 2^39: no overflow */
            if t < (*sp).ats[0] {
                newy -= years;
            } else {
                newy += years;
            }
            if !(INT_MIN as int_fast64_t <= newy && newy <= INT_MAX as int_fast64_t) {
                return null_mut();
            }
            (*result).tm_year = newy as c_int;
        }
        return result;
    }
    if (*sp).timecnt == 0 || t < (*sp).ats[0] {
        i = (*sp).defaulttype;
    } else {
        let mut lo: c_int = 1;
        let mut hi: c_int = (*sp).timecnt;

        while lo < hi {
            let mid: c_int = (lo + hi) >> 1;

            if t < (*sp).ats[mid as usize] {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        i = (*sp).types[(lo - 1) as usize] as c_int;
    }
    ttisp = &raw const (*sp).ttis[i as usize];

    /*
     * To get (wrong) behavior that's compatible with System V Release 2.0
     * you'd replace the statement below with t += ttisp->tt_utoff;
     * timesub(&t, 0L, sp, tmp);
     */
    result = timesub(&raw const t, (*ttisp).tt_utoff, sp, tmp);
    if !result.is_null() {
        (*result).tm_isdst = (*ttisp).tt_isdst as c_int;
        /* unconstify(char *, ...) */
        (*result).tm_zone = (&raw const (*sp).chars)
            .cast::<c_char>()
            .offset((*ttisp).tt_desigidx as isize);
    }
    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_localtime(
    timep: *const pg_time_t,
    tz: *const pg_sys::pg_tz,
) -> *mut pg_tm {
    let tz: *const pg_tz = tz.cast::<pg_tz>();

    return localsub(&raw const (*tz).state, timep, &raw mut tm);
}

/*
 * gmtsub is to gmtime as localsub is to localtime.
 *
 * Except we have a private "struct state" for GMT, so no sp is passed in.
 */

unsafe fn gmtsub(timep: *const pg_time_t, offset: int_fast32_t, tmp: *mut pg_tm) -> *mut pg_tm {
    let result: *mut pg_tm;

    /* GMT timezone state data is kept here */
    static mut gmtptr: *mut state = null_mut();

    if gmtptr.is_null() {
        /* Allocate on first use */
        gmtptr = malloc(size_of::<state>() as _).cast::<state>();
        if gmtptr.is_null() {
            return null_mut(); /* errno should be set by malloc */
        }
        gmtload(gmtptr);
    }

    result = timesub(timep, offset, gmtptr, tmp);

    /*
     * Could get fancy here and deliver something such as "+xx" or "-xx" if
     * offset is non-zero, but this is no time for a treasure hunt.
     */
    if offset != 0 {
        (*tmp).tm_zone = wildabbr.as_ptr();
    } else {
        (*tmp).tm_zone = (&raw const (*gmtptr).chars).cast::<c_char>();
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_gmtime(timep: *const pg_time_t) -> *mut pg_tm {
    return gmtsub(timep, 0, &raw mut tm);
}

/*
 * Return the number of leap years through the end of the given year
 * where, to make the math easy, the answer for year zero is defined as zero.
 */

fn leaps_thru_end_of_nonneg(y: c_int) -> c_int {
    return y / 4 - y / 100 + y / 400;
}

fn leaps_thru_end_of(y: c_int) -> c_int {
    /* y < 0 in the first arm, so -1 - y cannot overflow */
    return if y < 0 {
        -1 - leaps_thru_end_of_nonneg(-1 - y)
    } else {
        leaps_thru_end_of_nonneg(y)
    };
}

/* PERF: the date fields timesub() computed last, and for which day */
struct TimesubCache {
    valid: bool,
    day: pg_time_t,
    tm_year: c_int,
    tm_yday: c_int,
    tm_wday: c_int,
    tm_mon: c_int,
    tm_mday: c_int,
}

static mut timesub_cache: TimesubCache = TimesubCache {
    valid: false,
    day: 0,
    tm_year: 0,
    tm_yday: 0,
    tm_wday: 0,
    tm_mon: 0,
    tm_mday: 0,
};

/* about 35000 years either side of 1970, and a week */
const TIMESUB_CACHE_T_LIMIT: pg_time_t = 1 << 40;
/* SECSPERDAY and offset are int_fast32_t: an i64 on Linux, an i32 on macOS */
#[allow(clippy::unnecessary_cast)]
const TIMESUB_CACHE_OFFSET_LIMIT: i64 = 7 * SECSPERDAY as i64;

unsafe fn timesub(
    timep: *const pg_time_t,
    offset: int_fast32_t,
    sp: *const state,
    tmp: *mut pg_tm,
) -> *mut pg_tm {
    let mut lp: *const lsinfo;
    let mut tdays: pg_time_t;
    let mut idays: c_int; /* unsigned would be so 2003 */
    let mut rem: int_fast64_t;
    let mut y: c_int;
    let ip: *const c_int;
    let mut corr: int_fast64_t;
    let mut hit: bool;
    let mut i: c_int;

    /*
     * PERF: 19.0 works out the year, month and day of *timep + offset from
     * scratch on every call.  Without leap seconds (no lsinfo in sp, so corr
     * is 0 and hit false below), the date fields depend only on the day
     * number floor((*timep + offset) / SECSPERDAY), computed below the way
     * the C's tdays/rem steps do; timesub_cache keeps them for the last day
     * worked out, and a call for the same day fills them in from it.  The
     * time-of-day fields are computed as the C computes them.  Only for
     * values far inside the range where the C's overflow checks can fail.
     */
    let mut cache_day: Option<pg_time_t> = None;
    #[allow(clippy::unnecessary_cast)]
    if (sp.is_null() || (*sp).leapcnt == 0)
        && (-TIMESUB_CACHE_T_LIMIT..=TIMESUB_CACHE_T_LIMIT).contains(&*timep)
        && (-TIMESUB_CACHE_OFFSET_LIMIT..=TIMESUB_CACHE_OFFSET_LIMIT).contains(&(offset as i64))
    {
        let mut day: pg_time_t = *timep / SECSPERDAY as pg_time_t;
        let mut r: int_fast64_t =
            (*timep % SECSPERDAY as pg_time_t) as int_fast64_t + offset as int_fast64_t;

        while r < 0 {
            r += SECSPERDAY as int_fast64_t;
            day -= 1;
        }
        while r >= SECSPERDAY as int_fast64_t {
            r -= SECSPERDAY as int_fast64_t;
            day += 1;
        }
        if timesub_cache.valid && timesub_cache.day == day {
            (*tmp).tm_year = timesub_cache.tm_year;
            (*tmp).tm_yday = timesub_cache.tm_yday;
            (*tmp).tm_wday = timesub_cache.tm_wday;
            (*tmp).tm_hour = (r / SECSPERHOUR as int_fast64_t) as c_int;
            r %= SECSPERHOUR as int_fast64_t;
            (*tmp).tm_min = (r / SECSPERMIN as int_fast64_t) as c_int;
            (*tmp).tm_sec = (r % SECSPERMIN as int_fast64_t) as c_int;
            (*tmp).tm_mon = timesub_cache.tm_mon;
            (*tmp).tm_mday = timesub_cache.tm_mday;
            (*tmp).tm_isdst = 0;
            (*tmp).tm_gmtoff = offset as c_long;
            return tmp;
        }
        cache_day = Some(day);
    }

    'out_of_range: {
        corr = 0;
        hit = false;
        i = if sp.is_null() { 0 } else { (*sp).leapcnt };
        loop {
            i -= 1;
            if !(i >= 0) {
                break;
            }
            lp = &raw const (*sp).lsis[i as usize];
            if *timep >= (*lp).ls_trans {
                corr = (*lp).ls_corr;
                hit = *timep == (*lp).ls_trans
                    && (if i == 0 { 0 } else { (*lp.sub(1)).ls_corr }) < corr;
                break;
            }
        }
        y = EPOCH_YEAR;
        tdays = *timep / SECSPERDAY as pg_time_t;
        rem = *timep % SECSPERDAY as pg_time_t;
        while tdays < 0 || tdays >= year_lengths[isleap(y) as usize] as pg_time_t {
            let mut newy: c_int;
            let tdelta: pg_time_t;
            let mut idelta: c_int;
            let leapdays: c_int;

            tdelta = tdays / DAYSPERLYEAR as pg_time_t;
            if !((TYPE_SIGNED::<pg_time_t>() == 0 || INT_MIN as pg_time_t <= tdelta)
                && tdelta <= INT_MAX as pg_time_t)
            {
                break 'out_of_range;
            }
            idelta = tdelta as c_int;
            if idelta == 0 {
                idelta = if tdays < 0 { -1 } else { 1 };
            }
            newy = y;
            if increment_overflow(&raw mut newy, idelta) {
                break 'out_of_range;
            }
            leapdays = leaps_thru_end_of(newy.wrapping_sub(1))
                .wrapping_sub(leaps_thru_end_of(y.wrapping_sub(1)));
            tdays = tdays.wrapping_sub(
                (newy as pg_time_t)
                    .wrapping_sub(y as pg_time_t)
                    .wrapping_mul(DAYSPERNYEAR as pg_time_t),
            );
            tdays = tdays.wrapping_sub(leapdays as pg_time_t);
            y = newy;
        }

        /*
         * Given the range, we can now fearlessly cast...
         */
        idays = tdays as c_int;
        rem = rem.wrapping_add((offset as int_fast64_t).wrapping_sub(corr));
        while rem < 0 {
            rem += SECSPERDAY as int_fast64_t;
            idays = idays.wrapping_sub(1);
        }
        while rem >= SECSPERDAY as int_fast64_t {
            rem -= SECSPERDAY as int_fast64_t;
            idays = idays.wrapping_add(1);
        }
        while idays < 0 {
            if increment_overflow(&raw mut y, -1) {
                break 'out_of_range;
            }
            idays += year_lengths[isleap(y) as usize];
        }
        while idays >= year_lengths[isleap(y) as usize] {
            idays -= year_lengths[isleap(y) as usize];
            if increment_overflow(&raw mut y, 1) {
                break 'out_of_range;
            }
        }
        (*tmp).tm_year = y;
        if increment_overflow(&raw mut (*tmp).tm_year, -TM_YEAR_BASE) {
            break 'out_of_range;
        }
        (*tmp).tm_yday = idays;

        /*
         * The "extra" mods below avoid overflow problems.
         */
        (*tmp).tm_wday = EPOCH_WDAY
            .wrapping_add(
                (y.wrapping_sub(EPOCH_YEAR) % DAYSPERWEEK).wrapping_mul(DAYSPERNYEAR % DAYSPERWEEK),
            )
            .wrapping_add(leaps_thru_end_of(y.wrapping_sub(1)))
            .wrapping_sub(leaps_thru_end_of(EPOCH_YEAR - 1))
            .wrapping_add(idays);
        (*tmp).tm_wday %= DAYSPERWEEK;
        if (*tmp).tm_wday < 0 {
            (*tmp).tm_wday += DAYSPERWEEK;
        }
        (*tmp).tm_hour = (rem / SECSPERHOUR as int_fast64_t) as c_int;
        rem %= SECSPERHOUR as int_fast64_t;
        (*tmp).tm_min = (rem / SECSPERMIN as int_fast64_t) as c_int;

        /*
         * A positive leap second requires a special representation. This uses
         * "... ??:59:60" et seq.
         */
        (*tmp).tm_sec = (rem % SECSPERMIN as int_fast64_t) as c_int + hit as c_int;
        ip = mon_lengths[isleap(y) as usize].as_ptr();
        (*tmp).tm_mon = 0;
        while idays >= *ip.offset((*tmp).tm_mon as isize) {
            idays -= *ip.offset((*tmp).tm_mon as isize);
            (*tmp).tm_mon += 1;
        }
        (*tmp).tm_mday = idays + 1;
        (*tmp).tm_isdst = 0;
        (*tmp).tm_gmtoff = offset as c_long;
        /* PERF: see above */
        if let Some(day) = cache_day {
            timesub_cache = TimesubCache {
                valid: true,
                day,
                tm_year: (*tmp).tm_year,
                tm_yday: (*tmp).tm_yday,
                tm_wday: (*tmp).tm_wday,
                tm_mon: (*tmp).tm_mon,
                tm_mday: (*tmp).tm_mday,
            };
        }
        return tmp;
    }

    /* out_of_range: */
    *errno() = EOVERFLOW;
    return null_mut();
}

/*
 * Normalize logic courtesy Paul Eggert.
 */

unsafe fn increment_overflow(ip: *mut c_int, j: c_int) -> bool {
    let i: c_int = *ip;

    /*----------
     * If i >= 0 there can only be overflow if i + j > INT_MAX
     * or if j > INT_MAX - i; given i >= 0, INT_MAX - i cannot overflow.
     * If i < 0 there can only be overflow if i + j < INT_MIN
     * or if j < INT_MIN - i; given i < 0, INT_MIN - i cannot overflow.
     *----------
     */
    if if i >= 0 {
        j > INT_MAX - i
    } else {
        j < INT_MIN - i
    } {
        return true;
    }
    *ip += j;
    return false;
}

unsafe fn increment_overflow_time(tp: *mut pg_time_t, j: int_fast32_t) -> bool {
    /*----------
     * This is like
     * 'if (! (TIME_T_MIN <= *tp + j && *tp + j <= TIME_T_MAX)) ...',
     * except that it does the right thing even if *tp + j would overflow.
     *----------
     */
    if !(if j < 0 {
        if TYPE_SIGNED::<pg_time_t>() != 0 {
            TIME_T_MIN - j as pg_time_t <= *tp
        } else {
            -1 - (j as pg_time_t) < *tp
        }
    } else {
        *tp <= TIME_T_MAX - j as pg_time_t
    }) {
        return true;
    }
    *tp += j as pg_time_t;
    return false;
}

unsafe fn leapcorr(sp: *const state, t: pg_time_t) -> int_fast64_t {
    let mut lp: *const lsinfo;
    let mut i: c_int;

    i = (*sp).leapcnt;
    loop {
        i -= 1;
        if !(i >= 0) {
            break;
        }
        lp = &raw const (*sp).lsis[i as usize];
        if t >= (*lp).ls_trans {
            return (*lp).ls_corr;
        }
    }
    return 0;
}

/*
 * Find the next DST transition time in the given zone after the given time
 *
 * *timep and *tz are input arguments, the other parameters are output values.
 *
 * When the function result is 1, *boundary is set to the pg_time_t
 * representation of the next DST transition time after *timep,
 * *before_gmtoff and *before_isdst are set to the GMT offset and isdst
 * state prevailing just before that boundary (in particular, the state
 * prevailing at *timep), and *after_gmtoff and *after_isdst are set to
 * the state prevailing just after that boundary.
 *
 * When the function result is 0, there is no known DST transition
 * after *timep, but *before_gmtoff and *before_isdst indicate the GMT
 * offset and isdst state prevailing at *timep.  (This would occur in
 * DST-less time zones, or if a zone has permanently ceased using DST.)
 *
 * A function result of -1 indicates failure (this case does not actually
 * occur in our current implementation).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_next_dst_boundary(
    timep: *const pg_time_t,
    before_gmtoff: *mut c_long,
    before_isdst: *mut c_int,
    boundary: *mut pg_time_t,
    after_gmtoff: *mut c_long,
    after_isdst: *mut c_int,
    tz: *const pg_sys::pg_tz,
) -> c_int {
    let sp: *const state;
    let mut ttisp: *const ttinfo;
    let i: c_int;
    let mut j: c_int;
    let t: pg_time_t = *timep;

    sp = &raw const (*tz.cast::<pg_tz>()).state;
    if (*sp).timecnt == 0 {
        /* non-DST zone, use the defaulttype */
        ttisp = &raw const (*sp).ttis[(*sp).defaulttype as usize];
        *before_gmtoff = (*ttisp).tt_utoff as c_long;
        *before_isdst = (*ttisp).tt_isdst as c_int;
        return 0;
    }
    if ((*sp).goback && t < (*sp).ats[0])
        || ((*sp).goahead && t > (*sp).ats[((*sp).timecnt - 1) as usize])
    {
        /* For values outside the transition table, extrapolate */
        let mut newt: pg_time_t = t;
        let mut seconds: pg_time_t;
        let mut tcycles: pg_time_t;
        let icycles: int64;
        let result: c_int;

        if t < (*sp).ats[0] {
            seconds = (*sp).ats[0].wrapping_sub(t);
        } else {
            seconds = t.wrapping_sub((*sp).ats[((*sp).timecnt - 1) as usize]);
        }
        seconds = seconds.wrapping_sub(1);
        tcycles = seconds / YEARSPERREPEAT as pg_time_t / AVGSECSPERYEAR as pg_time_t;
        /* |tcycles| < 2^30 */
        tcycles += 1;
        icycles = tcycles;
        if tcycles - icycles >= 1 || icycles - tcycles >= 1 {
            return -1;
        }
        seconds = icycles;
        seconds = seconds.wrapping_mul(YEARSPERREPEAT as pg_time_t);
        seconds = seconds.wrapping_mul(AVGSECSPERYEAR as pg_time_t);
        if t < (*sp).ats[0] {
            newt = newt.wrapping_add(seconds);
        } else {
            newt = newt.wrapping_sub(seconds);
        }
        if newt < (*sp).ats[0] || newt > (*sp).ats[((*sp).timecnt - 1) as usize] {
            return -1; /* "cannot happen" */
        }

        result = pg_next_dst_boundary(
            &raw const newt,
            before_gmtoff,
            before_isdst,
            boundary,
            after_gmtoff,
            after_isdst,
            tz,
        );
        if t < (*sp).ats[0] {
            *boundary = (*boundary).wrapping_sub(seconds);
        } else {
            *boundary = (*boundary).wrapping_add(seconds);
        }
        return result;
    }

    if t >= (*sp).ats[((*sp).timecnt - 1) as usize] {
        /* No known transition > t, so use last known segment's type */
        i = (*sp).types[((*sp).timecnt - 1) as usize] as c_int;
        ttisp = &raw const (*sp).ttis[i as usize];
        *before_gmtoff = (*ttisp).tt_utoff as c_long;
        *before_isdst = (*ttisp).tt_isdst as c_int;
        return 0;
    }
    if t < (*sp).ats[0] {
        /* For "before", use the defaulttype */
        ttisp = &raw const (*sp).ttis[(*sp).defaulttype as usize];
        *before_gmtoff = (*ttisp).tt_utoff as c_long;
        *before_isdst = (*ttisp).tt_isdst as c_int;
        *boundary = (*sp).ats[0];
        /* And for "after", use the first segment's type */
        i = (*sp).types[0] as c_int;
        ttisp = &raw const (*sp).ttis[i as usize];
        *after_gmtoff = (*ttisp).tt_utoff as c_long;
        *after_isdst = (*ttisp).tt_isdst as c_int;
        return 1;
    }
    /* Else search to find the boundary following t */
    {
        let mut lo: c_int = 1;
        let mut hi: c_int = (*sp).timecnt - 1;

        while lo < hi {
            let mid: c_int = (lo + hi) >> 1;

            if t < (*sp).ats[mid as usize] {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        i = lo;
    }
    j = (*sp).types[(i - 1) as usize] as c_int;
    ttisp = &raw const (*sp).ttis[j as usize];
    *before_gmtoff = (*ttisp).tt_utoff as c_long;
    *before_isdst = (*ttisp).tt_isdst as c_int;
    *boundary = (*sp).ats[i as usize];
    j = (*sp).types[i as usize] as c_int;
    ttisp = &raw const (*sp).ttis[j as usize];
    *after_gmtoff = (*ttisp).tt_utoff as c_long;
    *after_isdst = (*ttisp).tt_isdst as c_int;
    return 1;
}

/*
 * Identify a timezone abbreviation's meaning in the given zone
 *
 * Determine the GMT offset and DST flag associated with the abbreviation.
 * This is generally used only when the abbreviation has actually changed
 * meaning over time; therefore, we also take a UTC cutoff time, and return
 * the meaning in use at or most recently before that time, or the meaning
 * in first use after that time if the abbrev was never used before that.
 *
 * On success, returns true and sets *gmtoff and *isdst.  If the abbreviation
 * was never used at all in this zone, returns false.
 *
 * Note: abbrev is matched case-sensitively; it should be all-upper-case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_interpret_timezone_abbrev(
    abbrev: *const c_char,
    timep: *const pg_time_t,
    gmtoff: *mut c_long,
    isdst: *mut c_int,
    tz: *const pg_sys::pg_tz,
) -> bool {
    let tz: *const pg_tz = tz.cast::<pg_tz>();
    let sp: *const state;
    let abbrs: *const c_char;
    let mut ttisp: *const ttinfo;
    let mut abbrind: c_int;
    let cutoff: c_int;
    let mut i: c_int;
    let t: pg_time_t = *timep;

    sp = &raw const (*tz).state;

    /*
     * Locate the abbreviation in the zone's abbreviation list.  We assume
     * there are not duplicates in the list.
     */
    abbrs = (&raw const (*sp).chars).cast::<c_char>();
    abbrind = 0;
    while abbrind < (*sp).charcnt {
        if strcmp(abbrev, abbrs.offset(abbrind as isize)) == 0 {
            break;
        }
        while *abbrs.offset(abbrind as isize) != b'\0' as c_char {
            abbrind += 1;
        }
        abbrind += 1;
    }
    if abbrind >= (*sp).charcnt {
        return false; /* not there! */
    }

    /*
     * Unlike pg_next_dst_boundary, we needn't sweat about extrapolation
     * (goback/goahead zones).  Finding the newest or oldest meaning of the
     * abbreviation should get us what we want, since extrapolation would just
     * be repeating the newest or oldest meanings.
     *
     * Use binary search to locate the first transition > cutoff time.  (Note
     * that sp->timecnt could be zero, in which case this loop does nothing
     * and only the defaulttype entry will be checked.)
     */
    {
        let mut lo: c_int = 0;
        let mut hi: c_int = (*sp).timecnt;

        while lo < hi {
            let mid: c_int = (lo + hi) >> 1;

            if t < (*sp).ats[mid as usize] {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        cutoff = lo;
    }

    /*
     * Scan backwards to find the latest interval using the given abbrev
     * before the cutoff time.
     */
    i = cutoff - 1;
    while i >= 0 {
        ttisp = &raw const (*sp).ttis[(*sp).types[i as usize] as usize];
        if (*ttisp).tt_desigidx == abbrind {
            *gmtoff = (*ttisp).tt_utoff as c_long;
            *isdst = (*ttisp).tt_isdst as c_int;
            return true;
        }
        i -= 1;
    }

    /*
     * Not found yet; check the defaulttype, which is notionally the era
     * before any of the entries in sp->types[].
     */
    ttisp = &raw const (*sp).ttis[(*sp).defaulttype as usize];
    if (*ttisp).tt_desigidx == abbrind {
        *gmtoff = (*ttisp).tt_utoff as c_long;
        *isdst = (*ttisp).tt_isdst as c_int;
        return true;
    }

    /*
     * Not there, so scan forwards to find the first one after the cutoff.
     */
    i = cutoff;
    while i < (*sp).timecnt {
        ttisp = &raw const (*sp).ttis[(*sp).types[i as usize] as usize];
        if (*ttisp).tt_desigidx == abbrind {
            *gmtoff = (*ttisp).tt_utoff as c_long;
            *isdst = (*ttisp).tt_isdst as c_int;
            return true;
        }
        i += 1;
    }

    return false; /* hm, not actually used in any interval? */
}

/*
 * Detect whether a timezone abbreviation is defined within the given zone.
 *
 * This is similar to pg_interpret_timezone_abbrev() but is not concerned
 * with a specific point in time.  We want to know if the abbreviation is
 * known at all, and if so whether it has one meaning or several.
 *
 * Returns true if the abbreviation is known, false if not.
 * If the abbreviation is known and has a single meaning (only one value
 * of gmtoff/isdst), sets *isfixed = true and sets *gmtoff and *isdst.
 * If there are multiple meanings, sets *isfixed = false.
 *
 * Note: abbrev is matched case-sensitively; it should be all-upper-case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_timezone_abbrev_is_known(
    abbrev: *const c_char,
    isfixed: *mut bool,
    gmtoff: *mut c_long,
    isdst: *mut c_int,
    tz: *const pg_sys::pg_tz,
) -> bool {
    let tz: *const pg_tz = tz.cast::<pg_tz>();
    let mut result: bool = false;
    let sp: *const state = &raw const (*tz).state;
    let abbrs: *const c_char;
    let mut abbrind: c_int;

    /*
     * Locate the abbreviation in the zone's abbreviation list.  We assume
     * there are not duplicates in the list.
     */
    abbrs = (&raw const (*sp).chars).cast::<c_char>();
    abbrind = 0;
    while abbrind < (*sp).charcnt {
        if strcmp(abbrev, abbrs.offset(abbrind as isize)) == 0 {
            break;
        }
        while *abbrs.offset(abbrind as isize) != b'\0' as c_char {
            abbrind += 1;
        }
        abbrind += 1;
    }
    if abbrind >= (*sp).charcnt {
        return false; /* definitely not there */
    }

    /*
     * Scan the ttinfo array to find uses of the abbreviation.
     */
    let mut i: c_int = 0;
    while i < (*sp).typecnt {
        let ttisp: *const ttinfo = &raw const (*sp).ttis[i as usize];

        if (*ttisp).tt_desigidx == abbrind {
            if !result {
                /* First usage */
                *isfixed = true; /* for the moment */
                *gmtoff = (*ttisp).tt_utoff as c_long;
                *isdst = (*ttisp).tt_isdst as c_int;
                result = true;
            } else {
                /* Second or later usage, does it match? */
                if *gmtoff != (*ttisp).tt_utoff as c_long || *isdst != (*ttisp).tt_isdst as c_int {
                    *isfixed = false;
                    break; /* no point in looking further */
                }
            }
        }
        i += 1;
    }

    return result;
}

/*
 * Iteratively fetch all the abbreviations used in the given time zone.
 *
 * *indx is a state counter that the caller must initialize to zero
 * before the first call, and not touch between calls.
 *
 * Returns the next known abbreviation, or NULL if there are no more.
 *
 * Note: the caller typically applies pg_interpret_timezone_abbrev()
 * to each result.  While that nominally results in O(N^2) time spent
 * searching the sp->chars[] array, we don't expect any zone to have
 * enough abbreviations to make that meaningful.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_next_timezone_abbrev(
    indx: *mut c_int,
    tz: *const pg_sys::pg_tz,
) -> *const c_char {
    let tz: *const pg_tz = tz.cast::<pg_tz>();
    let result: *const c_char;
    let sp: *const state = &raw const (*tz).state;
    let abbrs: *const c_char;
    let mut abbrind: c_int;

    /* If we're still in range, the result is the current abbrev. */
    abbrs = (&raw const (*sp).chars).cast::<c_char>();
    abbrind = *indx;
    if abbrind < 0 || abbrind >= (*sp).charcnt {
        return null();
    }
    result = abbrs.offset(abbrind as isize);

    /* Advance *indx past this abbrev and its trailing null. */
    while *abbrs.offset(abbrind as isize) != b'\0' as c_char {
        abbrind += 1;
    }
    abbrind += 1;
    *indx = abbrind;

    return result;
}

/*
 * If the given timezone uses only one GMT offset, store that offset
 * into *gmtoff and return true, else return false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_timezone_offset(
    tz: *const pg_sys::pg_tz,
    gmtoff: *mut c_long,
) -> bool {
    let tz: *const pg_tz = tz.cast::<pg_tz>();

    /*
     * The zone could have more than one ttinfo, if it's historically used
     * more than one abbreviation.  We return true as long as they all have
     * the same gmtoff.
     */
    let sp: *const state;
    let mut i: c_int;

    sp = &raw const (*tz).state;
    i = 1;
    while i < (*sp).typecnt {
        if (*sp).ttis[i as usize].tt_utoff != (*sp).ttis[0].tt_utoff {
            return false;
        }
        i += 1;
    }
    *gmtoff = (*sp).ttis[0].tt_utoff as c_long;
    return true;
}

/*
 * Return the name of the current timezone
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_timezone_name(tz: *mut pg_sys::pg_tz) -> *const c_char {
    let tz: *mut pg_tz = tz.cast::<pg_tz>();

    if !tz.is_null() {
        return (&raw const (*tz).TZname).cast::<c_char>();
    }
    return null();
}

/*
 * Check whether timezone is acceptable.
 *
 * What we are doing here is checking for leap-second-aware timekeeping.
 * We need to reject such TZ settings because they'll wreak havoc with our
 * date/time arithmetic.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_tz_acceptable(tz: *mut pg_sys::pg_tz) -> bool {
    let tt: *mut pg_tm;
    let time2000: pg_time_t;

    /*
     * To detect leap-second timekeeping, run pg_localtime for what should be
     * GMT midnight, 2000-01-01.  Insist that the tm_sec value be zero; any
     * other result has to be due to leap seconds.
     */
    time2000 = ((POSTGRES_EPOCH_JDATE - UNIX_EPOCH_JDATE) * SECS_PER_DAY) as pg_time_t;
    tt = pg_localtime(&raw const time2000, tz);
    if tt.is_null() || (*tt).tm_sec != 0 {
        return false;
    }

    return true;
}

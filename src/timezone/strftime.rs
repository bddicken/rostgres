/* Convert a broken-down timestamp to a string.  */

/*
 * Copyright 1989 The Regents of the University of California.
 * All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *	  notice, this list of conditions and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *	  notice, this list of conditions and the following disclaimer in the
 *	  documentation and/or other materials provided with the distribution.
 * 3. Neither the name of the University nor the names of its contributors
 *	  may be used to endorse or promote products derived from this software
 *	  without specific prior written permission.
 *
 * THIS SOFTWARE IS PROVIDED BY THE REGENTS AND CONTRIBUTORS "AS IS" AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED.  IN NO EVENT SHALL THE REGENTS OR CONTRIBUTORS BE LIABLE
 * FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */

/*
 * Based on the UCB version with the copyright notice appearing above.
 *
 * This is ANSIish only when "multibyte character == plain character".
 *
 * IDENTIFICATION
 *	  src/timezone/strftime.rs
 *
 * Ported from strftime.c.
 *
 * Port notes.
 *
 * The constants and macros of private.h come from pg_sys::pgtz (the header
 * is bound with pgtz.h; see src/pg_sys/tz_wrapper.h), so `isleap_sum` is
 * private.h's twin, not datatype/timestamp.h's.  `enum warn` is a
 * `c_uint` with one constant per enumerator, as bindgen gives a C enum, so
 * that `warn2 > *warnp` compares as the C does.  The `goto label` of the
 * %E and %O modifiers, back to the `switch`, is a labelled loop around the
 * `match` (RULES.md, section 8); the C's `continue` inside the `switch`
 * continues the outer `for`, which is a `while` here with its step,
 * `++format`, repeated before every `continue 'fmt`.  The KITCHEN_SINK
 * case, under an #ifdef that nothing defines, is under the cfg of the same
 * name.  Arithmetic on a field of the struct pg_tm wraps, as the C's
 * `int` arithmetic does under -fwrapv: callers pass whatever the caller's
 * struct holds.
 */

use core::ffi::{c_char, c_int, c_long, c_uint};
use core::mem::{offset_of, size_of};

use pg_sys::libc::{ERANGE, errno};
use pg_sys::pgtz::{
    DAYSPERLYEAR, DAYSPERNYEAR, DAYSPERWEEK, HOURSPERDAY, INT_STRLEN_MAXIMUM, MINSPERHOUR,
    MONSPERYEAR, SECSPERMIN, TM_YEAR_BASE, isleap_sum,
};
use pg_sys::*;

pg_check_decl!(pg_strftime(_, _, _, _));

#[repr(C)]
struct lc_time_T {
    mon: [*const c_char; MONSPERYEAR as usize],
    month: [*const c_char; MONSPERYEAR as usize],
    wday: [*const c_char; DAYSPERWEEK as usize],
    weekday: [*const c_char; DAYSPERWEEK as usize],
    X_fmt: *const c_char,
    x_fmt: *const c_char,
    c_fmt: *const c_char,
    am: *const c_char,
    pm: *const c_char,
    date_fmt: *const c_char,
}

/* layout of the C's struct (64-bit): 44 pointers */
const _: () = assert!(
    size_of::<lc_time_T>() == 352
        && offset_of!(lc_time_T, month) == 96
        && offset_of!(lc_time_T, wday) == 192
        && offset_of!(lc_time_T, weekday) == 248
        && offset_of!(lc_time_T, X_fmt) == 304
        && offset_of!(lc_time_T, date_fmt) == 344
);

/* the table is read-only; its pointers are to string literals */
unsafe impl Sync for lc_time_T {}

/* #define Locale	(&C_time_locale) */
#[inline(always)]
fn Locale() -> *const lc_time_T {
    &raw const C_time_locale
}

static C_time_locale: lc_time_T = lc_time_T {
    mon: [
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
    ],
    month: [
        c"January".as_ptr(),
        c"February".as_ptr(),
        c"March".as_ptr(),
        c"April".as_ptr(),
        c"May".as_ptr(),
        c"June".as_ptr(),
        c"July".as_ptr(),
        c"August".as_ptr(),
        c"September".as_ptr(),
        c"October".as_ptr(),
        c"November".as_ptr(),
        c"December".as_ptr(),
    ],
    wday: [
        c"Sun".as_ptr(),
        c"Mon".as_ptr(),
        c"Tue".as_ptr(),
        c"Wed".as_ptr(),
        c"Thu".as_ptr(),
        c"Fri".as_ptr(),
        c"Sat".as_ptr(),
    ],
    weekday: [
        c"Sunday".as_ptr(),
        c"Monday".as_ptr(),
        c"Tuesday".as_ptr(),
        c"Wednesday".as_ptr(),
        c"Thursday".as_ptr(),
        c"Friday".as_ptr(),
        c"Saturday".as_ptr(),
    ],

    /* X_fmt */
    X_fmt: c"%H:%M:%S".as_ptr(),

    /*
     * x_fmt
     *
     * C99 and later require this format. Using just numbers (as here) makes
     * Quakers happier; it's also compatible with SVR4.
     */
    x_fmt: c"%m/%d/%y".as_ptr(),

    /*
     * c_fmt
     *
     * C99 and later require this format. Previously this code used "%D %X",
     * but we now conform to C99. Note that "%a %b %d %H:%M:%S %Y" is used by
     * Solaris 2.3.
     */
    c_fmt: c"%a %b %e %T %Y".as_ptr(),

    /* am */
    am: c"AM".as_ptr(),

    /* pm */
    pm: c"PM".as_ptr(),

    /* date_fmt */
    date_fmt: c"%a %b %e %H:%M:%S %Z %Y".as_ptr(),
};

/* enum warn */
type warn = c_uint;
const IN_NONE: warn = 0;
const IN_SOME: warn = 1;
const IN_THIS: warn = 2;
const IN_ALL: warn = 3;

/*
 * Convert timestamp t to string s, a caller-allocated buffer of size maxsize,
 * using the given format pattern.
 *
 * Unlike standard strftime(), we guarantee to provide a null-terminated
 * result even on failure, so long as maxsize > 0.  If we overrun the buffer,
 * return an empty string rather than risking mis-encoded multibyte output.
 * (Since this module only supports C locale, you might think multibyte
 * characters are impossible --- but the time zone name printed by %Z comes
 * from outside and could contain such.)
 *
 * See also timestamptz_to_str.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strftime(
    s: *mut c_char,
    maxsize: usize,
    format: *const c_char,
    t: *const pg_tm,
) -> usize {
    let p: *mut c_char;
    let saved_errno: c_int = *errno();
    let mut warn: warn = IN_NONE;

    p = _fmt(format, t, s, s.wrapping_add(maxsize), &raw mut warn);
    if p.is_null() {
        *errno() = EOVERFLOW;
        if maxsize > 0 {
            *s = 0;
        }
        return 0;
    }
    if p == s.wrapping_add(maxsize) {
        *errno() = ERANGE;
        if maxsize > 0 {
            *s = 0;
        }
        return 0;
    }
    *p = 0;
    *errno() = saved_errno;
    p.offset_from(s) as usize
}

unsafe fn _fmt(
    mut format: *const c_char,
    t: *const pg_tm,
    mut pt: *mut c_char,
    ptlim: *const c_char,
    warnp: *mut warn,
) -> *mut c_char {
    'fmt: while *format != 0 {
        if *format == b'%' as c_char {
            'label: loop {
                format = format.add(1);
                match *format as u8 {
                    b'\0' => {
                        format = format.sub(1);
                    }
                    b'A' => {
                        pt = _add(
                            if (*t).tm_wday < 0 || (*t).tm_wday >= DAYSPERWEEK {
                                c"?".as_ptr()
                            } else {
                                (*Locale()).weekday[(*t).tm_wday as usize]
                            },
                            pt,
                            ptlim,
                        );
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'a' => {
                        pt = _add(
                            if (*t).tm_wday < 0 || (*t).tm_wday >= DAYSPERWEEK {
                                c"?".as_ptr()
                            } else {
                                (*Locale()).wday[(*t).tm_wday as usize]
                            },
                            pt,
                            ptlim,
                        );
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'B' => {
                        pt = _add(
                            if (*t).tm_mon < 0 || (*t).tm_mon >= MONSPERYEAR {
                                c"?".as_ptr()
                            } else {
                                (*Locale()).month[(*t).tm_mon as usize]
                            },
                            pt,
                            ptlim,
                        );
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'b' | b'h' => {
                        pt = _add(
                            if (*t).tm_mon < 0 || (*t).tm_mon >= MONSPERYEAR {
                                c"?".as_ptr()
                            } else {
                                (*Locale()).mon[(*t).tm_mon as usize]
                            },
                            pt,
                            ptlim,
                        );
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'C' => {
                        /*
                         * %C used to do a... _fmt("%a %b %e %X %Y", t);
                         * ...whereas now POSIX 1003.2 calls for something
                         * completely different. (ado, 1993-05-24)
                         */
                        pt = _yconv((*t).tm_year, TM_YEAR_BASE, true, false, pt, ptlim);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'c' => {
                        {
                            let mut warn2: warn = IN_SOME;

                            pt = _fmt((*Locale()).c_fmt, t, pt, ptlim, &raw mut warn2);
                            if warn2 == IN_ALL {
                                warn2 = IN_THIS;
                            }
                            if warn2 > *warnp {
                                *warnp = warn2;
                            }
                        }
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'D' => {
                        pt = _fmt(c"%m/%d/%y".as_ptr(), t, pt, ptlim, warnp);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'd' => {
                        pt = _conv((*t).tm_mday, c"%02d".as_ptr(), pt, ptlim);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'E' | b'O' => {
                        /*
                         * Locale modifiers of C99 and later. The sequences %Ec
                         * %EC %Ex %EX %Ey %EY %Od %oe %OH %OI %Om %OM %OS %Ou %OU
                         * %OV %Ow %OW %Oy are supposed to provide alternative
                         * representations.
                         */
                        /* goto label; */
                        continue 'label;
                    }
                    b'e' => {
                        pt = _conv((*t).tm_mday, c"%2d".as_ptr(), pt, ptlim);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'F' => {
                        pt = _fmt(c"%Y-%m-%d".as_ptr(), t, pt, ptlim, warnp);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'H' => {
                        pt = _conv((*t).tm_hour, c"%02d".as_ptr(), pt, ptlim);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'I' => {
                        pt = _conv(
                            if ((*t).tm_hour % 12) != 0 {
                                (*t).tm_hour % 12
                            } else {
                                12
                            },
                            c"%02d".as_ptr(),
                            pt,
                            ptlim,
                        );
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'j' => {
                        pt = _conv((*t).tm_yday.wrapping_add(1), c"%03d".as_ptr(), pt, ptlim);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'k' => {
                        /*
                         * This used to be... _conv(t->tm_hour % 12 ? t->tm_hour %
                         * 12 : 12, 2, ' '); ...and has been changed to the below
                         * to match SunOS 4.1.1 and Arnold Robbins' strftime
                         * version 3.0. That is, "%k" and "%l" have been swapped.
                         * (ado, 1993-05-24)
                         */
                        pt = _conv((*t).tm_hour, c"%2d".as_ptr(), pt, ptlim);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    #[cfg(KITCHEN_SINK)]
                    b'K' => {
                        /*
                         * After all this time, still unclaimed!
                         */
                        pt = _add(c"kitchen sink".as_ptr(), pt, ptlim);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    /* defined KITCHEN_SINK */
                    b'l' => {
                        /*
                         * This used to be... _conv(t->tm_hour, 2, ' '); ...and
                         * has been changed to the below to match SunOS 4.1.1 and
                         * Arnold Robbin's strftime version 3.0. That is, "%k" and
                         * "%l" have been swapped. (ado, 1993-05-24)
                         */
                        pt = _conv(
                            if ((*t).tm_hour % 12) != 0 {
                                (*t).tm_hour % 12
                            } else {
                                12
                            },
                            c"%2d".as_ptr(),
                            pt,
                            ptlim,
                        );
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'M' => {
                        pt = _conv((*t).tm_min, c"%02d".as_ptr(), pt, ptlim);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'm' => {
                        pt = _conv((*t).tm_mon.wrapping_add(1), c"%02d".as_ptr(), pt, ptlim);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'n' => {
                        pt = _add(c"\n".as_ptr(), pt, ptlim);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'p' => {
                        pt = _add(
                            if (*t).tm_hour >= (HOURSPERDAY / 2) {
                                (*Locale()).pm
                            } else {
                                (*Locale()).am
                            },
                            pt,
                            ptlim,
                        );
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'R' => {
                        pt = _fmt(c"%H:%M".as_ptr(), t, pt, ptlim, warnp);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'r' => {
                        pt = _fmt(c"%I:%M:%S %p".as_ptr(), t, pt, ptlim, warnp);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'S' => {
                        pt = _conv((*t).tm_sec, c"%02d".as_ptr(), pt, ptlim);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'T' => {
                        pt = _fmt(c"%H:%M:%S".as_ptr(), t, pt, ptlim, warnp);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b't' => {
                        pt = _add(c"\t".as_ptr(), pt, ptlim);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'U' => {
                        pt = _conv(
                            (*t).tm_yday
                                .wrapping_add(DAYSPERWEEK)
                                .wrapping_sub((*t).tm_wday)
                                / DAYSPERWEEK,
                            c"%02d".as_ptr(),
                            pt,
                            ptlim,
                        );
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'u' => {
                        /*
                         * From Arnold Robbins' strftime version 3.0: "ISO 8601:
                         * Weekday as a decimal number [1 (Monday) - 7]" (ado,
                         * 1993-05-24)
                         */
                        pt = _conv(
                            if (*t).tm_wday == 0 {
                                DAYSPERWEEK
                            } else {
                                (*t).tm_wday
                            },
                            c"%d".as_ptr(),
                            pt,
                            ptlim,
                        );
                        format = format.add(1);
                        continue 'fmt;
                    }
                    /* ISO 8601 week number */
                    /* ISO 8601 year (four digits) */
                    /* ISO 8601 year (two digits) */
                    b'V' | b'G' | b'g' => {
                        /*
                         * From Arnold Robbins' strftime version 3.0: "the week number of the
                         * year (the first Monday as the first day of week 1) as a decimal number
                         * (01-53)."
                         * (ado, 1993-05-24)
                         *
                         * From <https://www.cl.cam.ac.uk/~mgk25/iso-time.html> by Markus Kuhn:
                         * "Week 01 of a year is per definition the first week which has the
                         * Thursday in this year, which is equivalent to the week which contains
                         * the fourth day of January. In other words, the first week of a new year
                         * is the week which has the majority of its days in the new year. Week 01
                         * might also contain days from the previous year and the week before week
                         * 01 of a year is the last week (52 or 53) of the previous year even if
                         * it contains days from the new year. A week starts with Monday (day 1)
                         * and ends with Sunday (day 7). For example, the first week of the year
                         * 1997 lasts from 1996-12-30 to 1997-01-05..."
                         * (ado, 1996-01-02)
                         */
                        {
                            let year: c_int;
                            let mut base: c_int;
                            let mut yday: c_int;
                            let wday: c_int;
                            let w: c_int;

                            year = (*t).tm_year;
                            base = TM_YEAR_BASE;
                            yday = (*t).tm_yday;
                            wday = (*t).tm_wday;
                            loop {
                                let len: c_int;
                                let bot: c_int;
                                let mut top: c_int;

                                len = if isleap_sum(year, base) != 0 {
                                    DAYSPERLYEAR
                                } else {
                                    DAYSPERNYEAR
                                };

                                /*
                                 * What yday (-3 ... 3) does the ISO year begin
                                 * on?
                                 */
                                bot = (yday.wrapping_add(11).wrapping_sub(wday) % DAYSPERWEEK) - 3;

                                /*
                                 * What yday does the NEXT ISO year begin on?
                                 */
                                top = bot - (len % DAYSPERWEEK);
                                if top < -3 {
                                    top += DAYSPERWEEK;
                                }
                                top += len;
                                if yday >= top {
                                    base = base.wrapping_add(1);
                                    w = 1;
                                    break;
                                }
                                if yday >= bot {
                                    w = 1 + (yday.wrapping_sub(bot) / DAYSPERWEEK);
                                    break;
                                }
                                base = base.wrapping_sub(1);
                                yday = yday.wrapping_add(if isleap_sum(year, base) != 0 {
                                    DAYSPERLYEAR
                                } else {
                                    DAYSPERNYEAR
                                });
                            }
                            if *format == b'V' as c_char {
                                pt = _conv(w, c"%02d".as_ptr(), pt, ptlim);
                            } else if *format == b'g' as c_char {
                                *warnp = IN_ALL;
                                pt = _yconv(year, base, false, true, pt, ptlim);
                            } else {
                                pt = _yconv(year, base, true, true, pt, ptlim);
                            }
                        }
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'v' => {
                        /*
                         * From Arnold Robbins' strftime version 3.0: "date as
                         * dd-bbb-YYYY" (ado, 1993-05-24)
                         */
                        pt = _fmt(c"%e-%b-%Y".as_ptr(), t, pt, ptlim, warnp);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'W' => {
                        pt = _conv(
                            (*t).tm_yday.wrapping_add(DAYSPERWEEK).wrapping_sub(
                                if (*t).tm_wday != 0 {
                                    (*t).tm_wday.wrapping_sub(1)
                                } else {
                                    DAYSPERWEEK - 1
                                },
                            ) / DAYSPERWEEK,
                            c"%02d".as_ptr(),
                            pt,
                            ptlim,
                        );
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'w' => {
                        pt = _conv((*t).tm_wday, c"%d".as_ptr(), pt, ptlim);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'X' => {
                        pt = _fmt((*Locale()).X_fmt, t, pt, ptlim, warnp);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'x' => {
                        {
                            let mut warn2: warn = IN_SOME;

                            pt = _fmt((*Locale()).x_fmt, t, pt, ptlim, &raw mut warn2);
                            if warn2 == IN_ALL {
                                warn2 = IN_THIS;
                            }
                            if warn2 > *warnp {
                                *warnp = warn2;
                            }
                        }
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'y' => {
                        *warnp = IN_ALL;
                        pt = _yconv((*t).tm_year, TM_YEAR_BASE, false, true, pt, ptlim);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'Y' => {
                        pt = _yconv((*t).tm_year, TM_YEAR_BASE, true, true, pt, ptlim);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'Z' => {
                        if !(*t).tm_zone.is_null() {
                            pt = _add((*t).tm_zone, pt, ptlim);
                        }

                        /*
                         * C99 and later say that %Z must be replaced by the empty
                         * string if the time zone abbreviation is not
                         * determinable.
                         */
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'z' => {
                        {
                            let mut diff: c_long;
                            let sign: *const c_char;
                            let mut negative: bool;

                            if (*t).tm_isdst < 0 {
                                format = format.add(1);
                                continue 'fmt;
                            }
                            diff = (*t).tm_gmtoff;
                            negative = diff < 0;
                            if diff == 0 {
                                if !(*t).tm_zone.is_null() {
                                    negative = *(*t).tm_zone.offset(0) == b'-' as c_char;
                                }
                            }
                            if negative {
                                sign = c"-".as_ptr();
                                diff = diff.wrapping_neg();
                            } else {
                                sign = c"+".as_ptr();
                            }
                            pt = _add(sign, pt, ptlim);
                            diff /= SECSPERMIN as c_long;
                            diff = (diff / MINSPERHOUR as c_long)
                                .wrapping_mul(100)
                                .wrapping_add(diff % MINSPERHOUR as c_long);
                            pt = _conv(diff as c_int, c"%04d".as_ptr(), pt, ptlim);
                        }
                        format = format.add(1);
                        continue 'fmt;
                    }
                    b'+' => {
                        pt = _fmt((*Locale()).date_fmt, t, pt, ptlim, warnp);
                        format = format.add(1);
                        continue 'fmt;
                    }
                    /*
                     * X311J/88-090 (4.12.3.5): if conversion char is
                     * undefined, behavior is undefined. Print out the
                     * character itself as printf(3) also does.
                     */
                    /* case '%': falls through to default */
                    _ => {}
                }
                break 'label;
            }
        }
        if core::ptr::eq(pt, ptlim) {
            break;
        }
        *pt = *format;
        pt = pt.add(1);
        format = format.add(1);
    }
    pt
}

unsafe fn _conv(
    n: c_int,
    format: *const c_char,
    pt: *mut c_char,
    ptlim: *const c_char,
) -> *mut c_char {
    let mut buf: [c_char; INT_STRLEN_MAXIMUM::<c_int>() + 1] =
        [0; INT_STRLEN_MAXIMUM::<c_int>() + 1];

    /*
     * sprintf(buf, format, n): the format is a variable, so the C function
     * is called directly.  The formats that reach here are "%02d", "%2d",
     * "%03d", "%d" and "%04d", each taking the one int passed.
     */
    pg_sprintf(buf.as_mut_ptr(), format, n);
    _add(buf.as_ptr(), pt, ptlim)
}

unsafe fn _add(mut str: *const c_char, mut pt: *mut c_char, ptlim: *const c_char) -> *mut c_char {
    while (pt as *const c_char) < ptlim && {
        *pt = *str;
        str = str.add(1);
        *pt != 0
    } {
        pt = pt.add(1);
    }
    pt
}

/*
 * POSIX and the C Standard are unclear or inconsistent about
 * what %C and %y do if the year is negative or exceeds 9999.
 * Use the convention that %C concatenated with %y yields the
 * same output as %Y, and that %Y contains at least 4 bytes,
 * with more only if necessary.
 */

unsafe fn _yconv(
    a: c_int,
    b: c_int,
    convert_top: bool,
    convert_yy: bool,
    mut pt: *mut c_char,
    ptlim: *const c_char,
) -> *mut c_char {
    let mut lead: c_int;
    let mut trail: c_int;

    /* #define DIVISOR	100 */
    trail = a % DIVISOR + b % DIVISOR;
    lead = a / DIVISOR + b / DIVISOR + trail / DIVISOR;
    trail %= DIVISOR;
    if trail < 0 && lead > 0 {
        trail += DIVISOR;
        lead -= 1;
    } else if lead < 0 && trail > 0 {
        trail -= DIVISOR;
        lead += 1;
    }
    if convert_top {
        if lead == 0 && trail < 0 {
            pt = _add(c"-0".as_ptr(), pt, ptlim);
        } else {
            pt = _conv(lead, c"%02d".as_ptr(), pt, ptlim);
        }
    }
    if convert_yy {
        pt = _conv(
            if trail < 0 { -trail } else { trail },
            c"%02d".as_ptr(),
            pt,
            ptlim,
        );
    }
    pt
}

/* #define DIVISOR	100, local to _yconv in the C, which never #undefs it */
const DIVISOR: c_int = 100;

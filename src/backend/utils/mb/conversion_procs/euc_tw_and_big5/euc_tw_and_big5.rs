/*-------------------------------------------------------------------------
 *
 *	  EUC_TW and BIG5
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/mb/conversion_procs/euc_tw_and_big5/euc_tw_and_big5.rs
 *
 * Ported from euc_tw_and_big5.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_ushort};

use pg_sys::*;

PG_MODULE_MAGIC_EXT!(
    .name = c"euc_tw_and_big5",
    .version = PG_VERSION
);

PG_FUNCTION_INFO_V1!(euc_tw_to_big5);
PG_FUNCTION_INFO_V1!(big5_to_euc_tw);

/* ----------
 * conv_proc(
 *		INTEGER,	-- source encoding id
 *		INTEGER,	-- destination encoding id
 *		CSTRING,	-- source string (null terminated C string)
 *		CSTRING,	-- destination string (null terminated C string)
 *		INTEGER,	-- source string length
 *		BOOL		-- if true, don't throw an error if conversion fails
 * ) returns INTEGER;
 *
 * Returns the number of bytes successfully converted.
 * ----------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn euc_tw_to_big5(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_EUC_TW as c_int, PG_BIG5 as c_int);

    converted = euc_tw2big5(src, dest, len, noError);

    return Int32GetDatum(converted);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn big5_to_euc_tw(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_BIG5 as c_int, PG_EUC_TW as c_int);

    converted = big52euc_tw(src, dest, len, noError);

    return Int32GetDatum(converted);
}

/*
 * The two functions below compute in int, on bytes of the input and on
 * unsigned shorts, so no operation can overflow; each int stored in an
 * unsigned char or unsigned short is converted, as the C assignment does.
 */

unsafe fn euc_tw2big5(
    mut euc: *const c_uchar,
    mut p: *mut c_uchar,
    mut len: c_int,
    noError: bool,
) -> c_int {
    let start: *const c_uchar = euc;
    let mut c1: c_uchar;
    let mut big5buf: c_ushort;
    let mut cnsBuf: c_ushort;
    let mut lc: c_uchar;
    let mut l: c_int;

    while len > 0 {
        c1 = *euc;
        if IS_HIGHBIT_SET(c1 as c_char) != 0 {
            /* Verify and decode the next EUC_TW input character */
            l = pg_encoding_verifymbchar(PG_EUC_TW as c_int, euc as *const c_char, len);
            if l < 0 {
                if noError {
                    break;
                }
                report_invalid_encoding(PG_EUC_TW as c_int, euc as *const c_char, len);
            }
            if c1 as c_int == SS2 {
                c1 = *euc.add(1); /* plane No. */
                if c1 == 0xa1 {
                    lc = LC_CNS11643_1 as c_uchar;
                } else if c1 == 0xa2 {
                    lc = LC_CNS11643_2 as c_uchar;
                } else {
                    lc = (c1 as c_int - 0xa3 + LC_CNS11643_3) as c_uchar;
                }
                cnsBuf = ((*euc.add(2) as c_int) << 8 | *euc.add(3) as c_int) as c_ushort;
            } else {
                /* CNS11643-1 */
                lc = LC_CNS11643_1 as c_uchar;
                cnsBuf = ((c1 as c_int) << 8 | *euc.add(1) as c_int) as c_ushort;
            }

            /* Write it out in Big5 */
            big5buf = CNStoBIG5(cnsBuf, lc);
            if big5buf == 0 {
                if noError {
                    break;
                }
                report_untranslatable_char(
                    PG_EUC_TW as c_int,
                    PG_BIG5 as c_int,
                    euc as *const c_char,
                    len,
                );
            }
            *p = ((big5buf as c_int >> 8) & 0x00ff) as c_uchar;
            p = p.add(1);
            *p = (big5buf as c_int & 0x00ff) as c_uchar;
            p = p.add(1);

            euc = euc.offset(l as isize);
            len -= l;
        } else {
            /* should be ASCII */
            if c1 == 0 {
                if noError {
                    break;
                }
                report_invalid_encoding(PG_EUC_TW as c_int, euc as *const c_char, len);
            }
            *p = c1;
            p = p.add(1);
            euc = euc.add(1);
            len -= 1;
        }
    }
    *p = b'\0';

    /* the ptrdiff_t is converted to int on return */
    euc.offset_from(start) as c_int
}

/*
 * Big5 ---> EUC_TW
 */
unsafe fn big52euc_tw(
    mut big5: *const c_uchar,
    mut p: *mut c_uchar,
    mut len: c_int,
    noError: bool,
) -> c_int {
    let start: *const c_uchar = big5;
    let mut c1: c_ushort;
    let mut big5buf: c_ushort;
    let mut cnsBuf: c_ushort;
    let mut lc: c_uchar = 0; /* uninitialized in the C; BIG5toCNS() sets it */
    let mut l: c_int;

    while len > 0 {
        /* Verify and decode the next Big5 input character */
        c1 = *big5 as c_ushort;
        if IS_HIGHBIT_SET(c1 as c_char) != 0 {
            l = pg_encoding_verifymbchar(PG_BIG5 as c_int, big5 as *const c_char, len);
            if l < 0 {
                if noError {
                    break;
                }
                report_invalid_encoding(PG_BIG5 as c_int, big5 as *const c_char, len);
            }
            big5buf = ((c1 as c_int) << 8 | *big5.add(1) as c_int) as c_ushort;
            cnsBuf = BIG5toCNS(big5buf, &raw mut lc);

            if lc as c_int == LC_CNS11643_1 {
                *p = ((cnsBuf as c_int >> 8) & 0x00ff) as c_uchar;
                p = p.add(1);
                *p = (cnsBuf as c_int & 0x00ff) as c_uchar;
                p = p.add(1);
            } else if lc as c_int == LC_CNS11643_2 {
                *p = SS2 as c_uchar;
                p = p.add(1);
                *p = 0xa2;
                p = p.add(1);
                *p = ((cnsBuf as c_int >> 8) & 0x00ff) as c_uchar;
                p = p.add(1);
                *p = (cnsBuf as c_int & 0x00ff) as c_uchar;
                p = p.add(1);
            } else if lc as c_int >= LC_CNS11643_3 && lc as c_int <= LC_CNS11643_7 {
                *p = SS2 as c_uchar;
                p = p.add(1);
                *p = (lc as c_int - LC_CNS11643_3 + 0xa3) as c_uchar;
                p = p.add(1);
                *p = ((cnsBuf as c_int >> 8) & 0x00ff) as c_uchar;
                p = p.add(1);
                *p = (cnsBuf as c_int & 0x00ff) as c_uchar;
                p = p.add(1);
            } else {
                if noError {
                    break;
                }
                report_untranslatable_char(
                    PG_BIG5 as c_int,
                    PG_EUC_TW as c_int,
                    big5 as *const c_char,
                    len,
                );
            }

            big5 = big5.offset(l as isize);
            len -= l;
        } else {
            /* ASCII */
            if c1 == 0 {
                if noError {
                    break;
                }
                report_invalid_encoding(PG_BIG5 as c_int, big5 as *const c_char, len);
            }
            *p = c1 as c_uchar;
            p = p.add(1);
            big5 = big5.add(1);
            len -= 1;
            continue;
        }
    }
    *p = b'\0';

    /* the ptrdiff_t is converted to int on return */
    big5.offset_from(start) as c_int
}

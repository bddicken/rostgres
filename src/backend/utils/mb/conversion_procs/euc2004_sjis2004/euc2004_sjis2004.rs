/*-------------------------------------------------------------------------
 *
 *	  EUC_JIS_2004, SHIFT_JIS_2004
 *
 * Copyright (c) 2007-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/mb/conversion_procs/euc2004_sjis2004/euc2004_sjis2004.rs
 *
 * Ported from euc2004_sjis2004.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar};

use pg_sys::*;

PG_MODULE_MAGIC_EXT!(
    .name = c"euc2004_sjis2004",
    .version = PG_VERSION
);

PG_FUNCTION_INFO_V1!(euc_jis_2004_to_shift_jis_2004);
PG_FUNCTION_INFO_V1!(shift_jis_2004_to_euc_jis_2004);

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
pub unsafe extern "C" fn euc_jis_2004_to_shift_jis_2004(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_EUC_JIS_2004 as c_int, PG_SHIFT_JIS_2004 as c_int);

    converted = euc_jis_20042shift_jis_2004(src, dest, len, noError);

    return Int32GetDatum(converted);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn shift_jis_2004_to_euc_jis_2004(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_SHIFT_JIS_2004 as c_int, PG_EUC_JIS_2004 as c_int);

    converted = shift_jis_20042euc_jis_2004(src, dest, len, noError);

    return Int32GetDatum(converted);
}

/*
 * The functions below compute in int, on bytes of the input, so no
 * operation can overflow; each int stored through p is converted to
 * unsigned char, as the C assignment does.
 */

/*
 * EUC_JIS_2004 -> SHIFT_JIS_2004
 */
unsafe fn euc_jis_20042shift_jis_2004(
    mut euc: *const c_uchar,
    mut p: *mut c_uchar,
    mut len: c_int,
    noError: bool,
) -> c_int {
    let start: *const c_uchar = euc;
    let mut c1: c_int;
    let mut ku: c_int;
    let mut ten: c_int;
    let mut l: c_int;

    while len > 0 {
        c1 = *euc as c_int;
        if IS_HIGHBIT_SET(c1 as c_char) == 0 {
            /* ASCII */
            if c1 == 0 {
                if noError {
                    break;
                }
                report_invalid_encoding(PG_EUC_JIS_2004 as c_int, euc as *const c_char, len);
            }
            *p = c1 as c_uchar;
            p = p.add(1);
            euc = euc.add(1);
            len -= 1;
            continue;
        }

        l = pg_encoding_verifymbchar(PG_EUC_JIS_2004 as c_int, euc as *const c_char, len);

        if l < 0 {
            if noError {
                break;
            }
            report_invalid_encoding(PG_EUC_JIS_2004 as c_int, euc as *const c_char, len);
        }

        if c1 == SS2 && l == 2 {
            /* JIS X 0201 kana? */
            *p = *euc.add(1);
            p = p.add(1);
        } else if c1 == SS3 && l == 3 {
            /* JIS X 0213 plane 2? */
            ku = *euc.add(1) as c_int - 0xa0;
            ten = *euc.add(2) as c_int - 0xa0;

            /* the C's switch; its "break" leaves the switch, not the loop */
            'switch: {
                match ku {
                    1 | 3 | 4 | 5 | 8 | 12 | 13 | 14 | 15 => {
                        *p = (((ku + 0x1df) >> 1) - (ku >> 3) * 3) as c_uchar;
                        p = p.add(1);
                    }
                    _ => {
                        if ku >= 78 && ku <= 94 {
                            *p = ((ku + 0x19b) >> 1) as c_uchar;
                            p = p.add(1);
                        } else {
                            if noError {
                                break 'switch;
                            }
                            report_invalid_encoding(
                                PG_EUC_JIS_2004 as c_int,
                                euc as *const c_char,
                                len,
                            );
                        }
                    }
                }
            }

            if ku % 2 != 0 {
                if ten >= 1 && ten <= 63 {
                    *p = (ten + 0x3f) as c_uchar;
                    p = p.add(1);
                } else if ten >= 64 && ten <= 94 {
                    *p = (ten + 0x40) as c_uchar;
                    p = p.add(1);
                } else {
                    if noError {
                        break;
                    }
                    report_invalid_encoding(PG_EUC_JIS_2004 as c_int, euc as *const c_char, len);
                }
            } else {
                *p = (ten + 0x9e) as c_uchar;
                p = p.add(1);
            }
        } else if l == 2 {
            /* JIS X 0213 plane 1? */
            ku = c1 - 0xa0;
            ten = *euc.add(1) as c_int - 0xa0;

            if ku >= 1 && ku <= 62 {
                *p = ((ku + 0x101) >> 1) as c_uchar;
                p = p.add(1);
            } else if ku >= 63 && ku <= 94 {
                *p = ((ku + 0x181) >> 1) as c_uchar;
                p = p.add(1);
            } else {
                if noError {
                    break;
                }
                report_invalid_encoding(PG_EUC_JIS_2004 as c_int, euc as *const c_char, len);
            }

            if ku % 2 != 0 {
                if ten >= 1 && ten <= 63 {
                    *p = (ten + 0x3f) as c_uchar;
                    p = p.add(1);
                } else if ten >= 64 && ten <= 94 {
                    *p = (ten + 0x40) as c_uchar;
                    p = p.add(1);
                } else {
                    if noError {
                        break;
                    }
                    report_invalid_encoding(PG_EUC_JIS_2004 as c_int, euc as *const c_char, len);
                }
            } else {
                *p = (ten + 0x9e) as c_uchar;
                p = p.add(1);
            }
        } else {
            if noError {
                break;
            }
            report_invalid_encoding(PG_EUC_JIS_2004 as c_int, euc as *const c_char, len);
        }

        euc = euc.offset(l as isize);
        len -= l;
    }
    *p = b'\0';

    /* the ptrdiff_t is converted to int on return */
    euc.offset_from(start) as c_int
}

/*
 * returns SHIFT_JIS_2004 "ku" code indicated by second byte
 * *ku = 0: "ku" = even
 * *ku = 1: "ku" = odd
 */
unsafe fn get_ten(b: c_int, ku: *mut c_int) -> c_int {
    let ten: c_int;

    if b >= 0x40 && b <= 0x7e {
        ten = b - 0x3f;
        *ku = 1;
    } else if b >= 0x80 && b <= 0x9e {
        ten = b - 0x40;
        *ku = 1;
    } else if b >= 0x9f && b <= 0xfc {
        ten = b - 0x9e;
        *ku = 0;
    } else {
        ten = -1; /* error */
        *ku = 0; /* keep compiler quiet */
    }
    ten
}

/*
 * SHIFT_JIS_2004 ---> EUC_JIS_2004
 */

unsafe fn shift_jis_20042euc_jis_2004(
    mut sjis: *const c_uchar,
    mut p: *mut c_uchar,
    mut len: c_int,
    noError: bool,
) -> c_int {
    let start: *const c_uchar = sjis;
    let mut c1: c_int;
    let mut ku: c_int;
    let mut ten: c_int;
    let mut kubun: c_int = 0; /* uninitialized in the C; get_ten() sets it */
    let mut plane: c_int;
    let mut l: c_int;

    while len > 0 {
        c1 = *sjis as c_int;

        if IS_HIGHBIT_SET(c1 as c_char) == 0 {
            /* ASCII */
            if c1 == 0 {
                if noError {
                    break;
                }
                report_invalid_encoding(PG_SHIFT_JIS_2004 as c_int, sjis as *const c_char, len);
            }
            *p = c1 as c_uchar;
            p = p.add(1);
            sjis = sjis.add(1);
            len -= 1;
            continue;
        }

        l = pg_encoding_verifymbchar(PG_SHIFT_JIS_2004 as c_int, sjis as *const c_char, len);

        if l < 0 || l > len {
            if noError {
                break;
            }
            report_invalid_encoding(PG_SHIFT_JIS_2004 as c_int, sjis as *const c_char, len);
        }

        if c1 >= 0xa1 && c1 <= 0xdf && l == 1 {
            /* JIS X0201 (1 byte kana) */
            *p = SS2 as c_uchar;
            p = p.add(1);
            *p = c1 as c_uchar;
            p = p.add(1);
        } else if l == 2 {
            let c2: c_int = *sjis.add(1) as c_int;

            plane = 1;
            ku = 1;
            ten = 1;

            /*
             * JIS X 0213
             */
            if c1 >= 0x81 && c1 <= 0x9f {
                /* plane 1 1ku-62ku */
                ku = (c1 << 1) - 0x100;
                ten = get_ten(c2, &raw mut kubun);
                if ten < 0 {
                    if noError {
                        break;
                    }
                    report_invalid_encoding(PG_SHIFT_JIS_2004 as c_int, sjis as *const c_char, len);
                }
                ku -= kubun;
            } else if c1 >= 0xe0 && c1 <= 0xef {
                /* plane 1 62ku-94ku */
                ku = (c1 << 1) - 0x180;
                ten = get_ten(c2, &raw mut kubun);
                if ten < 0 {
                    if noError {
                        break;
                    }
                    report_invalid_encoding(PG_SHIFT_JIS_2004 as c_int, sjis as *const c_char, len);
                }
                ku -= kubun;
            } else if c1 >= 0xf0 && c1 <= 0xf3 {
                /* plane 2
                 * 1,3,4,5,8,12,13,14,15 ku */
                plane = 2;
                ten = get_ten(c2, &raw mut kubun);
                if ten < 0 {
                    if noError {
                        break;
                    }
                    report_invalid_encoding(PG_SHIFT_JIS_2004 as c_int, sjis as *const c_char, len);
                }
                match c1 {
                    0xf0 => {
                        ku = if kubun == 0 { 8 } else { 1 };
                    }
                    0xf1 => {
                        ku = if kubun == 0 { 4 } else { 3 };
                    }
                    0xf2 => {
                        ku = if kubun == 0 { 12 } else { 5 };
                    }
                    _ => {
                        ku = if kubun == 0 { 14 } else { 13 };
                    }
                }
            } else if c1 >= 0xf4 && c1 <= 0xfc {
                /* plane 2 78-94ku */
                plane = 2;
                ten = get_ten(c2, &raw mut kubun);
                if ten < 0 {
                    if noError {
                        break;
                    }
                    report_invalid_encoding(PG_SHIFT_JIS_2004 as c_int, sjis as *const c_char, len);
                }
                if c1 == 0xf4 && kubun == 1 {
                    ku = 15;
                } else {
                    ku = (c1 << 1) - 0x19a - kubun;
                }
            } else {
                if noError {
                    break;
                }
                report_invalid_encoding(PG_SHIFT_JIS_2004 as c_int, sjis as *const c_char, len);
            }

            if plane == 2 {
                *p = SS3 as c_uchar;
                p = p.add(1);
            }

            *p = (ku + 0xa0) as c_uchar;
            p = p.add(1);
            *p = (ten + 0xa0) as c_uchar;
            p = p.add(1);
        }
        sjis = sjis.offset(l as isize);
        len -= l;
    }
    *p = b'\0';

    /* the ptrdiff_t is converted to int on return */
    sjis.offset_from(start) as c_int
}

/*
 * BIG5 support functions (CNS 116643-1992 * plane 1 and plane 2).
 * This program is partially copied from lv(Multilingual file viewer)
 * and slightly modified. lv is written and copyrighted by NARITA Tomio
 * (nrt@web.ad.jp).
 *
 * 1999/1/15 Tatsuo Ishii
 *
 * src/backend/utils/mb/conversion_procs/euc_tw_and_big5/big5.rs
 *
 * Ported from big5.c.
 */

/* can be used in either frontend or backend */
/* (the module euc_tw_and_big5 is its only user, in the backend) */

use core::ffi::{c_int, c_uchar, c_uint, c_ushort};
use core::mem::{size_of, size_of_val};

use pg_sys::*;

pg_check_decl!(BIG5toCNS(_, _));
pg_check_decl!(CNStoBIG5(_, _));

#[repr(C)]
struct codes_t {
    code: c_ushort,
    peer: c_ushort,
}

/* map Big5 Level 1 to CNS 11643-1992 Plane 1 */
#[rustfmt::skip]
static big5Level1ToCnsPlane1: [codes_t; 25] = [ /* range */
    codes_t { code: 0xA140, peer: 0x2121 },
    codes_t { code: 0xA1F6, peer: 0x2258 },
    codes_t { code: 0xA1F7, peer: 0x2257 },
    codes_t { code: 0xA1F8, peer: 0x2259 },
    codes_t { code: 0xA2AF, peer: 0x2421 },
    codes_t { code: 0xA3C0, peer: 0x4221 },
    codes_t { code: 0xa3e1, peer: 0x0000 },
    codes_t { code: 0xA440, peer: 0x4421 },
    codes_t { code: 0xACFE, peer: 0x5753 },
    codes_t { code: 0xacff, peer: 0x0000 },
    codes_t { code: 0xAD40, peer: 0x5323 },
    codes_t { code: 0xAFD0, peer: 0x5754 },
    codes_t { code: 0xBBC8, peer: 0x6B51 },
    codes_t { code: 0xBE52, peer: 0x6B50 },
    codes_t { code: 0xBE53, peer: 0x6F5C },
    codes_t { code: 0xC1AB, peer: 0x7536 },
    codes_t { code: 0xC2CB, peer: 0x7535 },
    codes_t { code: 0xC2CC, peer: 0x7737 },
    codes_t { code: 0xC361, peer: 0x782E },
    codes_t { code: 0xC3B9, peer: 0x7865 },
    codes_t { code: 0xC3BA, peer: 0x7864 },
    codes_t { code: 0xC3BB, peer: 0x7866 },
    codes_t { code: 0xC456, peer: 0x782D },
    codes_t { code: 0xC457, peer: 0x7962 },
    codes_t { code: 0xc67f, peer: 0x0000 },
];

/* map CNS 11643-1992 Plane 1 to Big5 Level 1 */
#[rustfmt::skip]
static cnsPlane1ToBig5Level1: [codes_t; 26] = [ /* range */
    codes_t { code: 0x2121, peer: 0xA140 },
    codes_t { code: 0x2257, peer: 0xA1F7 },
    codes_t { code: 0x2258, peer: 0xA1F6 },
    codes_t { code: 0x2259, peer: 0xA1F8 },
    codes_t { code: 0x234f, peer: 0x0000 },
    codes_t { code: 0x2421, peer: 0xA2AF },
    codes_t { code: 0x2571, peer: 0x0000 },
    codes_t { code: 0x4221, peer: 0xA3C0 },
    codes_t { code: 0x4242, peer: 0x0000 },
    codes_t { code: 0x4421, peer: 0xA440 },
    codes_t { code: 0x5323, peer: 0xAD40 },
    codes_t { code: 0x5753, peer: 0xACFE },
    codes_t { code: 0x5754, peer: 0xAFD0 },
    codes_t { code: 0x6B50, peer: 0xBE52 },
    codes_t { code: 0x6B51, peer: 0xBBC8 },
    codes_t { code: 0x6F5C, peer: 0xBE53 },
    codes_t { code: 0x7535, peer: 0xC2CB },
    codes_t { code: 0x7536, peer: 0xC1AB },
    codes_t { code: 0x7737, peer: 0xC2CC },
    codes_t { code: 0x782D, peer: 0xC456 },
    codes_t { code: 0x782E, peer: 0xC361 },
    codes_t { code: 0x7864, peer: 0xC3BA },
    codes_t { code: 0x7865, peer: 0xC3B9 },
    codes_t { code: 0x7866, peer: 0xC3BB },
    codes_t { code: 0x7962, peer: 0xC457 },
    codes_t { code: 0x7d4c, peer: 0x0000 },
];

/* map Big5 Level 2 to CNS 11643-1992 Plane 2 */
#[rustfmt::skip]
static big5Level2ToCnsPlane2: [codes_t; 48] = [ /* range */
    codes_t { code: 0xC940, peer: 0x2121 },
    codes_t { code: 0xc94a, peer: 0x0000 },
    codes_t { code: 0xC94B, peer: 0x212B },
    codes_t { code: 0xC96C, peer: 0x214D },
    codes_t { code: 0xC9BE, peer: 0x214C },
    codes_t { code: 0xC9BF, peer: 0x217D },
    codes_t { code: 0xC9ED, peer: 0x224E },
    codes_t { code: 0xCAF7, peer: 0x224D },
    codes_t { code: 0xCAF8, peer: 0x2439 },
    codes_t { code: 0xD77A, peer: 0x3F6A },
    codes_t { code: 0xD77B, peer: 0x387E },
    codes_t { code: 0xDBA7, peer: 0x3F6B },
    codes_t { code: 0xDDFC, peer: 0x4176 },
    codes_t { code: 0xDDFD, peer: 0x4424 },
    codes_t { code: 0xE8A3, peer: 0x554C },
    codes_t { code: 0xE976, peer: 0x5723 },
    codes_t { code: 0xEB5B, peer: 0x5A29 },
    codes_t { code: 0xEBF1, peer: 0x554B },
    codes_t { code: 0xEBF2, peer: 0x5B3F },
    codes_t { code: 0xECDE, peer: 0x5722 },
    codes_t { code: 0xECDF, peer: 0x5C6A },
    codes_t { code: 0xEDAA, peer: 0x5D75 },
    codes_t { code: 0xEEEB, peer: 0x642F },
    codes_t { code: 0xEEEC, peer: 0x6039 },
    codes_t { code: 0xF056, peer: 0x5D74 },
    codes_t { code: 0xF057, peer: 0x6243 },
    codes_t { code: 0xF0CB, peer: 0x5A28 },
    codes_t { code: 0xF0CC, peer: 0x6337 },
    codes_t { code: 0xF163, peer: 0x6430 },
    codes_t { code: 0xF16B, peer: 0x6761 },
    codes_t { code: 0xF16C, peer: 0x6438 },
    codes_t { code: 0xF268, peer: 0x6934 },
    codes_t { code: 0xF269, peer: 0x6573 },
    codes_t { code: 0xF2C3, peer: 0x664E },
    codes_t { code: 0xF375, peer: 0x6762 },
    codes_t { code: 0xF466, peer: 0x6935 },
    codes_t { code: 0xF4B5, peer: 0x664D },
    codes_t { code: 0xF4B6, peer: 0x6962 },
    codes_t { code: 0xF4FD, peer: 0x6A4C },
    codes_t { code: 0xF663, peer: 0x6A4B },
    codes_t { code: 0xF664, peer: 0x6C52 },
    codes_t { code: 0xF977, peer: 0x7167 },
    codes_t { code: 0xF9C4, peer: 0x7166 },
    codes_t { code: 0xF9C5, peer: 0x7234 },
    codes_t { code: 0xF9C6, peer: 0x7240 },
    codes_t { code: 0xF9C7, peer: 0x7235 },
    codes_t { code: 0xF9D2, peer: 0x7241 },
    codes_t { code: 0xf9d6, peer: 0x0000 },
];

/* map CNS 11643-1992 Plane 2 to Big5 Level 2 */
#[rustfmt::skip]
static cnsPlane2ToBig5Level2: [codes_t; 49] = [ /* range */
    codes_t { code: 0x2121, peer: 0xC940 },
    codes_t { code: 0x212B, peer: 0xC94B },
    codes_t { code: 0x214C, peer: 0xC9BE },
    codes_t { code: 0x214D, peer: 0xC96C },
    codes_t { code: 0x217D, peer: 0xC9BF },
    codes_t { code: 0x224D, peer: 0xCAF7 },
    codes_t { code: 0x224E, peer: 0xC9ED },
    codes_t { code: 0x2439, peer: 0xCAF8 },
    codes_t { code: 0x387E, peer: 0xD77B },
    codes_t { code: 0x3F6A, peer: 0xD77A },
    codes_t { code: 0x3F6B, peer: 0xDBA7 },
    codes_t { code: 0x4424, peer: 0x0000 },
    codes_t { code: 0x4176, peer: 0xDDFC },
    codes_t { code: 0x4177, peer: 0x0000 },
    codes_t { code: 0x4424, peer: 0xDDFD },
    codes_t { code: 0x554B, peer: 0xEBF1 },
    codes_t { code: 0x554C, peer: 0xE8A3 },
    codes_t { code: 0x5722, peer: 0xECDE },
    codes_t { code: 0x5723, peer: 0xE976 },
    codes_t { code: 0x5A28, peer: 0xF0CB },
    codes_t { code: 0x5A29, peer: 0xEB5B },
    codes_t { code: 0x5B3F, peer: 0xEBF2 },
    codes_t { code: 0x5C6A, peer: 0xECDF },
    codes_t { code: 0x5D74, peer: 0xF056 },
    codes_t { code: 0x5D75, peer: 0xEDAA },
    codes_t { code: 0x6039, peer: 0xEEEC },
    codes_t { code: 0x6243, peer: 0xF057 },
    codes_t { code: 0x6337, peer: 0xF0CC },
    codes_t { code: 0x642F, peer: 0xEEEB },
    codes_t { code: 0x6430, peer: 0xF163 },
    codes_t { code: 0x6438, peer: 0xF16C },
    codes_t { code: 0x6573, peer: 0xF269 },
    codes_t { code: 0x664D, peer: 0xF4B5 },
    codes_t { code: 0x664E, peer: 0xF2C3 },
    codes_t { code: 0x6761, peer: 0xF16B },
    codes_t { code: 0x6762, peer: 0xF375 },
    codes_t { code: 0x6934, peer: 0xF268 },
    codes_t { code: 0x6935, peer: 0xF466 },
    codes_t { code: 0x6962, peer: 0xF4B6 },
    codes_t { code: 0x6A4B, peer: 0xF663 },
    codes_t { code: 0x6A4C, peer: 0xF4FD },
    codes_t { code: 0x6C52, peer: 0xF664 },
    codes_t { code: 0x7166, peer: 0xF9C4 },
    codes_t { code: 0x7167, peer: 0xF977 },
    codes_t { code: 0x7234, peer: 0xF9C5 },
    codes_t { code: 0x7235, peer: 0xF9C7 },
    codes_t { code: 0x7240, peer: 0xF9C6 },
    codes_t { code: 0x7241, peer: 0xF9D2 },
    codes_t { code: 0x7245, peer: 0x0000 },
];

/* Big Five Level 1 Correspondence to CNS 11643-1992 Plane 4 */
#[rustfmt::skip]
static b1c4: [[c_ushort; 2]; 4] = [
    [0xC879, 0x2123],
    [0xC87B, 0x2124],
    [0xC87D, 0x212A],
    [0xC8A2, 0x2152],
];

/* Big Five Level 2 Correspondence to CNS 11643-1992 Plane 3 */
#[rustfmt::skip]
static b2c3: [[c_ushort; 2]; 7] = [
    [0xF9D6, 0x4337],
    [0xF9D7, 0x4F50],
    [0xF9D8, 0x444E],
    [0xF9D9, 0x504A],
    [0xF9DA, 0x2C5D],
    [0xF9DB, 0x3D7E],
    [0xF9DC, 0x4B5C],
];

/*
 * The arithmetic below is in int, on unsigned shorts and on the table's
 * codes, so no operation can overflow.  The tables are read through
 * pointers, as in C: the bounds are those of the callers' "high".
 */
unsafe fn BinarySearchRange(array: *const codes_t, mut high: c_int, code: c_ushort) -> c_ushort {
    let mut low: c_int;
    let mut mid: c_int;
    let distance: c_int;
    let mut tmp: c_int;

    low = 0;
    mid = high >> 1;

    while low <= high {
        if ((*array.offset(mid as isize)).code <= code)
            && ((*array.offset((mid + 1) as isize)).code > code)
        {
            if 0 == (*array.offset(mid as isize)).peer {
                return 0;
            }
            /* code is promoted to int and compared as unsigned int */
            if code as c_uint >= 0xa140 {
                /* big5 to cns */
                tmp = ((code as c_int & 0xff00)
                    - ((*array.offset(mid as isize)).code as c_int & 0xff00))
                    >> 8;
                high = code as c_int & 0x00ff;
                low = (*array.offset(mid as isize)).code as c_int & 0x00ff;

                /*
                 * NOTE: big5 high_byte: 0xa1-0xfe, low_byte: 0x40-0x7e,
                 * 0xa1-0xfe (radicals: 0x00-0x3e, 0x3f-0x9c) big5 radix is
                 * 0x9d.                     [region_low, region_high] We
                 * should remember big5 has two different regions (above).
                 * There is a bias for the distance between these regions.
                 * 0xa1 - 0x7e + bias = 1 (Distance between 0xa1 and 0x7e is
                 * 1.) bias = - 0x22.
                 */
                distance = tmp * 0x9d + high - low
                    + (if high >= 0xa1 {
                        if low >= 0xa1 { 0 } else { -0x22 }
                    } else if low >= 0xa1 {
                        0x22
                    } else {
                        0
                    });

                /*
                 * NOTE: we have to convert the distance into a code point.
                 * The code point's low_byte is 0x21 plus mod_0x5e. In the
                 * first, we extract the mod_0x5e of the starting code point,
                 * subtracting 0x21, and add distance to it. Then we calculate
                 * again mod_0x5e of them, and restore the final codepoint,
                 * adding 0x21.
                 */
                tmp = ((*array.offset(mid as isize)).peer as c_int & 0x00ff) + distance - 0x21;
                tmp = ((*array.offset(mid as isize)).peer as c_int & 0xff00)
                    + ((tmp / 0x5e) << 8)
                    + 0x21
                    + tmp % 0x5e;
                /* the int is converted to unsigned short */
                return tmp as c_ushort;
            } else {
                /* cns to big5 */
                tmp = ((code as c_int & 0xff00)
                    - ((*array.offset(mid as isize)).code as c_int & 0xff00))
                    >> 8;

                /*
                 * NOTE: ISO charsets ranges between 0x21-0xfe (94charset).
                 * Its radix is 0x5e. But there is no distance bias like big5.
                 */
                distance = tmp * 0x5e
                    + ((code & 0x00ff) as c_int
                        - ((*array.offset(mid as isize)).code & 0x00ff) as c_int);

                /*
                 * NOTE: Similar to big5 to cns conversion, we extract
                 * mod_0x9d and restore mod_0x9d into a code point.
                 */
                low = (*array.offset(mid as isize)).peer as c_int & 0x00ff;
                tmp = low + distance - (if low >= 0xa1 { 0x62 } else { 0x40 });
                low = tmp % 0x9d;
                tmp = ((*array.offset(mid as isize)).peer as c_int & 0xff00)
                    + ((tmp / 0x9d) << 8)
                    + (if low > 0x3e { 0x62 } else { 0x40 })
                    + low;
                /* the int is converted to unsigned short */
                return tmp as c_ushort;
            }
        } else if (*array.offset(mid as isize)).code > code {
            high = mid - 1;
        } else {
            low = mid + 1;
        }
        mid = (low + high) >> 1;
    }

    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn BIG5toCNS(big5: c_ushort, lc: *mut c_uchar) -> c_ushort {
    /* the C initializes it, then assigns it */
    #[allow(unused_assignments)]
    let mut cns: c_ushort = 0;
    let mut i: c_int;

    if (big5 as c_uint) < 0xc940 {
        /* level 1 */

        i = 0;
        /* i is converted to size_t */
        while (i as usize) < size_of_val(&b1c4) / (size_of::<c_ushort>() * 2) {
            if (*b1c4.as_ptr().offset(i as isize))[0] == big5 {
                *lc = LC_CNS11643_4 as c_uchar;
                /* computed in unsigned int, converted to unsigned short */
                return ((*b1c4.as_ptr().offset(i as isize))[1] as c_uint | 0x8080) as c_ushort;
            }
            i += 1;
        }

        cns = BinarySearchRange(big5Level1ToCnsPlane1.as_ptr(), 23, big5);
        if 0 < cns {
            *lc = LC_CNS11643_1 as c_uchar;
        }
    } else if big5 as c_uint == 0xc94a {
        /* level 2 */
        *lc = LC_CNS11643_1 as c_uchar;
        cns = 0x4442;
    } else {
        /* level 2 */
        i = 0;
        /* i is converted to size_t */
        while (i as usize) < size_of_val(&b2c3) / (size_of::<c_ushort>() * 2) {
            if (*b2c3.as_ptr().offset(i as isize))[0] == big5 {
                *lc = LC_CNS11643_3 as c_uchar;
                /* computed in unsigned int, converted to unsigned short */
                return ((*b2c3.as_ptr().offset(i as isize))[1] as c_uint | 0x8080) as c_ushort;
            }
            i += 1;
        }

        cns = BinarySearchRange(big5Level2ToCnsPlane2.as_ptr(), 46, big5);
        if 0 < cns {
            *lc = LC_CNS11643_2 as c_uchar;
        }
    }

    if 0 == cns {
        /* no mapping Big5 to CNS 11643-1992 */
        *lc = 0;
        return b'?' as c_ushort;
    }

    /* computed in int, converted to unsigned short */
    (cns as c_int | 0x8080) as c_ushort
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn CNStoBIG5(mut cns: c_ushort, lc: c_uchar) -> c_ushort {
    let mut i: c_int;
    let mut big5: c_uint = 0;

    cns &= 0x7f7f;

    /* lc is promoted to int */
    match lc as c_int {
        LC_CNS11643_1 => {
            big5 = BinarySearchRange(cnsPlane1ToBig5Level1.as_ptr(), 24, cns) as c_uint;
        }
        LC_CNS11643_2 => {
            big5 = BinarySearchRange(cnsPlane2ToBig5Level2.as_ptr(), 47, cns) as c_uint;
        }
        LC_CNS11643_3 => {
            i = 0;
            /* i is converted to size_t */
            while (i as usize) < size_of_val(&b2c3) / (size_of::<c_ushort>() * 2) {
                if (*b2c3.as_ptr().offset(i as isize))[1] == cns {
                    return (*b2c3.as_ptr().offset(i as isize))[0];
                }
                i += 1;
            }
        }
        LC_CNS11643_4 => {
            i = 0;
            /* i is converted to size_t */
            while (i as usize) < size_of_val(&b1c4) / (size_of::<c_ushort>() * 2) {
                if (*b1c4.as_ptr().offset(i as isize))[1] == cns {
                    return (*b1c4.as_ptr().offset(i as isize))[0];
                }
                i += 1;
            }
        }
        _ => {}
    }
    /* the unsigned int is converted to unsigned short */
    big5 as c_ushort
}

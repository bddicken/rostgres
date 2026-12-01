//! Twins of the character-class macros of libxml2's libxml/chvalid.h.  Their
//! bodies are the same in every libxml2 version that has the header (2.6.4
//! on): tests of ranges written out for characters below 0x100, and a
//! search of a range table, through xmlCharInRange(), above.

use core::ffi::*;

use crate::*;

/// The integer types utils/adt/xml.c applies these macros to: `int` (a
/// character from xmlGetUTF8Char(), or an xmlChar, which is promoted to
/// `int`) and `pg_wchar`, an `unsigned int`.  The C compares in the type of
/// the argument, an unsuffixed literal being an `int` that the usual
/// arithmetic conversions turn into the argument's type, and passes the
/// argument to xmlCharInRange()'s `unsigned int` parameter.
pub trait XmlChArg: Copy + PartialOrd {
    /// The `int` literal `v`, converted to this type.
    fn lit(v: c_int) -> Self;
    /// This value, converted to `unsigned int` as an argument.
    fn to_uint(self) -> c_uint;
}

impl XmlChArg for c_int {
    #[inline(always)]
    fn lit(v: c_int) -> Self {
        v
    }
    #[inline(always)]
    fn to_uint(self) -> c_uint {
        self as c_uint
    }
}

impl XmlChArg for c_uint {
    #[inline(always)]
    fn lit(v: c_int) -> Self {
        v as c_uint
    }
    #[inline(always)]
    fn to_uint(self) -> c_uint {
        self
    }
}

/// ```c
/// #define xmlIsBaseChar_ch(c) (((0x41 <= (c)) && ((c) <= 0x5a)) || \
///                  ((0x61 <= (c)) && ((c) <= 0x7a)) || \
///                  ((0xc0 <= (c)) && ((c) <= 0xd6)) || \
///                  ((0xd8 <= (c)) && ((c) <= 0xf6)) || \
///                   (0xf8 <= (c)))
/// ```
#[inline(always)]
pub fn xmlIsBaseChar_ch<T: XmlChArg>(c: T) -> c_int {
    (((T::lit(0x41) <= c) && (c <= T::lit(0x5a)))
        || ((T::lit(0x61) <= c) && (c <= T::lit(0x7a)))
        || ((T::lit(0xc0) <= c) && (c <= T::lit(0xd6)))
        || ((T::lit(0xd8) <= c) && (c <= T::lit(0xf6)))
        || (T::lit(0xf8) <= c)) as c_int
}

/// ```c
/// #define xmlIsBaseCharQ(c) (((c) < 0x100) ? \
///                  xmlIsBaseChar_ch((c)) : \
///                  xmlCharInRange((c), &xmlIsBaseCharGroup))
/// ```
#[inline(always)]
pub unsafe fn xmlIsBaseCharQ<T: XmlChArg>(c: T) -> c_int {
    if c < T::lit(0x100) {
        xmlIsBaseChar_ch(c)
    } else {
        xmlCharInRange(c.to_uint(), &raw const xmlIsBaseCharGroup)
    }
}

/// ```c
/// #define xmlIsBlank_ch(c) (((c) == 0x20) || \
///                  ((0x9 <= (c)) && ((c) <= 0xa)) || \
///                  ((c) == 0xd))
/// ```
#[inline(always)]
pub fn xmlIsBlank_ch<T: XmlChArg>(c: T) -> c_int {
    ((c == T::lit(0x20)) || ((T::lit(0x9) <= c) && (c <= T::lit(0xa))) || (c == T::lit(0xd)))
        as c_int
}

/// ```c
/// #define xmlIsCombiningQ(c) (((c) < 0x100) ? \
///                  0 : \
///                  xmlCharInRange((c), &xmlIsCombiningGroup))
/// ```
#[inline(always)]
pub unsafe fn xmlIsCombiningQ<T: XmlChArg>(c: T) -> c_int {
    if c < T::lit(0x100) {
        0
    } else {
        xmlCharInRange(c.to_uint(), &raw const xmlIsCombiningGroup)
    }
}

/// ```c
/// #define xmlIsDigit_ch(c) (((0x30 <= (c)) && ((c) <= 0x39)))
/// ```
#[inline(always)]
pub fn xmlIsDigit_ch<T: XmlChArg>(c: T) -> c_int {
    ((T::lit(0x30) <= c) && (c <= T::lit(0x39))) as c_int
}

/// ```c
/// #define xmlIsDigitQ(c)  (((c) < 0x100) ? \
///                  xmlIsDigit_ch((c)) : \
///                  xmlCharInRange((c), &xmlIsDigitGroup))
/// ```
#[inline(always)]
pub unsafe fn xmlIsDigitQ<T: XmlChArg>(c: T) -> c_int {
    if c < T::lit(0x100) {
        xmlIsDigit_ch(c)
    } else {
        xmlCharInRange(c.to_uint(), &raw const xmlIsDigitGroup)
    }
}

/// ```c
/// #define xmlIsExtender_ch(c) (((c) == 0xb7))
/// ```
#[inline(always)]
pub fn xmlIsExtender_ch<T: XmlChArg>(c: T) -> c_int {
    (c == T::lit(0xb7)) as c_int
}

/// ```c
/// #define xmlIsExtenderQ(c) (((c) < 0x100) ? \
///                  xmlIsExtender_ch((c)) : \
///                  xmlCharInRange((c), &xmlIsExtenderGroup))
/// ```
#[inline(always)]
pub unsafe fn xmlIsExtenderQ<T: XmlChArg>(c: T) -> c_int {
    if c < T::lit(0x100) {
        xmlIsExtender_ch(c)
    } else {
        xmlCharInRange(c.to_uint(), &raw const xmlIsExtenderGroup)
    }
}

/// ```c
/// #define xmlIsIdeographicQ(c) (((c) < 0x100) ? \
///                  0 :\
///                  (((0x4e00 <= (c)) && ((c) <= 0x9fa5)) || \
///                  ((c) == 0x3007) || \
///                  ((0x3021 <= (c)) && ((c) <= 0x3029))))
/// ```
#[inline(always)]
pub fn xmlIsIdeographicQ<T: XmlChArg>(c: T) -> c_int {
    if c < T::lit(0x100) {
        0
    } else {
        (((T::lit(0x4e00) <= c) && (c <= T::lit(0x9fa5)))
            || (c == T::lit(0x3007))
            || ((T::lit(0x3021) <= c) && (c <= T::lit(0x3029)))) as c_int
    }
}

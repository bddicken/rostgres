//! Twins of the inline functions in src/include/libpq/pqformat.h.

use core::ffi::c_int;
use core::mem::size_of;

use crate::{Assert, StringInfo, StringInfoData, enlargeStringInfo, uint8};

/// Append a int8 to a StringInfo buffer, which already has enough space
/// preallocated.
///
/// The use of pg_restrict allows the compiler to optimize the code based on
/// the assumption that buf, buf->len, buf->data and *buf->data don't
/// overlap. Without the annotation buf->len etc cannot be kept in a register
/// over subsequent pq_writeintN calls.
///
/// The use of StringInfoData * rather than StringInfo is due to MSVC being
/// overly picky and demanding a * before a restrict.
#[inline(always)]
pub unsafe fn pq_writeint8(buf: *mut StringInfoData, i: uint8) {
    let ni: uint8 = i;

    Assert!((*buf).len + size_of::<uint8>() as c_int <= (*buf).maxlen);
    core::ptr::copy_nonoverlapping(
        (&raw const ni).cast::<u8>(),
        (*buf).data.cast::<u8>().offset((*buf).len as isize),
        size_of::<uint8>(),
    );
    /* int += size_t is computed as size_t and converted back */
    (*buf).len = ((*buf).len as usize).wrapping_add(size_of::<uint8>()) as c_int;
}

/// append a binary [u]int8 to a StringInfo buffer
#[inline(always)]
pub unsafe fn pq_sendint8(buf: StringInfo, i: uint8) {
    enlargeStringInfo(buf, size_of::<uint8>() as c_int);
    pq_writeint8(buf, i);
}

/// append a binary byte to a StringInfo buffer
#[inline(always)]
pub unsafe fn pq_sendbyte(buf: StringInfo, byt: uint8) {
    pq_sendint8(buf, byt);
}

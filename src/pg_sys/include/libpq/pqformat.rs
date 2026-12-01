//! Twins of the inline functions in src/include/libpq/pqformat.h.

use core::ffi::*;
use core::mem::size_of;

use crate::*;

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

/// Append a [u]int64 to a StringInfo buffer, which already has enough space
/// preallocated.
#[inline(always)]
pub unsafe fn pq_writeint64(buf: *mut StringInfoData, i: uint64) {
    let ni: uint64 = pg_hton64(i);

    Assert!((*buf).len + size_of::<uint64>() as c_int <= (*buf).maxlen);
    core::ptr::copy_nonoverlapping(
        (&raw const ni).cast::<u8>(),
        (*buf).data.cast::<u8>().offset((*buf).len as isize),
        size_of::<uint64>(),
    );
    /* int += size_t is computed as size_t and converted back */
    (*buf).len = ((*buf).len as usize).wrapping_add(size_of::<uint64>()) as c_int;
}

/// append a binary [u]int8 to a StringInfo buffer
#[inline(always)]
pub unsafe fn pq_sendint8(buf: StringInfo, i: uint8) {
    enlargeStringInfo(buf, size_of::<uint8>() as c_int);
    pq_writeint8(buf, i);
}

/// append a binary [u]int64 to a StringInfo buffer
#[inline(always)]
pub unsafe fn pq_sendint64(buf: StringInfo, i: uint64) {
    enlargeStringInfo(buf, size_of::<uint64>() as c_int);
    pq_writeint64(buf, i);
}

/// append a binary byte to a StringInfo buffer
#[inline(always)]
pub unsafe fn pq_sendbyte(buf: StringInfo, byt: uint8) {
    pq_sendint8(buf, byt);
}

/// Append a [u]int16 to a StringInfo buffer, which already has enough space
/// preallocated.
#[inline(always)]
pub unsafe fn pq_writeint16(buf: *mut StringInfoData, i: uint16) {
    let ni: uint16 = pg_hton16(i);

    Assert!((*buf).len + size_of::<uint16>() as c_int <= (*buf).maxlen);
    core::ptr::copy_nonoverlapping(
        (&raw const ni).cast::<u8>(),
        (*buf).data.cast::<u8>().offset((*buf).len as isize),
        size_of::<uint16>(),
    );
    /* int += size_t is computed as size_t and converted back */
    (*buf).len = ((*buf).len as usize).wrapping_add(size_of::<uint16>()) as c_int;
}

/// append a binary [u]int16 to a StringInfo buffer
#[inline(always)]
pub unsafe fn pq_sendint16(buf: StringInfo, i: uint16) {
    enlargeStringInfo(buf, size_of::<uint16>() as c_int);
    pq_writeint16(buf, i);
}

/// Append a [u]int32 to a StringInfo buffer, which already has enough space
/// preallocated.
#[inline(always)]
pub unsafe fn pq_writeint32(buf: *mut StringInfoData, i: uint32) {
    let ni: uint32 = pg_hton32(i);

    Assert!((*buf).len + size_of::<uint32>() as c_int <= (*buf).maxlen);
    core::ptr::copy_nonoverlapping(
        (&raw const ni).cast::<u8>(),
        (*buf).data.cast::<u8>().offset((*buf).len as isize),
        size_of::<uint32>(),
    );
    /* int += size_t is computed as size_t and converted back */
    (*buf).len = ((*buf).len as usize).wrapping_add(size_of::<uint32>()) as c_int;
}

/// append a binary [u]int32 to a StringInfo buffer
#[inline(always)]
pub unsafe fn pq_sendint32(buf: StringInfo, i: uint32) {
    enlargeStringInfo(buf, size_of::<uint32>() as c_int);
    pq_writeint32(buf, i);
}

/// Append a binary integer of 1, 2 or 4 bytes to a StringInfo buffer
///
/// This function is deprecated; prefer use of the functions above.
#[inline(always)]
pub unsafe fn pq_sendint(buf: StringInfo, i: uint32, b: c_int) {
    crate::pg_func!(pq_sendint);
    match b {
        1 => {
            pq_sendint8(buf, i as uint8);
        }
        2 => {
            pq_sendint16(buf, i as uint16);
        }
        4 => {
            pq_sendint32(buf, i as uint32);
        }
        _ => {
            /*
             * elog(ERROR, "unsupported integer size %d", b), written out as
             * the elog! macro expands it (see typalign_to_alignby()).
             */
            crate::ereport!(
                ERROR,
                crate::__pg_printf!((crate::errmsg_internal) () "unsupported integer size %d", b)
            );
        }
    }
}

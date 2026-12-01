//! Twins of the inline functions in src/include/postgres.h: conversions
//! between Datum and the C types it can carry.
//!
//! Each is the C body with `(T) X` written as `X as T`.  Rust's `as` between
//! integer types has the same truncating and sign-extending behaviour as a C
//! cast, so for example Int32GetDatum sign-extends a negative value to 64
//! bits exactly as the C does.

use core::ffi::c_char;

use crate::{
    CommandId, Datum, MultiXactId, Name, NameData, Oid, Oid8, Pointer, TransactionId, float4,
    float8, int16, int32, int64, uint8, uint16, uint32, uint64,
};

/// DatumGetBool
///      Returns boolean value of a datum.
///
/// Note: any nonzero value will be considered true.
#[inline(always)]
pub fn DatumGetBool(X: Datum) -> bool {
    X != 0
}

/// BoolGetDatum
///      Returns datum representation for a boolean.
#[inline(always)]
pub fn BoolGetDatum(X: bool) -> Datum {
    if X { 1 } else { 0 }
}

/// DatumGetChar
///      Returns character value of a datum.
#[inline(always)]
pub fn DatumGetChar(X: Datum) -> c_char {
    X as c_char
}

/// CharGetDatum
///      Returns datum representation for a character.
#[inline(always)]
pub fn CharGetDatum(X: c_char) -> Datum {
    X as Datum
}

/// DatumGetUInt8
///      Returns 8-bit unsigned integer value of a datum.
#[inline(always)]
pub fn DatumGetUInt8(X: Datum) -> uint8 {
    X as uint8
}

/// UInt8GetDatum
///      Returns datum representation for an 8-bit unsigned integer.
#[inline(always)]
pub fn UInt8GetDatum(X: uint8) -> Datum {
    X as Datum
}

/// DatumGetInt16
///      Returns 16-bit integer value of a datum.
#[inline(always)]
pub fn DatumGetInt16(X: Datum) -> int16 {
    X as int16
}

/// Int16GetDatum
///      Returns datum representation for a 16-bit integer.
#[inline(always)]
pub fn Int16GetDatum(X: int16) -> Datum {
    X as Datum
}

/// DatumGetUInt16
///      Returns 16-bit unsigned integer value of a datum.
#[inline(always)]
pub fn DatumGetUInt16(X: Datum) -> uint16 {
    X as uint16
}

/// UInt16GetDatum
///      Returns datum representation for a 16-bit unsigned integer.
#[inline(always)]
pub fn UInt16GetDatum(X: uint16) -> Datum {
    X as Datum
}

/// DatumGetInt32
///      Returns 32-bit integer value of a datum.
#[inline(always)]
pub fn DatumGetInt32(X: Datum) -> int32 {
    X as int32
}

/// Int32GetDatum
///      Returns datum representation for a 32-bit integer.
#[inline(always)]
pub fn Int32GetDatum(X: int32) -> Datum {
    X as Datum
}

/// DatumGetUInt32
///      Returns 32-bit unsigned integer value of a datum.
#[inline(always)]
pub fn DatumGetUInt32(X: Datum) -> uint32 {
    X as uint32
}

/// UInt32GetDatum
///      Returns datum representation for a 32-bit unsigned integer.
#[inline(always)]
pub fn UInt32GetDatum(X: uint32) -> Datum {
    X as Datum
}

/// DatumGetObjectId
///      Returns object identifier value of a datum.
#[inline(always)]
pub fn DatumGetObjectId(X: Datum) -> Oid {
    X as Oid
}

/// ObjectIdGetDatum
///      Returns datum representation for an object identifier.
#[inline(always)]
pub fn ObjectIdGetDatum(X: Oid) -> Datum {
    X as Datum
}

/// DatumGetObjectId8
///      Returns 8-byte object identifier value of a datum.
#[inline(always)]
pub fn DatumGetObjectId8(X: Datum) -> Oid8 {
    X as Oid8
}

/// ObjectId8GetDatum
///      Returns datum representation for an 8-byte object identifier
#[inline(always)]
pub fn ObjectId8GetDatum(X: Oid8) -> Datum {
    X as Datum
}

/// DatumGetTransactionId
///      Returns transaction identifier value of a datum.
#[inline(always)]
pub fn DatumGetTransactionId(X: Datum) -> TransactionId {
    X as TransactionId
}

/// TransactionIdGetDatum
///      Returns datum representation for a transaction identifier.
#[inline(always)]
pub fn TransactionIdGetDatum(X: TransactionId) -> Datum {
    X as Datum
}

/// MultiXactIdGetDatum
///      Returns datum representation for a multixact identifier.
#[inline(always)]
pub fn MultiXactIdGetDatum(X: MultiXactId) -> Datum {
    X as Datum
}

/// DatumGetCommandId
///      Returns command identifier value of a datum.
#[inline(always)]
pub fn DatumGetCommandId(X: Datum) -> CommandId {
    X as CommandId
}

/// CommandIdGetDatum
///      Returns datum representation for a command identifier.
#[inline(always)]
pub fn CommandIdGetDatum(X: CommandId) -> Datum {
    X as Datum
}

/// DatumGetPointer
///      Returns pointer value of a datum.
#[inline(always)]
pub fn DatumGetPointer(X: Datum) -> Pointer {
    X as usize as Pointer
}

/// PointerGetDatum
///      Returns datum representation for a pointer.
///
/// A macro in C so that it accepts any pointer type; generic here for the
/// same reason.
#[inline(always)]
pub fn PointerGetDatum<T>(X: *const T) -> Datum {
    X as usize as Datum
}

/// DatumGetCString
///      Returns C string (null-terminated string) value of a datum.
///
/// Note: C string is not a full-fledged Postgres type at present,
/// but type input functions use this conversion for their inputs.
#[inline(always)]
pub fn DatumGetCString(X: Datum) -> *mut c_char {
    DatumGetPointer(X) as *mut c_char
}

/// CStringGetDatum
///      Returns datum representation for a C string (null-terminated string).
///
/// Note: C string is not a full-fledged Postgres type at present,
/// but type output functions use this conversion for their outputs.
/// Note: CString is pass-by-reference; caller must ensure the pointed-to
/// value has adequate lifetime.
#[inline(always)]
pub fn CStringGetDatum(X: *const c_char) -> Datum {
    PointerGetDatum(X)
}

/// DatumGetName
///      Returns name value of a datum.
#[inline(always)]
pub fn DatumGetName(X: Datum) -> Name {
    DatumGetPointer(X) as Name
}

/// NameGetDatum
///      Returns datum representation for a name.
///
/// Note: Name is pass-by-reference; caller must ensure the pointed-to
/// value has adequate lifetime.
#[inline(always)]
pub unsafe fn NameGetDatum(X: *const NameData) -> Datum {
    /* NameStr(*X) is X->data */
    CStringGetDatum((&raw const (*X).data).cast::<c_char>())
}

/// DatumGetInt64
///      Returns 64-bit integer value of a datum.
#[inline(always)]
pub fn DatumGetInt64(X: Datum) -> int64 {
    X as int64
}

/// Int64GetDatum
///      Returns datum representation for a 64-bit integer.
#[inline(always)]
pub fn Int64GetDatum(X: int64) -> Datum {
    X as Datum
}

/// DatumGetUInt64
///      Returns 64-bit unsigned integer value of a datum.
#[inline(always)]
pub fn DatumGetUInt64(X: Datum) -> uint64 {
    X as uint64
}

/// UInt64GetDatum
///      Returns datum representation for a 64-bit unsigned integer.
#[inline(always)]
pub fn UInt64GetDatum(X: uint64) -> Datum {
    X as Datum
}

/// DatumGetFloat4
///      Returns 4-byte floating point value of a datum.
///
/// The C goes through a union of int32 and float4; from_bits is the same
/// reinterpretation.
#[inline(always)]
pub fn DatumGetFloat4(X: Datum) -> float4 {
    float4::from_bits(DatumGetInt32(X) as u32)
}

/// Float4GetDatum
///      Returns datum representation for a 4-byte floating point number.
#[inline(always)]
pub fn Float4GetDatum(X: float4) -> Datum {
    Int32GetDatum(X.to_bits() as int32)
}

/// DatumGetFloat8
///      Returns 8-byte floating point value of a datum.
#[inline(always)]
pub fn DatumGetFloat8(X: Datum) -> float8 {
    float8::from_bits(DatumGetInt64(X) as u64)
}

/// Float8GetDatum
///      Returns datum representation for an 8-byte floating point number.
#[inline(always)]
pub fn Float8GetDatum(X: float8) -> Datum {
    Int64GetDatum(X.to_bits() as int64)
}

/// Int64GetDatumFast
///
/// ```c
/// #define Int64GetDatumFast(X) \
///     (StaticAssertVariableIsOfTypeMacro(X, int64), Int64GetDatum(X))
/// ```
///
/// The static assertion is the parameter's type.
#[inline(always)]
pub fn Int64GetDatumFast(X: int64) -> Datum {
    Int64GetDatum(X)
}

/// Float8GetDatumFast
///
/// ```c
/// #define Float8GetDatumFast(X) \
///     (StaticAssertVariableIsOfTypeMacro(X, double), Float8GetDatum(X))
/// ```
///
/// The static assertion is the parameter's type.
#[inline(always)]
pub fn Float8GetDatumFast(X: float8) -> Datum {
    Float8GetDatum(X)
}

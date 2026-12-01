//! Twins of the inline functions and macros in src/include/utils/varbit.h.

use core::ffi::*;
use core::mem::size_of;

use crate::*;

/*
 * fmgr interface macros
 *
 * BIT and BIT VARYING are toastable varlena types.  They are the same
 * as far as representation goes, so we just have one set of macros.
 */

/// ```c
/// static inline VarBit *
/// DatumGetVarBitP(Datum X)
/// {
///     return (VarBit *) PG_DETOAST_DATUM(X);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetVarBitP(X: Datum) -> *mut VarBit {
    PG_DETOAST_DATUM(X) as *mut VarBit
}

/// ```c
/// static inline VarBit *
/// DatumGetVarBitPCopy(Datum X)
/// {
///     return (VarBit *) PG_DETOAST_DATUM_COPY(X);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetVarBitPCopy(X: Datum) -> *mut VarBit {
    PG_DETOAST_DATUM_COPY(X) as *mut VarBit
}

/// ```c
/// static inline Datum
/// VarBitPGetDatum(const VarBit *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
#[inline(always)]
pub fn VarBitPGetDatum(X: *const VarBit) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_VARBIT_P(n) DatumGetVarBitP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_VARBIT_P(fcinfo: FunctionCallInfo, n: usize) -> *mut VarBit {
    DatumGetVarBitP(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_VARBIT_P_COPY(n) DatumGetVarBitPCopy(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_VARBIT_P_COPY(fcinfo: FunctionCallInfo, n: usize) -> *mut VarBit {
    DatumGetVarBitPCopy(PG_GETARG_DATUM(fcinfo, n))
}

/* `#define PG_RETURN_VARBIT_P(x) return VarBitPGetDatum(x)`: written out by callers */

/// Header overhead *in addition to* VARHDRSZ
///
/// `#define VARBITHDRSZ sizeof(int32)`, a size_t.
pub const VARBITHDRSZ: Size = size_of::<int32>();

/// Number of bits in this bit string
///
/// `#define VARBITLEN(PTR) (((VarBit *) (PTR))->bit_len)`
///
/// An lvalue (varbit.c assigns through it), so the twin returns the address
/// of the field, dereferenced where the C reads or assigns it.  The C macro
/// casts any pointer; the twin is generic over the pointee.
#[inline(always)]
pub unsafe fn VARBITLEN<T>(PTR: *const T) -> *mut int32 {
    &raw mut (*(PTR as *mut VarBit)).bit_len
}

/// Pointer to the first byte containing bit string data
///
/// `#define VARBITS(PTR) (((VarBit *) (PTR))->bit_dat)`
///
/// The array decays to a pointer to its first byte wherever it is used.
#[inline(always)]
pub unsafe fn VARBITS<T>(PTR: *const T) -> *mut uint8 {
    (&raw mut (*(PTR as *mut VarBit)).bit_dat).cast::<uint8>()
}

/// Number of bytes in the data section of a bit string
///
/// `#define VARBITBYTES(PTR) (VARSIZE(PTR) - VARHDRSZ - VARBITHDRSZ)`
///
/// VARSIZE is a Size, so the int32 VARHDRSZ is converted to it and the
/// result is a Size.
#[inline(always)]
pub unsafe fn VARBITBYTES<T>(PTR: *const T) -> Size {
    VARSIZE(PTR)
        .wrapping_sub(VARHDRSZ as Size)
        .wrapping_sub(VARBITHDRSZ)
}

/// Padding of the bit string at the end (in bits)
///
/// `#define VARBITPAD(PTR) (VARBITBYTES(PTR)*BITS_PER_BYTE - VARBITLEN(PTR))`
///
/// Computed in Size: the int BITS_PER_BYTE and the int32 bit length are
/// converted to it.
#[inline(always)]
pub unsafe fn VARBITPAD<T>(PTR: *const T) -> Size {
    VARBITBYTES(PTR)
        .wrapping_mul(BITS_PER_BYTE as Size)
        .wrapping_sub(*VARBITLEN(PTR) as Size)
}

/// Number of bytes needed to store a bit string of a given length
///
/// ```c
/// #define VARBITTOTALLEN(BITLEN) (((BITLEN) + BITS_PER_BYTE-1)/BITS_PER_BYTE + \
///                                 VARHDRSZ + VARBITHDRSZ)
/// ```
///
/// With an int BITLEN, everything up to the addition of VARHDRSZ is int
/// arithmetic; adding the size_t VARBITHDRSZ converts the sum to Size.
#[inline(always)]
pub fn VARBITTOTALLEN(BITLEN: c_int) -> Size {
    ((BITLEN.wrapping_add(BITS_PER_BYTE - 1) / BITS_PER_BYTE).wrapping_add(VARHDRSZ) as Size)
        .wrapping_add(VARBITHDRSZ)
}

/* VARBITMAXLEN, (INT_MAX - BITS_PER_BYTE + 1), is an int: bindgen's i32 is right. */

/// pointer beyond the end of the bit string (like end() in STL containers)
///
/// `#define VARBITEND(PTR) (((uint8 *) (PTR)) + VARSIZE(PTR))`
#[inline(always)]
pub unsafe fn VARBITEND<T>(PTR: *const T) -> *mut uint8 {
    (PTR as *mut uint8).add(VARSIZE(PTR))
}

/* BITMASK, 0xFF, is an int: bindgen's i32 is right. */

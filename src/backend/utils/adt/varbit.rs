/*-------------------------------------------------------------------------
 *
 * varbit.rs
 *	  Functions for the SQL datatypes BIT() and BIT VARYING().
 *
 * The data structure contains the following elements:
 *   header  -- length of the whole data structure (incl header)
 *              in bytes (as with all varying length datatypes)
 *   data section -- private data section for the bits data structures
 *     bitlength -- length of the bit string in bits
 *     bitdata   -- bit string, most significant byte first
 *
 * The length of the bitdata vector should always be exactly as many
 * bytes as are needed for the given bitlength.  If the bitlength is
 * not a multiple of 8, the extra low-order padding bits of the last
 * byte must be zeroes.
 *
 * attypmod is defined as the length of the bit string in bits, or for
 * varying bits the maximum length.
 *
 * Code originally contributed by Adriaan Joubert.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/varbit.rs
 *
 * Ported from varbit.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy, strlen};
use pg_sys::*;

pg_check_decl!(bit_in(_));
pg_check_decl!(bit_out(_));
pg_check_decl!(bit_recv(_));
pg_check_decl!(bit_send(_));
pg_check_decl!(bit(_));
pg_check_decl!(bittypmodin(_));
pg_check_decl!(bittypmodout(_));
pg_check_decl!(varbit_in(_));
pg_check_decl!(varbit_out(_));
pg_check_decl!(varbit_recv(_));
pg_check_decl!(varbit_send(_));
pg_check_decl!(varbit_support(_));
pg_check_decl!(varbit(_));
pg_check_decl!(varbittypmodin(_));
pg_check_decl!(varbittypmodout(_));
pg_check_decl!(biteq(_));
pg_check_decl!(bitne(_));
pg_check_decl!(bitlt(_));
pg_check_decl!(bitle(_));
pg_check_decl!(bitgt(_));
pg_check_decl!(bitge(_));
pg_check_decl!(bitcmp(_));
pg_check_decl!(bitcat(_));
pg_check_decl!(bitsubstr(_));
pg_check_decl!(bitsubstr_no_len(_));
pg_check_decl!(bitoverlay(_));
pg_check_decl!(bitoverlay_no_len(_));
pg_check_decl!(bit_bit_count(_));
pg_check_decl!(bitlength(_));
pg_check_decl!(bitoctetlength(_));
pg_check_decl!(bit_and(_));
pg_check_decl!(bit_or(_));
pg_check_decl!(bitxor(_));
pg_check_decl!(bitnot(_));
pg_check_decl!(bitshiftleft(_));
pg_check_decl!(bitshiftright(_));
pg_check_decl!(bitfromint4(_));
pg_check_decl!(bittoint4(_));
pg_check_decl!(bitfromint8(_));
pg_check_decl!(bittoint8(_));
pg_check_decl!(bitposition(_));
pg_check_decl!(bitsetbit(_));
pg_check_decl!(bitgetbit(_));

/// `#define HEXDIG(z) ((z)<10 ? ((z)+'0') : ((z)-10+'A'))`
///
/// Its only use is in the disabled (`#if 1 ... #else`) branch of bit_out(),
/// which is kept below as a comment; z is an int there.
#[allow(dead_code)]
#[inline(always)]
fn HEXDIG(z: c_int) -> c_int {
    if z < 10 {
        z + b'0' as c_int
    } else {
        z - 10 + b'A' as c_int
    }
}

/* Mask off any bits that should be zero in the last byte of a bitstring */
/*
 * #define VARBIT_PAD(vb) \
 *	do { \
 *		int32	pad_ = VARBITPAD(vb); \
 *		Assert(pad_ >= 0 && pad_ < BITS_PER_BYTE); \
 *		if (pad_ > 0) \
 *			*(VARBITS(vb) + VARBITBYTES(vb) - 1) &= BITMASK << pad_; \
 *	} while (0)
 *
 * The byte is promoted to int for the &=, and the result truncated back.
 */
#[inline(always)]
unsafe fn VARBIT_PAD(vb: *mut VarBit) {
    let pad_: int32 = VARBITPAD(vb) as int32;
    Assert!(pad_ >= 0 && pad_ < BITS_PER_BYTE);
    if pad_ > 0 {
        let last: *mut uint8 = VARBITS(vb).add(VARBITBYTES(vb)).sub(1);
        *last = (*last as c_int & (BITMASK << pad_)) as uint8;
    }
}

/*
 * Many functions work byte-by-byte, so they have a pointer handy to the
 * last-plus-one byte, which saves a cycle or two.
 */
/*
 * #define VARBIT_PAD_LAST(vb, ptr) \
 *	do { \
 *		int32	pad_ = VARBITPAD(vb); \
 *		Assert(pad_ >= 0 && pad_ < BITS_PER_BYTE); \
 *		if (pad_ > 0) \
 *			*((ptr) - 1) &= BITMASK << pad_; \
 *	} while (0)
 */
#[inline(always)]
unsafe fn VARBIT_PAD_LAST(vb: *mut VarBit, ptr: *mut uint8) {
    let pad_: int32 = VARBITPAD(vb) as int32;
    Assert!(pad_ >= 0 && pad_ < BITS_PER_BYTE);
    if pad_ > 0 {
        *ptr.sub(1) = (*ptr.sub(1) as c_int & (BITMASK << pad_)) as uint8;
    }
}

/* Assert proper padding of a bitstring */
/*
 * #ifdef USE_ASSERT_CHECKING
 * #define VARBIT_CORRECTLY_PADDED(vb) \
 *	do { \
 *		int32	pad_ = VARBITPAD(vb); \
 *		Assert(pad_ >= 0 && pad_ < BITS_PER_BYTE); \
 *		Assert(pad_ == 0 || \
 *			   (*(VARBITS(vb) + VARBITBYTES(vb) - 1) & ~(BITMASK << pad_)) == 0); \
 *	} while (0)
 * #else
 * #define VARBIT_CORRECTLY_PADDED(vb) ((void) 0)
 * #endif
 */
#[inline(always)]
unsafe fn VARBIT_CORRECTLY_PADDED(vb: *mut VarBit) {
    if ASSERT_CHECKING {
        let pad_: int32 = VARBITPAD(vb) as int32;
        Assert!(pad_ >= 0 && pad_ < BITS_PER_BYTE);
        Assert!(
            pad_ == 0
                || (*VARBITS(vb).add(VARBITBYTES(vb)).sub(1) as c_int & !(BITMASK << pad_)) == 0
        );
    }
}

/*
 * common code for bittypmodin and varbittypmodin
 */
unsafe fn anybit_typmodin(ta: *mut ArrayType, typename: *const c_char) -> int32 {
    pg_func!(anybit_typmodin);
    let typmod: int32;
    let tl: *mut int32;
    let mut n: c_int = 0;

    tl = ArrayGetIntegerTypmods(ta, &raw mut n);

    /*
     * we're not too tense about good error message here because grammar
     * shouldn't allow wrong number of modifiers for BIT
     */
    if n != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid type modifier")
        );
    }

    if *tl < 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("length for type %s must be at least 1", typename)
        );
    }
    if *tl > (MaxAttrSize * BITS_PER_BYTE) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "length for type %s cannot exceed %d",
                typename,
                MaxAttrSize * BITS_PER_BYTE
            )
        );
    }

    typmod = *tl;

    typmod
}

/*
 * common code for bittypmodout and varbittypmodout
 */
unsafe fn anybit_typmodout(typmod: int32) -> *mut c_char {
    let res: *mut c_char = palloc(64) as *mut c_char;

    if typmod >= 0 {
        snprintf!(res, 64, "(%d)", typmod);
    } else {
        *res = b'\0' as c_char;
    }

    res
}

/*
 * bit_in -
 *	  converts a char string to the internal representation of a bitstring.
 *		  The length is determined by the number of bits required plus
 *		  VARHDRSZ bytes or from atttypmod.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bit_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bit_in);
    let input_string: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    #[cfg(NOT_USED)]
    let typelem: Oid = PG_GETARG_OID(fcinfo, 1);
    let mut atttypmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let escontext: *mut Node = (*fcinfo).context;
    let result: *mut VarBit; /* The resulting bit string			  */
    let mut sp: *mut c_char; /* pointer into the character string  */
    let mut r: *mut uint8; /* pointer into the result */
    let len: c_int; /* Length of the whole data structure */
    let bitlen: c_int; /* Number of bits in the bit string   */
    let slen: c_int; /* Length of the input string		  */
    let bit_not_hex: bool; /* false = hex string  true = bit string */
    let mut bc: c_int;
    /* the C's initializer, never read: both parsing loops set x first */
    #[allow(unused_assignments)]
    let mut x: uint8 = 0;

    /* Check that the first character is a b or an x */
    if *input_string.add(0) == b'b' as c_char || *input_string.add(0) == b'B' as c_char {
        bit_not_hex = true;
        sp = input_string.add(1);
    } else if *input_string.add(0) == b'x' as c_char || *input_string.add(0) == b'X' as c_char {
        bit_not_hex = false;
        sp = input_string.add(1);
    } else {
        /*
         * Otherwise it's binary.  This allows things like cast('1001' as bit)
         * to work transparently.
         */
        bit_not_hex = true;
        sp = input_string;
    }

    /*
     * Determine bitlength from input string.  MaxAllocSize ensures a regular
     * input is small enough, but we must check hex input.
     */
    slen = strlen(sp) as c_int;
    if bit_not_hex {
        bitlen = slen;
    } else {
        if slen > VARBITMAXLEN / 4 {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "bit string length exceeds the maximum allowed (%d)",
                    VARBITMAXLEN
                )
            );
        }
        bitlen = slen.wrapping_mul(4);
    }

    /*
     * Sometimes atttypmod is not supplied. If it is supplied we need to make
     * sure that the bitstring fits.
     */
    if atttypmod <= 0 {
        atttypmod = bitlen;
    } else if bitlen != atttypmod {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_STRING_DATA_LENGTH_MISMATCH),
            errmsg!(
                "bit string length %d does not match type bit(%d)",
                bitlen,
                atttypmod
            )
        );
    }

    len = VARBITTOTALLEN(atttypmod) as c_int;
    /* set to 0 so that *r is always initialised and string is zero-padded */
    result = palloc0(len as Size) as *mut VarBit;
    SET_VARSIZE(result, len as Size);
    *VARBITLEN(result) = atttypmod;

    r = VARBITS(result);
    if bit_not_hex {
        /* Parse the bit representation of the string */
        /* We know it fits, as bitlen was compared to atttypmod */
        x = HIGHBIT as uint8;
        while *sp != 0 {
            if *sp == b'1' as c_char {
                *r |= x;
            } else if *sp != b'0' as c_char {
                ereturn!(
                    escontext,
                    0 as Datum,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!(
                        "\"%.*s\" is not a valid binary digit",
                        pg_mblen_cstr(sp),
                        sp
                    )
                );
            }

            x = (x as c_int >> 1) as uint8;
            if x == 0 {
                x = HIGHBIT as uint8;
                r = r.add(1);
            }
            sp = sp.add(1);
        }
    } else {
        /* Parse the hex representation of the string */
        bc = 0;
        while *sp != 0 {
            if *sp >= b'0' as c_char && *sp <= b'9' as c_char {
                x = (*sp as c_int - b'0' as c_int) as uint8;
            } else if *sp >= b'A' as c_char && *sp <= b'F' as c_char {
                x = ((*sp as c_int - b'A' as c_int) as uint8 as c_int + 10) as uint8;
            } else if *sp >= b'a' as c_char && *sp <= b'f' as c_char {
                x = ((*sp as c_int - b'a' as c_int) as uint8 as c_int + 10) as uint8;
            } else {
                ereturn!(
                    escontext,
                    0 as Datum,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!(
                        "\"%.*s\" is not a valid hexadecimal digit",
                        pg_mblen_cstr(sp),
                        sp
                    )
                );
            }

            if bc != 0 {
                *r |= x;
                r = r.add(1);
                bc = 0;
            } else {
                *r = ((x as c_int) << 4) as uint8;
                bc = 1;
            }
            sp = sp.add(1);
        }
    }

    VarBitPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bit_out(fcinfo: FunctionCallInfo) -> Datum {
    /* #if 1 */
    /* same as varbit output */
    varbit_out(fcinfo)
    /*
     * #else
     *
     * This is how one would print a hex string, in case someone wants to
     * write a formatting function.
     *
     *	VarBit	   *s = PG_GETARG_VARBIT_P(0);
     *	char	   *result,
     *			   *r;
     *	uint8	   *sp;
     *	int			i,
     *				len,
     *				bitlen;
     *
     *	/* Assertion to help catch any bit functions that don't pad correctly */
     *	VARBIT_CORRECTLY_PADDED(s);
     *
     *	bitlen = VARBITLEN(s);
     *	len = (bitlen + 3) / 4;
     *	result = (char *) palloc(len + 2);
     *	sp = VARBITS(s);
     *	r = result;
     *	*r++ = 'X';
     *	/* we cheat by knowing that we store full bytes zero padded */
     *	for (i = 0; i < len; i += 2, sp++)
     *	{
     *		*r++ = HEXDIG((*sp) >> 4);
     *		*r++ = HEXDIG((*sp) & 0xF);
     *	}
     *
     *	/*
     *	 * Go back one step if we printed a hex number that was not part of the
     *	 * bitstring anymore
     *	 */
     *	if (i > len)
     *		r--;
     *	*r = '\0';
     *
     *	PG_RETURN_CSTRING(result);
     * #endif
     */
}

/*
 *		bit_recv			- converts external binary format to bit
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bit_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bit_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    #[cfg(NOT_USED)]
    let typelem: Oid = PG_GETARG_OID(fcinfo, 1);
    let atttypmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let result: *mut VarBit;
    let len: c_int;
    let bitlen: c_int;

    bitlen = pq_getmsgint(buf, size_of::<int32>() as c_int) as c_int;
    if bitlen < 0 || bitlen > VARBITMAXLEN {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("invalid length in external bit string")
        );
    }

    /*
     * Sometimes atttypmod is not supplied. If it is supplied we need to make
     * sure that the bitstring fits.
     */
    if atttypmod > 0 && bitlen != atttypmod {
        ereport!(
            ERROR,
            errcode(ERRCODE_STRING_DATA_LENGTH_MISMATCH),
            errmsg!(
                "bit string length %d does not match type bit(%d)",
                bitlen,
                atttypmod
            )
        );
    }

    len = VARBITTOTALLEN(bitlen) as c_int;
    result = palloc(len as Size) as *mut VarBit;
    SET_VARSIZE(result, len as Size);
    *VARBITLEN(result) = bitlen;

    pq_copymsgbytes(
        buf,
        VARBITS(result) as *mut c_void,
        VARBITBYTES(result) as c_int,
    );

    /* Make sure last byte is correctly zero-padded */
    VARBIT_PAD(result);

    VarBitPGetDatum(result)
}

/*
 *		bit_send			- converts bit to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bit_send(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as varbit_send, so share code */
    varbit_send(fcinfo)
}

/*
 * bit()
 * Converts a bit() type to a specific internal length.
 * len is the bitlength specified in the column definition.
 *
 * If doing implicit cast, raise error when source data is wrong length.
 * If doing explicit cast, silently truncate or zero-pad to specified length.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bit(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bit);
    let arg: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let len: int32 = PG_GETARG_INT32(fcinfo, 1);
    let isExplicit: bool = PG_GETARG_BOOL(fcinfo, 2);
    let result: *mut VarBit;
    let rlen: c_int;

    /* No work if typmod is invalid or supplied data matches it already */
    if len <= 0 || len > VARBITMAXLEN || len == *VARBITLEN(arg) {
        return VarBitPGetDatum(arg);
    }

    if !isExplicit {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_STRING_DATA_LENGTH_MISMATCH),
            errmsg!(
                "bit string length %d does not match type bit(%d)",
                *VARBITLEN(arg),
                len
            )
        );
    }

    rlen = VARBITTOTALLEN(len) as c_int;
    /* set to 0 so that string is zero-padded */
    result = palloc0(rlen as Size) as *mut VarBit;
    SET_VARSIZE(result, rlen as Size);
    *VARBITLEN(result) = len;

    memcpy(
        VARBITS(result) as *mut c_void,
        VARBITS(arg) as *const c_void,
        Min(VARBITBYTES(result), VARBITBYTES(arg)),
    );

    /*
     * Make sure last byte is zero-padded if needed.  This is useless but safe
     * if source data was shorter than target length (we assume the last byte
     * of the source data was itself correctly zero-padded).
     */
    VARBIT_PAD(result);

    VarBitPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bittypmodin(fcinfo: FunctionCallInfo) -> Datum {
    let ta: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

    Int32GetDatum(anybit_typmodin(ta, c"bit".as_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bittypmodout(fcinfo: FunctionCallInfo) -> Datum {
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 0);

    CStringGetDatum(anybit_typmodout(typmod))
}

/*
 * varbit_in -
 *	  converts a string to the internal representation of a bitstring.
 *		This is the same as bit_in except that atttypmod is taken as
 *		the maximum length, not the exact length to force the bitstring to.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn varbit_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(varbit_in);
    let input_string: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    #[cfg(NOT_USED)]
    let typelem: Oid = PG_GETARG_OID(fcinfo, 1);
    let mut atttypmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let escontext: *mut Node = (*fcinfo).context;
    let result: *mut VarBit; /* The resulting bit string			  */
    let mut sp: *mut c_char; /* pointer into the character string  */
    let mut r: *mut uint8; /* pointer into the result */
    let len: c_int; /* Length of the whole data structure */
    let bitlen: c_int; /* Number of bits in the bit string   */
    let slen: c_int; /* Length of the input string		  */
    let bit_not_hex: bool; /* false = hex string  true = bit string */
    let mut bc: c_int;
    /* the C's initializer, never read: both parsing loops set x first */
    #[allow(unused_assignments)]
    let mut x: uint8 = 0;

    /* Check that the first character is a b or an x */
    if *input_string.add(0) == b'b' as c_char || *input_string.add(0) == b'B' as c_char {
        bit_not_hex = true;
        sp = input_string.add(1);
    } else if *input_string.add(0) == b'x' as c_char || *input_string.add(0) == b'X' as c_char {
        bit_not_hex = false;
        sp = input_string.add(1);
    } else {
        bit_not_hex = true;
        sp = input_string;
    }

    /*
     * Determine bitlength from input string.  MaxAllocSize ensures a regular
     * input is small enough, but we must check hex input.
     */
    slen = strlen(sp) as c_int;
    if bit_not_hex {
        bitlen = slen;
    } else {
        if slen > VARBITMAXLEN / 4 {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "bit string length exceeds the maximum allowed (%d)",
                    VARBITMAXLEN
                )
            );
        }
        bitlen = slen.wrapping_mul(4);
    }

    /*
     * Sometimes atttypmod is not supplied. If it is supplied we need to make
     * sure that the bitstring fits.
     */
    if atttypmod <= 0 {
        atttypmod = bitlen;
    } else if bitlen > atttypmod {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_STRING_DATA_RIGHT_TRUNCATION),
            errmsg!("bit string too long for type bit varying(%d)", atttypmod)
        );
    }

    len = VARBITTOTALLEN(bitlen) as c_int;
    /* set to 0 so that *r is always initialised and string is zero-padded */
    result = palloc0(len as Size) as *mut VarBit;
    SET_VARSIZE(result, len as Size);
    *VARBITLEN(result) = Min(bitlen, atttypmod);

    r = VARBITS(result);
    if bit_not_hex {
        /* Parse the bit representation of the string */
        /* We know it fits, as bitlen was compared to atttypmod */
        x = HIGHBIT as uint8;
        while *sp != 0 {
            if *sp == b'1' as c_char {
                *r |= x;
            } else if *sp != b'0' as c_char {
                ereturn!(
                    escontext,
                    0 as Datum,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!(
                        "\"%.*s\" is not a valid binary digit",
                        pg_mblen_cstr(sp),
                        sp
                    )
                );
            }

            x = (x as c_int >> 1) as uint8;
            if x == 0 {
                x = HIGHBIT as uint8;
                r = r.add(1);
            }
            sp = sp.add(1);
        }
    } else {
        /* Parse the hex representation of the string */
        bc = 0;
        while *sp != 0 {
            if *sp >= b'0' as c_char && *sp <= b'9' as c_char {
                x = (*sp as c_int - b'0' as c_int) as uint8;
            } else if *sp >= b'A' as c_char && *sp <= b'F' as c_char {
                x = ((*sp as c_int - b'A' as c_int) as uint8 as c_int + 10) as uint8;
            } else if *sp >= b'a' as c_char && *sp <= b'f' as c_char {
                x = ((*sp as c_int - b'a' as c_int) as uint8 as c_int + 10) as uint8;
            } else {
                ereturn!(
                    escontext,
                    0 as Datum,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!(
                        "\"%.*s\" is not a valid hexadecimal digit",
                        pg_mblen_cstr(sp),
                        sp
                    )
                );
            }

            if bc != 0 {
                *r |= x;
                r = r.add(1);
                bc = 0;
            } else {
                *r = ((x as c_int) << 4) as uint8;
                bc = 1;
            }
            sp = sp.add(1);
        }
    }

    VarBitPGetDatum(result)
}

/*
 * varbit_out -
 *	  Prints the string as bits to preserve length accurately
 *
 * XXX varbit_recv() and hex input to varbit_in() can load a value that this
 * cannot emit.  Consider using hex output for such values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn varbit_out(fcinfo: FunctionCallInfo) -> Datum {
    let s: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let result: *mut c_char;
    let mut r: *mut c_char;
    let mut sp: *mut uint8;
    let mut x: uint8;
    let mut i: c_int;
    let mut k: c_int;
    let len: c_int;

    /* Assertion to help catch any bit functions that don't pad correctly */
    VARBIT_CORRECTLY_PADDED(s);

    len = *VARBITLEN(s);
    result = palloc(len.wrapping_add(1) as Size) as *mut c_char;
    sp = VARBITS(s);
    r = result;
    i = 0;
    while i <= len.wrapping_sub(BITS_PER_BYTE) {
        /* print full bytes */
        x = *sp;
        k = 0;
        while k < BITS_PER_BYTE {
            *r = if IS_HIGHBIT_SET(x as c_char) != 0 {
                b'1' as c_char
            } else {
                b'0' as c_char
            };
            r = r.add(1);
            x = ((x as c_int) << 1) as uint8;
            k += 1;
        }
        i += BITS_PER_BYTE;
        sp = sp.add(1);
    }
    if i < len {
        /* print the last partial byte */
        x = *sp;
        k = i;
        while k < len {
            *r = if IS_HIGHBIT_SET(x as c_char) != 0 {
                b'1' as c_char
            } else {
                b'0' as c_char
            };
            r = r.add(1);
            x = ((x as c_int) << 1) as uint8;
            k += 1;
        }
    }
    *r = b'\0' as c_char;

    CStringGetDatum(result)
}

/*
 *		varbit_recv			- converts external binary format to varbit
 *
 * External format is the bitlen as an int32, then the byte array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn varbit_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(varbit_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    #[cfg(NOT_USED)]
    let typelem: Oid = PG_GETARG_OID(fcinfo, 1);
    let atttypmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let result: *mut VarBit;
    let len: c_int;
    let bitlen: c_int;

    bitlen = pq_getmsgint(buf, size_of::<int32>() as c_int) as c_int;
    if bitlen < 0 || bitlen > VARBITMAXLEN {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("invalid length in external bit string")
        );
    }

    /*
     * Sometimes atttypmod is not supplied. If it is supplied we need to make
     * sure that the bitstring fits.
     */
    if atttypmod > 0 && bitlen > atttypmod {
        ereport!(
            ERROR,
            errcode(ERRCODE_STRING_DATA_RIGHT_TRUNCATION),
            errmsg!("bit string too long for type bit varying(%d)", atttypmod)
        );
    }

    len = VARBITTOTALLEN(bitlen) as c_int;
    result = palloc(len as Size) as *mut VarBit;
    SET_VARSIZE(result, len as Size);
    *VARBITLEN(result) = bitlen;

    pq_copymsgbytes(
        buf,
        VARBITS(result) as *mut c_void,
        VARBITBYTES(result) as c_int,
    );

    /* Make sure last byte is correctly zero-padded */
    VARBIT_PAD(result);

    VarBitPGetDatum(result)
}

/*
 *		varbit_send			- converts varbit to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn varbit_send(fcinfo: FunctionCallInfo) -> Datum {
    let s: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint32(buf.as_mut_ptr(), *VARBITLEN(s) as uint32);
    pq_sendbytes(
        buf.as_mut_ptr(),
        VARBITS(s) as *const c_void,
        VARBITBYTES(s) as c_int,
    );
    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * varbit_support()
 *
 * Planner support function for the varbit() length coercion function.
 *
 * Currently, the only interesting thing we can do is flatten calls that set
 * the new maximum length >= the previous maximum length.  We can ignore the
 * isExplicit argument, since that only affects truncation cases.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn varbit_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestSimplify) {
        let req: *mut SupportRequestSimplify = rawreq as *mut SupportRequestSimplify;
        let expr: *mut FuncExpr = (*req).fcall;
        let typmod: *mut Node;

        Assert!(list_length((*expr).args) >= 2);

        typmod = *lsecond((*expr).args) as *mut Node;

        if IsA(typmod, T_Const) && !(*(typmod as *mut Const)).constisnull {
            let source: *mut Node = *linitial((*expr).args) as *mut Node;
            let new_typmod: int32 = DatumGetInt32((*(typmod as *mut Const)).constvalue);
            let old_max: int32 = exprTypmod(source);
            let new_max: int32 = new_typmod;

            /* Note: varbit() treats typmod 0 as invalid, so we do too */
            if new_max <= 0 || (old_max > 0 && old_max <= new_max) {
                ret = relabel_to_typmod(source, new_typmod);
            }
        }
    }

    PointerGetDatum(ret)
}

/*
 * varbit()
 * Converts a varbit() type to a specific internal length.
 * len is the maximum bitlength specified in the column definition.
 *
 * If doing implicit cast, raise error when source data is too long.
 * If doing explicit cast, silently truncate to max length.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn varbit(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(varbit);
    let arg: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let len: int32 = PG_GETARG_INT32(fcinfo, 1);
    let isExplicit: bool = PG_GETARG_BOOL(fcinfo, 2);
    let result: *mut VarBit;
    let rlen: c_int;

    /* No work if typmod is invalid or supplied data matches it already */
    if len <= 0 || len >= *VARBITLEN(arg) {
        return VarBitPGetDatum(arg);
    }

    if !isExplicit {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_STRING_DATA_RIGHT_TRUNCATION),
            errmsg!("bit string too long for type bit varying(%d)", len)
        );
    }

    rlen = VARBITTOTALLEN(len) as c_int;
    result = palloc(rlen as Size) as *mut VarBit;
    SET_VARSIZE(result, rlen as Size);
    *VARBITLEN(result) = len;

    memcpy(
        VARBITS(result) as *mut c_void,
        VARBITS(arg) as *const c_void,
        VARBITBYTES(result),
    );

    /* Make sure last byte is correctly zero-padded */
    VARBIT_PAD(result);

    VarBitPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn varbittypmodin(fcinfo: FunctionCallInfo) -> Datum {
    let ta: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

    Int32GetDatum(anybit_typmodin(ta, c"varbit".as_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn varbittypmodout(fcinfo: FunctionCallInfo) -> Datum {
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 0);

    CStringGetDatum(anybit_typmodout(typmod))
}

/*
 * Comparison operators
 *
 * We only need one set of comparison operators for bitstrings, as the lengths
 * are stored in the same way for zero-padded and varying bit strings.
 *
 * Note that the standard is not unambiguous about the comparison between
 * zero-padded bit strings and varying bitstrings. If the same value is written
 * into a zero padded bitstring as into a varying bitstring, but the zero
 * padded bitstring has greater length, it will be bigger.
 *
 * Zeros from the beginning of a bitstring cannot simply be ignored, as they
 * may be part of a bit string and may be significant.
 *
 * Note: btree indexes need these routines not to leak memory; therefore,
 * be careful to free working copies of toasted datums.  Most places don't
 * need to be so careful.
 */

/*
 * bit_cmp
 *
 * Compares two bitstrings and returns <0, 0, >0 depending on whether the first
 * string is smaller, equal, or bigger than the second. All bits are considered
 * and additional zero bits may make one string smaller/larger than the other,
 * even if their zero-padded values would be the same.
 */
unsafe fn bit_cmp(arg1: *mut VarBit, arg2: *mut VarBit) -> int32 {
    let bitlen1: c_int;
    let bytelen1: c_int;
    let bitlen2: c_int;
    let bytelen2: c_int;
    let mut cmp: int32;

    bytelen1 = VARBITBYTES(arg1) as c_int;
    bytelen2 = VARBITBYTES(arg2) as c_int;

    cmp = memcmp(
        VARBITS(arg1) as *const c_void,
        VARBITS(arg2) as *const c_void,
        Min(bytelen1, bytelen2) as usize,
    );
    if cmp == 0 {
        bitlen1 = *VARBITLEN(arg1);
        bitlen2 = *VARBITLEN(arg2);
        if bitlen1 != bitlen2 {
            cmp = if bitlen1 < bitlen2 { -1 } else { 1 };
        }
    }
    cmp
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn biteq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let arg2: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 1);
    let result: bool;
    let bitlen1: c_int;
    let bitlen2: c_int;

    bitlen1 = *VARBITLEN(arg1);
    bitlen2 = *VARBITLEN(arg2);

    /* fast path for different-length inputs */
    if bitlen1 != bitlen2 {
        result = false;
    } else {
        result = bit_cmp(arg1, arg2) == 0;
    }

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let arg2: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 1);
    let result: bool;
    let bitlen1: c_int;
    let bitlen2: c_int;

    bitlen1 = *VARBITLEN(arg1);
    bitlen2 = *VARBITLEN(arg2);

    /* fast path for different-length inputs */
    if bitlen1 != bitlen2 {
        result = true;
    } else {
        result = bit_cmp(arg1, arg2) != 0;
    }

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitlt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let arg2: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 1);
    let result: bool;

    result = bit_cmp(arg1, arg2) < 0;

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitle(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let arg2: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 1);
    let result: bool;

    result = bit_cmp(arg1, arg2) <= 0;

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitgt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let arg2: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 1);
    let result: bool;

    result = bit_cmp(arg1, arg2) > 0;

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let arg2: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 1);
    let result: bool;

    result = bit_cmp(arg1, arg2) >= 0;

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitcmp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let arg2: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 1);
    let result: int32;

    result = bit_cmp(arg1, arg2);

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    Int32GetDatum(result)
}

/*
 * bitcat
 * Concatenation of bit strings
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitcat(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let arg2: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 1);

    VarBitPGetDatum(bit_catenate(arg1, arg2))
}

unsafe fn bit_catenate(arg1: *mut VarBit, arg2: *mut VarBit) -> *mut VarBit {
    pg_func!(bit_catenate);
    let result: *mut VarBit;
    let bitlen1: c_int;
    let bitlen2: c_int;
    let bytelen: c_int;
    let bit1pad: c_int;
    let bit2shift: c_int;
    let mut pr: *mut uint8;
    let mut pa: *mut uint8;

    bitlen1 = *VARBITLEN(arg1);
    bitlen2 = *VARBITLEN(arg2);

    if bitlen1 > VARBITMAXLEN.wrapping_sub(bitlen2) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "bit string length exceeds the maximum allowed (%d)",
                VARBITMAXLEN
            )
        );
    }
    bytelen = VARBITTOTALLEN(bitlen1.wrapping_add(bitlen2)) as c_int;

    result = palloc(bytelen as Size) as *mut VarBit;
    SET_VARSIZE(result, bytelen as Size);
    *VARBITLEN(result) = bitlen1.wrapping_add(bitlen2);

    /* Copy the first bitstring in */
    memcpy(
        VARBITS(result) as *mut c_void,
        VARBITS(arg1) as *const c_void,
        VARBITBYTES(arg1),
    );

    /* Copy the second bit string */
    bit1pad = VARBITPAD(arg1) as c_int;
    if bit1pad == 0 {
        memcpy(
            VARBITS(result).add(VARBITBYTES(arg1)) as *mut c_void,
            VARBITS(arg2) as *const c_void,
            VARBITBYTES(arg2),
        );
    } else if bitlen2 > 0 {
        /* We need to shift all the bits to fit */
        bit2shift = BITS_PER_BYTE - bit1pad;
        pr = VARBITS(result).add(VARBITBYTES(arg1)).sub(1);
        pa = VARBITS(arg2);
        while pa < VARBITEND(arg2) {
            *pr = (*pr as c_int | ((*pa as c_int >> bit2shift) & BITMASK)) as uint8;
            pr = pr.add(1);
            if pr < VARBITEND(result) {
                *pr = (((*pa as c_int) << bit1pad) & BITMASK) as uint8;
            }
            pa = pa.add(1);
        }
    }

    /* The pad bits should be already zero at this point */

    result
}

/*
 * bitsubstr
 * retrieve a substring from the bit string.
 * Note, s is 1-based.
 * SQL draft 6.10 9)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitsubstr(fcinfo: FunctionCallInfo) -> Datum {
    VarBitPGetDatum(bitsubstring(
        PG_GETARG_VARBIT_P(fcinfo, 0),
        PG_GETARG_INT32(fcinfo, 1),
        PG_GETARG_INT32(fcinfo, 2),
        false,
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitsubstr_no_len(fcinfo: FunctionCallInfo) -> Datum {
    VarBitPGetDatum(bitsubstring(
        PG_GETARG_VARBIT_P(fcinfo, 0),
        PG_GETARG_INT32(fcinfo, 1),
        -1,
        true,
    ))
}

unsafe fn bitsubstring(
    arg: *mut VarBit,
    s: int32,
    l: int32,
    length_not_specified: bool,
) -> *mut VarBit {
    pg_func!(bitsubstring);
    let result: *mut VarBit;
    let bitlen: c_int;
    let rbitlen: c_int;
    let mut len: c_int;
    let ishift: c_int;
    let mut i: c_int;
    let mut e: int32 = 0;
    let s1: int32;
    let e1: int32;
    let mut r: *mut uint8;
    let mut ps: *mut uint8;

    bitlen = *VARBITLEN(arg);
    s1 = Max(s, 1);
    /* If we do not have an upper bound, use end of string */
    if length_not_specified {
        e1 = bitlen.wrapping_add(1);
    } else if l < 0 {
        /* SQL99 says to throw an error for E < S, i.e., negative length */
        ereport!(
            ERROR,
            errcode(ERRCODE_SUBSTRING_ERROR),
            errmsg!("negative substring length not allowed")
        );
        /* e1 = -1;  silence stupider compilers: unreachable after ERROR */
    } else if pg_add_s32_overflow(s, l, &raw mut e) {
        /*
         * L could be large enough for S + L to overflow, in which case the
         * substring must run to end of string.
         */
        e1 = bitlen.wrapping_add(1);
    } else {
        e1 = Min(e, bitlen.wrapping_add(1));
    }
    if s1 > bitlen || e1 <= s1 {
        /* Need to return a zero-length bitstring */
        len = VARBITTOTALLEN(0) as c_int;
        result = palloc(len as Size) as *mut VarBit;
        SET_VARSIZE(result, len as Size);
        *VARBITLEN(result) = 0;
    } else {
        /*
         * OK, we've got a true substring starting at position s1-1 and ending
         * at position e1-1
         */
        rbitlen = e1.wrapping_sub(s1);
        len = VARBITTOTALLEN(rbitlen) as c_int;
        result = palloc(len as Size) as *mut VarBit;
        SET_VARSIZE(result, len as Size);
        *VARBITLEN(result) = rbitlen;
        /* int -= size_t: computed in size_t and converted back to int */
        len = (len as Size).wrapping_sub((VARHDRSZ as Size).wrapping_add(VARBITHDRSZ)) as c_int;
        /* Are we copying from a byte boundary? */
        if (s1 - 1) % BITS_PER_BYTE == 0 {
            /* Yep, we are copying bytes */
            memcpy(
                VARBITS(result) as *mut c_void,
                VARBITS(arg).offset(((s1 - 1) / BITS_PER_BYTE) as isize) as *const c_void,
                len as usize,
            );
        } else {
            /* Figure out how much we need to shift the sequence by */
            ishift = (s1 - 1) % BITS_PER_BYTE;
            r = VARBITS(result);
            ps = VARBITS(arg).offset(((s1 - 1) / BITS_PER_BYTE) as isize);
            i = 0;
            while i < len {
                *r = (((*ps as c_int) << ishift) & BITMASK) as uint8;
                ps = ps.add(1);
                if ps < VARBITEND(arg) {
                    *r = (*r as c_int | (*ps as c_int >> (BITS_PER_BYTE - ishift))) as uint8;
                }
                r = r.add(1);
                i += 1;
            }
        }

        /* Make sure last byte is correctly zero-padded */
        VARBIT_PAD(result);
    }

    result
}

/*
 * bitoverlay
 *	Replace specified substring of first string with second
 *
 * The SQL standard defines OVERLAY() in terms of substring and concatenation.
 * This code is a direct implementation of what the standard says.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitoverlay(fcinfo: FunctionCallInfo) -> Datum {
    let t1: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let t2: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 1);
    let sp: c_int = PG_GETARG_INT32(fcinfo, 2); /* substring start position */
    let sl: c_int = PG_GETARG_INT32(fcinfo, 3); /* substring length */

    VarBitPGetDatum(bit_overlay(t1, t2, sp, sl))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitoverlay_no_len(fcinfo: FunctionCallInfo) -> Datum {
    let t1: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let t2: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 1);
    let sp: c_int = PG_GETARG_INT32(fcinfo, 2); /* substring start position */
    let sl: c_int;

    sl = *VARBITLEN(t2); /* defaults to length(t2) */
    VarBitPGetDatum(bit_overlay(t1, t2, sp, sl))
}

unsafe fn bit_overlay(t1: *mut VarBit, t2: *mut VarBit, sp: c_int, sl: c_int) -> *mut VarBit {
    pg_func!(bit_overlay);
    let mut result: *mut VarBit;
    let s1: *mut VarBit;
    let s2: *mut VarBit;
    let mut sp_pl_sl: c_int = 0;

    /*
     * Check for possible integer-overflow cases.  For negative sp, throw a
     * "substring length" error because that's what should be expected
     * according to the spec's definition of OVERLAY().
     */
    if sp <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SUBSTRING_ERROR),
            errmsg!("negative substring length not allowed")
        );
    }
    if pg_add_s32_overflow(sp, sl, &raw mut sp_pl_sl) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }

    s1 = bitsubstring(t1, 1, sp - 1, false);
    s2 = bitsubstring(t1, sp_pl_sl, -1, true);
    result = bit_catenate(s1, t2);
    result = bit_catenate(result, s2);

    result
}

/*
 * bit_count
 *
 * Returns the number of bits set in a bit string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bit_bit_count(fcinfo: FunctionCallInfo) -> Datum {
    let arg: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);

    /* the Size length is converted to int for pg_popcount()'s parameter */
    Int64GetDatum(pg_popcount(VARBITS(arg) as *const c_char, VARBITBYTES(arg) as c_int) as int64)
}

/*
 * bitlength, bitoctetlength
 * Return the length of a bit string
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitlength(fcinfo: FunctionCallInfo) -> Datum {
    let arg: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);

    Int32GetDatum(*VARBITLEN(arg))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitoctetlength(fcinfo: FunctionCallInfo) -> Datum {
    let arg: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);

    Int32GetDatum(VARBITBYTES(arg) as int32)
}

/*
 * bit_and
 * perform a logical AND on two bit strings.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bit_and(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bit_and);
    let arg1: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let arg2: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 1);
    let result: *mut VarBit;
    let len: c_int;
    let bitlen1: c_int;
    let bitlen2: c_int;
    let mut i: c_int;
    let mut p1: *mut uint8;
    let mut p2: *mut uint8;
    let mut r: *mut uint8;

    bitlen1 = *VARBITLEN(arg1);
    bitlen2 = *VARBITLEN(arg2);
    if bitlen1 != bitlen2 {
        ereport!(
            ERROR,
            errcode(ERRCODE_STRING_DATA_LENGTH_MISMATCH),
            errmsg!("cannot AND bit strings of different sizes")
        );
    }

    len = VARSIZE(arg1) as c_int;
    result = palloc(len as Size) as *mut VarBit;
    SET_VARSIZE(result, len as Size);
    *VARBITLEN(result) = bitlen1;

    p1 = VARBITS(arg1);
    p2 = VARBITS(arg2);
    r = VARBITS(result);
    i = 0;
    while (i as Size) < VARBITBYTES(arg1) {
        *r = *p1 & *p2;
        r = r.add(1);
        p1 = p1.add(1);
        p2 = p2.add(1);
        i += 1;
    }

    /* Padding is not needed as & of 0 pads is 0 */

    VarBitPGetDatum(result)
}

/*
 * bit_or
 * perform a logical OR on two bit strings.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bit_or(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bit_or);
    let arg1: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let arg2: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 1);
    let result: *mut VarBit;
    let len: c_int;
    let bitlen1: c_int;
    let bitlen2: c_int;
    let mut i: c_int;
    let mut p1: *mut uint8;
    let mut p2: *mut uint8;
    let mut r: *mut uint8;

    bitlen1 = *VARBITLEN(arg1);
    bitlen2 = *VARBITLEN(arg2);
    if bitlen1 != bitlen2 {
        ereport!(
            ERROR,
            errcode(ERRCODE_STRING_DATA_LENGTH_MISMATCH),
            errmsg!("cannot OR bit strings of different sizes")
        );
    }
    len = VARSIZE(arg1) as c_int;
    result = palloc(len as Size) as *mut VarBit;
    SET_VARSIZE(result, len as Size);
    *VARBITLEN(result) = bitlen1;

    p1 = VARBITS(arg1);
    p2 = VARBITS(arg2);
    r = VARBITS(result);
    i = 0;
    while (i as Size) < VARBITBYTES(arg1) {
        *r = *p1 | *p2;
        r = r.add(1);
        p1 = p1.add(1);
        p2 = p2.add(1);
        i += 1;
    }

    /* Padding is not needed as | of 0 pads is 0 */

    VarBitPGetDatum(result)
}

/*
 * bitxor
 * perform a logical XOR on two bit strings.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitxor(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bitxor);
    let arg1: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let arg2: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 1);
    let result: *mut VarBit;
    let len: c_int;
    let bitlen1: c_int;
    let bitlen2: c_int;
    let mut i: c_int;
    let mut p1: *mut uint8;
    let mut p2: *mut uint8;
    let mut r: *mut uint8;

    bitlen1 = *VARBITLEN(arg1);
    bitlen2 = *VARBITLEN(arg2);
    if bitlen1 != bitlen2 {
        ereport!(
            ERROR,
            errcode(ERRCODE_STRING_DATA_LENGTH_MISMATCH),
            errmsg!("cannot XOR bit strings of different sizes")
        );
    }

    len = VARSIZE(arg1) as c_int;
    result = palloc(len as Size) as *mut VarBit;
    SET_VARSIZE(result, len as Size);
    *VARBITLEN(result) = bitlen1;

    p1 = VARBITS(arg1);
    p2 = VARBITS(arg2);
    r = VARBITS(result);
    i = 0;
    while (i as Size) < VARBITBYTES(arg1) {
        *r = *p1 ^ *p2;
        r = r.add(1);
        p1 = p1.add(1);
        p2 = p2.add(1);
        i += 1;
    }

    /* Padding is not needed as ^ of 0 pads is 0 */

    VarBitPGetDatum(result)
}

/*
 * bitnot
 * perform a logical NOT on a bit string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitnot(fcinfo: FunctionCallInfo) -> Datum {
    let arg: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let result: *mut VarBit;
    let mut p: *mut uint8;
    let mut r: *mut uint8;

    result = palloc(VARSIZE(arg)) as *mut VarBit;
    SET_VARSIZE(result, VARSIZE(arg));
    *VARBITLEN(result) = *VARBITLEN(arg);

    p = VARBITS(arg);
    r = VARBITS(result);
    while p < VARBITEND(arg) {
        *r = !(*p as c_int) as uint8;
        r = r.add(1);
        p = p.add(1);
    }

    /* Must zero-pad the result, because extra bits are surely 1's here */
    VARBIT_PAD_LAST(result, r);

    VarBitPGetDatum(result)
}

/*
 * bitshiftleft
 * do a left shift (i.e. towards the beginning of the string)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitshiftleft(fcinfo: FunctionCallInfo) -> Datum {
    let arg: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let mut shft: int32 = PG_GETARG_INT32(fcinfo, 1);
    let result: *mut VarBit;
    let byte_shift: c_int;
    let ishift: c_int;
    let len: c_int;
    let mut p: *mut uint8;
    let mut r: *mut uint8;

    /* Negative shift is a shift to the right */
    if shft < 0 {
        /* Prevent integer overflow in negation */
        if shft < -VARBITMAXLEN {
            shft = -VARBITMAXLEN;
        }
        return DirectFunctionCall2(bitshiftright, VarBitPGetDatum(arg), Int32GetDatum(-shft));
    }

    result = palloc(VARSIZE(arg)) as *mut VarBit;
    SET_VARSIZE(result, VARSIZE(arg));
    *VARBITLEN(result) = *VARBITLEN(arg);
    r = VARBITS(result);

    /* If we shifted all the bits out, return an all-zero string */
    if shft >= *VARBITLEN(arg) {
        MemSet(r, 0, VARBITBYTES(arg));
        return VarBitPGetDatum(result);
    }

    byte_shift = shft / BITS_PER_BYTE;
    ishift = shft % BITS_PER_BYTE;
    p = VARBITS(arg).offset(byte_shift as isize);

    if ishift == 0 {
        /* Special case: we can do a memcpy */
        len = VARBITBYTES(arg).wrapping_sub(byte_shift as Size) as c_int;
        memcpy(r as *mut c_void, p as *const c_void, len as usize);
        MemSet(r.offset(len as isize), 0, byte_shift as Size);
    } else {
        while p < VARBITEND(arg) {
            *r = ((*p as c_int) << ishift) as uint8;
            p = p.add(1);
            if p < VARBITEND(arg) {
                *r = (*r as c_int | (*p as c_int >> (BITS_PER_BYTE - ishift))) as uint8;
            }
            r = r.add(1);
        }
        while r < VARBITEND(result) {
            *r = 0;
            r = r.add(1);
        }
    }

    /* The pad bits should be already zero at this point */

    VarBitPGetDatum(result)
}

/*
 * bitshiftright
 * do a right shift (i.e. towards the end of the string)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitshiftright(fcinfo: FunctionCallInfo) -> Datum {
    let arg: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let mut shft: int32 = PG_GETARG_INT32(fcinfo, 1);
    let result: *mut VarBit;
    let byte_shift: c_int;
    let ishift: c_int;
    let len: c_int;
    let mut p: *mut uint8;
    let mut r: *mut uint8;

    /* Negative shift is a shift to the left */
    if shft < 0 {
        /* Prevent integer overflow in negation */
        if shft < -VARBITMAXLEN {
            shft = -VARBITMAXLEN;
        }
        return DirectFunctionCall2(bitshiftleft, VarBitPGetDatum(arg), Int32GetDatum(-shft));
    }

    result = palloc(VARSIZE(arg)) as *mut VarBit;
    SET_VARSIZE(result, VARSIZE(arg));
    *VARBITLEN(result) = *VARBITLEN(arg);
    r = VARBITS(result);

    /* If we shifted all the bits out, return an all-zero string */
    if shft >= *VARBITLEN(arg) {
        MemSet(r, 0, VARBITBYTES(arg));
        return VarBitPGetDatum(result);
    }

    byte_shift = shft / BITS_PER_BYTE;
    ishift = shft % BITS_PER_BYTE;
    p = VARBITS(arg);

    /* Set the first part of the result to 0 */
    MemSet(r, 0, byte_shift as Size);
    r = r.offset(byte_shift as isize);

    if ishift == 0 {
        /* Special case: we can do a memcpy */
        len = VARBITBYTES(arg).wrapping_sub(byte_shift as Size) as c_int;
        memcpy(r as *mut c_void, p as *const c_void, len as usize);
        r = r.offset(len as isize);
    } else {
        if r < VARBITEND(result) {
            *r = 0; /* initialize first byte */
        }
        while r < VARBITEND(result) {
            *r = (*r as c_int | (*p as c_int >> ishift)) as uint8;
            r = r.add(1);
            if r < VARBITEND(result) {
                *r = (((*p as c_int) << (BITS_PER_BYTE - ishift)) & BITMASK) as uint8;
            }
            p = p.add(1);
        }
    }

    /* We may have shifted 1's into the pad bits, so fix that */
    VARBIT_PAD_LAST(result, r);

    VarBitPGetDatum(result)
}

/*
 * This is not defined in any standard. We retain the natural ordering of
 * bits here, as it just seems more intuitive.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitfromint4(fcinfo: FunctionCallInfo) -> Datum {
    let a: int32 = PG_GETARG_INT32(fcinfo, 0);
    let mut typmod: int32 = PG_GETARG_INT32(fcinfo, 1);
    let result: *mut VarBit;
    let mut r: *mut uint8;
    let rlen: c_int;
    let mut destbitsleft: c_int;
    let mut srcbitsleft: c_int;

    if typmod <= 0 || typmod > VARBITMAXLEN {
        typmod = 1; /* default bit length */
    }

    rlen = VARBITTOTALLEN(typmod) as c_int;
    result = palloc(rlen as Size) as *mut VarBit;
    SET_VARSIZE(result, rlen as Size);
    *VARBITLEN(result) = typmod;

    r = VARBITS(result);
    destbitsleft = typmod;
    srcbitsleft = 32;
    /* drop any input bits that don't fit */
    srcbitsleft = Min(srcbitsleft, destbitsleft);
    /* sign-fill any excess bytes in output */
    while destbitsleft >= srcbitsleft + 8 {
        *r = (if a < 0 { BITMASK } else { 0 }) as uint8;
        r = r.add(1);
        destbitsleft -= 8;
    }
    /* store first fractional byte */
    if destbitsleft > srcbitsleft {
        let mut val: c_uint = (a >> (destbitsleft - 8)) as c_uint;

        /* Force sign-fill in case the compiler implements >> as zero-fill */
        if a < 0 {
            val |= (-1 as c_int as c_uint) << (srcbitsleft + 8 - destbitsleft);
        }
        *r = (val & BITMASK as c_uint) as uint8;
        r = r.add(1);
        destbitsleft -= 8;
    }
    /* Now srcbitsleft and destbitsleft are the same, need not track both */
    /* store whole bytes */
    while destbitsleft >= 8 {
        *r = ((a >> (destbitsleft - 8)) & BITMASK) as uint8;
        r = r.add(1);
        destbitsleft -= 8;
    }
    /* store last fractional byte */
    if destbitsleft > 0 {
        *r = ((a << (8 - destbitsleft)) & BITMASK) as uint8;
    }

    VarBitPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bittoint4(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bittoint4);
    let arg: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let mut result: uint32;
    let mut r: *mut uint8;

    /* Check that the bit string is not too long */
    if *VARBITLEN(arg) as Size > size_of::<uint32>() * BITS_PER_BYTE as Size {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }

    result = 0;
    r = VARBITS(arg);
    while r < VARBITEND(arg) {
        result <<= BITS_PER_BYTE;
        result |= *r as uint32;
        r = r.add(1);
    }
    /* Now shift the result to take account of the padding at the end */
    result >>= VARBITPAD(arg);

    Int32GetDatum(result as int32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitfromint8(fcinfo: FunctionCallInfo) -> Datum {
    let a: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut typmod: int32 = PG_GETARG_INT32(fcinfo, 1);
    let result: *mut VarBit;
    let mut r: *mut uint8;
    let rlen: c_int;
    let mut destbitsleft: c_int;
    let mut srcbitsleft: c_int;

    if typmod <= 0 || typmod > VARBITMAXLEN {
        typmod = 1; /* default bit length */
    }

    rlen = VARBITTOTALLEN(typmod) as c_int;
    result = palloc(rlen as Size) as *mut VarBit;
    SET_VARSIZE(result, rlen as Size);
    *VARBITLEN(result) = typmod;

    r = VARBITS(result);
    destbitsleft = typmod;
    srcbitsleft = 64;
    /* drop any input bits that don't fit */
    srcbitsleft = Min(srcbitsleft, destbitsleft);
    /* sign-fill any excess bytes in output */
    while destbitsleft >= srcbitsleft + 8 {
        *r = (if a < 0 { BITMASK } else { 0 }) as uint8;
        r = r.add(1);
        destbitsleft -= 8;
    }
    /* store first fractional byte */
    if destbitsleft > srcbitsleft {
        let mut val: c_uint = (a >> (destbitsleft - 8)) as c_uint;

        /* Force sign-fill in case the compiler implements >> as zero-fill */
        if a < 0 {
            val |= (-1 as c_int as c_uint) << (srcbitsleft + 8 - destbitsleft);
        }
        *r = (val & BITMASK as c_uint) as uint8;
        r = r.add(1);
        destbitsleft -= 8;
    }
    /* Now srcbitsleft and destbitsleft are the same, need not track both */
    /* store whole bytes */
    while destbitsleft >= 8 {
        *r = ((a >> (destbitsleft - 8)) & BITMASK as int64) as uint8;
        r = r.add(1);
        destbitsleft -= 8;
    }
    /* store last fractional byte */
    if destbitsleft > 0 {
        *r = ((a << (8 - destbitsleft)) & BITMASK as int64) as uint8;
    }

    VarBitPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bittoint8(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bittoint8);
    let arg: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let mut result: uint64;
    let mut r: *mut uint8;

    /* Check that the bit string is not too long */
    if *VARBITLEN(arg) as Size > size_of::<uint64>() * BITS_PER_BYTE as Size {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }

    result = 0;
    r = VARBITS(arg);
    while r < VARBITEND(arg) {
        result <<= BITS_PER_BYTE;
        result |= *r as uint64;
        r = r.add(1);
    }
    /* Now shift the result to take account of the padding at the end */
    result >>= VARBITPAD(arg);

    Int64GetDatum(result as int64)
}

/*
 * Determines the position of S2 in the bitstring S1 (1-based string).
 * If S2 does not appear in S1 this function returns 0.
 * If S2 is of length 0 this function returns 1.
 * Compatible in usage with POSITION() functions for other data types.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitposition(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let substr: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 1);
    let substr_length: c_int;
    let str_length: c_int;
    let mut i: c_int;
    let mut is: c_int;
    let mut s: *mut uint8; /* pointer into substring */
    let mut p: *mut uint8; /* pointer into str */
    let mut cmp: uint8; /* shifted substring byte to compare */
    let mut mask1: uint8; /* mask for substring byte shifted right */
    let mut mask2: uint8; /* mask for substring byte shifted left */
    let end_mask: uint8; /* pad mask for last substring byte */
    let str_mask: uint8; /* pad mask for last string byte */
    let mut is_match: bool;

    /* Get the substring length */
    substr_length = *VARBITLEN(substr);
    str_length = *VARBITLEN(str);

    /* String has zero length or substring longer than string, return 0 */
    if (str_length == 0) || (substr_length > str_length) {
        return Int32GetDatum(0);
    }

    /* zero-length substring means return 1 */
    if substr_length == 0 {
        return Int32GetDatum(1);
    }

    /* Initialise the padding masks */
    end_mask = (BITMASK << VARBITPAD(substr)) as uint8;
    str_mask = (BITMASK << VARBITPAD(str)) as uint8;
    i = 0;
    while (i as Size)
        < VARBITBYTES(str)
            .wrapping_sub(VARBITBYTES(substr))
            .wrapping_add(1)
    {
        is = 0;
        while is < BITS_PER_BYTE {
            is_match = true;
            p = VARBITS(str).offset(i as isize);
            mask1 = (BITMASK >> is) as uint8;
            mask2 = !(mask1 as c_int) as uint8;
            s = VARBITS(substr);
            while is_match && s < VARBITEND(substr) {
                cmp = (*s as c_int >> is) as uint8;
                if s == VARBITEND(substr).sub(1) {
                    mask1 = (mask1 as c_int & (end_mask as c_int >> is)) as uint8;
                    if p == VARBITEND(str).sub(1) {
                        /* Check that there is enough of str left */
                        if (mask1 as c_int & !(str_mask as c_int)) != 0 {
                            is_match = false;
                            break;
                        }
                        mask1 &= str_mask;
                    }
                }
                is_match = ((cmp as c_int ^ *p as c_int) & mask1 as c_int) == 0;
                if !is_match {
                    break;
                }
                /* Move on to the next byte */
                p = p.add(1);
                if p == VARBITEND(str) {
                    mask2 = ((end_mask as c_int) << (BITS_PER_BYTE - is)) as uint8;
                    is_match = mask2 == 0;
                    /*
                     * #if 0
                     * elog(DEBUG4, "S. %d %d em=%2x sm=%2x r=%d",
                     *		 i, is, end_mask, mask2, is_match);
                     * #endif
                     */
                    break;
                }
                cmp = ((*s as c_int) << (BITS_PER_BYTE - is)) as uint8;
                if s == VARBITEND(substr).sub(1) {
                    mask2 =
                        (mask2 as c_int & ((end_mask as c_int) << (BITS_PER_BYTE - is))) as uint8;
                    if p == VARBITEND(str).sub(1) {
                        if (mask2 as c_int & !(str_mask as c_int)) != 0 {
                            is_match = false;
                            break;
                        }
                        mask2 &= str_mask;
                    }
                }
                is_match = ((cmp as c_int ^ *p as c_int) & mask2 as c_int) == 0;
                s = s.add(1);
            }
            /* Have we found a match? */
            if is_match {
                return Int32GetDatum(i * BITS_PER_BYTE + is + 1);
            }
            is += 1;
        }
        i += 1;
    }
    Int32GetDatum(0)
}

/*
 * bitsetbit
 *
 * Given an instance of type 'bit' creates a new one with
 * the Nth bit set to the given value.
 *
 * The bit location is specified left-to-right in a zero-based fashion
 * consistent with the other get_bit and set_bit functions, but
 * inconsistent with the standard substring, position, overlay functions
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitsetbit(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bitsetbit);
    let arg1: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let n: int32 = PG_GETARG_INT32(fcinfo, 1);
    let newBit: int32 = PG_GETARG_INT32(fcinfo, 2);
    let result: *mut VarBit;
    let len: c_int;
    let bitlen: c_int;
    let r: *mut uint8;
    let p: *mut uint8;
    let byteNo: c_int;
    let bitNo: c_int;

    bitlen = *VARBITLEN(arg1);
    if n < 0 || n >= bitlen {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!(
                "bit index %d out of valid range (0..%d)",
                n,
                bitlen.wrapping_sub(1)
            )
        );
    }

    /*
     * sanity check!
     */
    if newBit != 0 && newBit != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("new bit must be 0 or 1")
        );
    }

    len = VARSIZE(arg1) as c_int;
    result = palloc(len as Size) as *mut VarBit;
    SET_VARSIZE(result, len as Size);
    *VARBITLEN(result) = bitlen;

    p = VARBITS(arg1);
    r = VARBITS(result);

    memcpy(r as *mut c_void, p as *const c_void, VARBITBYTES(arg1));

    byteNo = n / BITS_PER_BYTE;
    bitNo = BITS_PER_BYTE - 1 - (n % BITS_PER_BYTE);

    /*
     * Update the byte.
     */
    if newBit == 0 {
        *r.offset(byteNo as isize) = (*r.offset(byteNo as isize) as c_int & !(1 << bitNo)) as uint8;
    } else {
        *r.offset(byteNo as isize) = (*r.offset(byteNo as isize) as c_int | (1 << bitNo)) as uint8;
    }

    VarBitPGetDatum(result)
}

/*
 * bitgetbit
 *
 * returns the value of the Nth bit of a bit array (0 or 1).
 *
 * The bit location is specified left-to-right in a zero-based fashion
 * consistent with the other get_bit and set_bit functions, but
 * inconsistent with the standard substring, position, overlay functions
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitgetbit(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bitgetbit);
    let arg1: *mut VarBit = PG_GETARG_VARBIT_P(fcinfo, 0);
    let n: int32 = PG_GETARG_INT32(fcinfo, 1);
    let bitlen: c_int;
    let p: *mut uint8;
    let byteNo: c_int;
    let bitNo: c_int;

    bitlen = *VARBITLEN(arg1);
    if n < 0 || n >= bitlen {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!(
                "bit index %d out of valid range (0..%d)",
                n,
                bitlen.wrapping_sub(1)
            )
        );
    }

    p = VARBITS(arg1);

    byteNo = n / BITS_PER_BYTE;
    bitNo = BITS_PER_BYTE - 1 - (n % BITS_PER_BYTE);

    if (*p.offset(byteNo as isize) as c_int & (1 << bitNo)) != 0 {
        Int32GetDatum(1)
    } else {
        Int32GetDatum(0)
    }
}

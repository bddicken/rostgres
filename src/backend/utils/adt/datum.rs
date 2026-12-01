/*-------------------------------------------------------------------------
 *
 * datum.rs
 *	  POSTGRES Datum (abstract data type) manipulation routines.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/datum.rs
 *
 * Ported from datum.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * In the implementation of these routines we assume the following:
 *
 * A) if a type is "byVal" then all the information is stored in the
 * Datum itself (i.e. no pointers involved!). In this case the
 * length of the type is always greater than zero and not more than
 * "sizeof(Datum)"
 *
 * B) if a type is not "byVal" and it has a fixed length (typlen > 0),
 * then the "Datum" always contains a pointer to a stream of bytes.
 * The number of significant bytes are always equal to the typlen.
 *
 * C) if a type is not "byVal" and has typlen == -1,
 * then the "Datum" always points to a "varlena".
 * This varlena structure has information about the actual length of this
 * particular instance of the type and about its value.
 *
 * D) if a type is not "byVal" and has typlen == -2,
 * then the "Datum" always points to a null-terminated C string.
 *
 * Note that we do not treat "toasted" datums specially; therefore what
 * will be copied or compared is the compressed data or toast reference.
 * An exception is made for datumCopy() of an expanded object, however,
 * because most callers expect to get a simple contiguous (and pfree'able)
 * result from datumCopy().  See also datumTransfer().
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy, strlen};
use pg_sys::*;

pg_check_decl!(datumGetSize(_, _, _));
pg_check_decl!(datumCopy(_, _, _));
pg_check_decl!(datumTransfer(_, _, _));
pg_check_decl!(datumIsEqual(_, _, _, _));
pg_check_decl!(datum_image_eq(_, _, _, _));
pg_check_decl!(datum_image_hash(_, _, _));
pg_check_decl!(btequalimage(_));
pg_check_decl!(datumEstimateSpace(_, _, _, _));
pg_check_decl!(datumSerialize(_, _, _, _, _));
pg_check_decl!(datumRestore(_, _));

/*
 * The case labels "sizeof(char)", "sizeof(int16)" and "sizeof(int32)" of the
 * switches on typLen below.  A case label is converted to the type of the
 * controlling expression, int.
 */
const SIZEOF_CHAR: c_int = size_of::<c_char>() as c_int;
const SIZEOF_INT16: c_int = size_of::<int16>() as c_int;
const SIZEOF_INT32: c_int = size_of::<int32>() as c_int;

/*-------------------------------------------------------------------------
 * datumGetSize
 *
 * Find the "real" size of a datum, given the datum value,
 * whether it is a "by value", and the declared type length.
 * (For TOAST pointer datums, this is the size of the pointer datum.)
 *
 * This is essentially an out-of-line version of the att_addlength_datum()
 * macro in access/tupmacs.h.  We do a tad more error checking though.
 *-------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datumGetSize(value: Datum, typByVal: bool, typLen: c_int) -> Size {
    pg_func!(datumGetSize);
    let size: Size;

    if typByVal {
        /* Pass-by-value types are always fixed-length */
        Assert!(typLen > 0 && typLen as usize <= size_of::<Datum>());
        size = typLen as Size;
    } else {
        if typLen > 0 {
            /* Fixed-length pass-by-ref type */
            size = typLen as Size;
        } else if typLen == -1 {
            /* It is a varlena datatype */
            let s: *mut varlena = DatumGetPointer(value) as *mut varlena;

            if s.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATA_EXCEPTION),
                    errmsg!("invalid Datum pointer")
                );
            }

            size = VARSIZE_ANY(s);
        } else if typLen == -2 {
            /* It is a cstring datatype */
            let s: *mut c_char = DatumGetPointer(value) as *mut c_char;

            if s.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATA_EXCEPTION),
                    errmsg!("invalid Datum pointer")
                );
            }

            size = strlen(s).wrapping_add(1);
        } else {
            elog!(ERROR, "invalid typLen: %d", typLen);
            /* size = 0; -- keep compiler quiet: elog(ERROR) does not return */
        }
    }

    size
}

/*-------------------------------------------------------------------------
 * datumCopy
 *
 * Make a copy of a non-NULL datum.
 *
 * If the datatype is pass-by-reference, memory is obtained with palloc().
 *
 * If the value is a reference to an expanded object, we flatten into memory
 * obtained with palloc().  We need to copy because one of the main uses of
 * this function is to copy a datum out of a transient memory context that's
 * about to be destroyed, and the expanded object is probably in a child
 * context that will also go away.  Moreover, many callers assume that the
 * result is a single pfree-able chunk.
 *-------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datumCopy(value: Datum, typByVal: bool, typLen: c_int) -> Datum {
    let res: Datum;

    if typByVal {
        res = value;
    } else if typLen == -1 {
        /* It is a varlena datatype */
        let vl: *mut varlena = DatumGetPointer(value) as *mut varlena;

        if VARATT_IS_EXTERNAL_EXPANDED(vl) {
            /* Flatten into the caller's memory context */
            let eoh: *mut ExpandedObjectHeader = DatumGetEOHP(value);
            let resultsize: Size;
            let resultptr: *mut c_char;

            resultsize = EOH_get_flat_size(eoh);
            resultptr = palloc(resultsize) as *mut c_char;
            EOH_flatten_into(eoh, resultptr as *mut c_void, resultsize);
            res = PointerGetDatum(resultptr);
        } else {
            /* Otherwise, just copy the varlena datum verbatim */
            let realSize: Size;
            let resultptr: *mut c_char;

            realSize = VARSIZE_ANY(vl);
            resultptr = palloc(realSize) as *mut c_char;
            memcpy(resultptr as *mut c_void, vl as *const c_void, realSize);
            res = PointerGetDatum(resultptr);
        }
    } else {
        /* Pass by reference, but not varlena, so not toasted */
        let realSize: Size;
        let resultptr: *mut c_char;

        realSize = datumGetSize(value, typByVal, typLen);

        resultptr = palloc(realSize) as *mut c_char;
        memcpy(
            resultptr as *mut c_void,
            DatumGetPointer(value) as *const c_void,
            realSize,
        );
        res = PointerGetDatum(resultptr);
    }
    res
}

/*-------------------------------------------------------------------------
 * datumTransfer
 *
 * Transfer a non-NULL datum into the current memory context.
 *
 * This is equivalent to datumCopy() except when the datum is a read-write
 * pointer to an expanded object.  In that case we merely reparent the object
 * into the current context, and return its standard R/W pointer (in case the
 * given one is a transient pointer of shorter lifespan).
 *-------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datumTransfer(mut value: Datum, typByVal: bool, typLen: c_int) -> Datum {
    if !typByVal && typLen == -1 && VARATT_IS_EXTERNAL_EXPANDED_RW(DatumGetPointer(value)) {
        value = TransferExpandedObject(value, CurrentMemoryContext);
    } else {
        value = datumCopy(value, typByVal, typLen);
    }
    value
}

/*-------------------------------------------------------------------------
 * datumIsEqual
 *
 * Return true if two datums are equal, false otherwise
 *
 * NOTE: XXX!
 * We just compare the bytes of the two values, one by one.
 * This routine will return false if there are 2 different
 * representations of the same value (something along the lines
 * of say the representation of zero in one's complement arithmetic).
 * Also, it will probably not give the answer you want if either
 * datum has been "toasted".
 *
 * Do not try to make this any smarter than it currently is with respect
 * to "toasted" datums, because some of the callers could be working in the
 * context of an aborted transaction.
 *-------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datumIsEqual(
    value1: Datum,
    value2: Datum,
    typByVal: bool,
    typLen: c_int,
) -> bool {
    let res: bool;

    if typByVal {
        /*
         * just compare the two datums. NOTE: just comparing "len" bytes will
         * not do the work, because we do not know how these bytes are aligned
         * inside the "Datum".  We assume instead that any given datatype is
         * consistent about how it fills extraneous bits in the Datum.
         */
        res = value1 == value2;
    } else {
        let size1: Size;
        let size2: Size;
        let s1: *mut c_char;
        let s2: *mut c_char;

        /*
         * Compare the bytes pointed by the pointers stored in the datums.
         */
        size1 = datumGetSize(value1, typByVal, typLen);
        size2 = datumGetSize(value2, typByVal, typLen);
        if size1 != size2 {
            return false;
        }
        s1 = DatumGetPointer(value1) as *mut c_char;
        s2 = DatumGetPointer(value2) as *mut c_char;
        res = memcmp(s1 as *const c_void, s2 as *const c_void, size1) == 0;
    }
    res
}

/*-------------------------------------------------------------------------
 * datum_image_eq
 *
 * Compares two datums for identical contents when coerced to a signed integer
 * of typLen bytes.  Return true if the two datums are equal, false otherwise.
 *
 * The coercion is required as we're not always careful to use the correct
 * PG_RETURN_* macro.  If we didn't do this, a Datum that's been formed and
 * deformed into a tuple may not have the same signed representation as the
 * other datum value.
 *-------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datum_image_eq(
    value1: Datum,
    value2: Datum,
    typByVal: bool,
    typLen: c_int,
) -> bool {
    pg_func!(datum_image_eq);
    let len1: Size;
    let len2: Size;
    /* the C's initializer; every branch below assigns or does not return */
    #[allow(unused_assignments)]
    let mut result: bool = true;

    if typByVal {
        match typLen {
            SIZEOF_CHAR => {
                result = DatumGetChar(value1) == DatumGetChar(value2);
            }
            SIZEOF_INT16 => {
                result = DatumGetInt16(value1) == DatumGetInt16(value2);
            }
            SIZEOF_INT32 => {
                result = DatumGetInt32(value1) == DatumGetInt32(value2);
            }
            _ => {
                result = value1 == value2;
            }
        }
    } else if typLen > 0 {
        result = memcmp(
            DatumGetPointer(value1) as *const c_void,
            DatumGetPointer(value2) as *const c_void,
            typLen as usize,
        ) == 0;
    } else if typLen == -1 {
        len1 = toast_raw_datum_size(value1);
        len2 = toast_raw_datum_size(value2);
        /* No need to de-toast if lengths don't match. */
        if len1 != len2 {
            result = false;
        } else {
            let arg1val: *mut varlena;
            let arg2val: *mut varlena;

            arg1val = PG_DETOAST_DATUM_PACKED(value1);
            arg2val = PG_DETOAST_DATUM_PACKED(value2);

            /* Size - int32 is computed in Size */
            result = memcmp(
                VARDATA_ANY(arg1val) as *const c_void,
                VARDATA_ANY(arg2val) as *const c_void,
                len1.wrapping_sub(VARHDRSZ as Size),
            ) == 0;

            /* Only free memory if it's a copy made here. */
            if arg1val as Pointer != DatumGetPointer(value1) {
                pfree(arg1val as *mut c_void);
            }
            if arg2val as Pointer != DatumGetPointer(value2) {
                pfree(arg2val as *mut c_void);
            }
        }
    } else if typLen == -2 {
        let s1: *mut c_char;
        let s2: *mut c_char;

        /* Compare cstring datums */
        s1 = DatumGetCString(value1);
        s2 = DatumGetCString(value2);
        len1 = strlen(s1).wrapping_add(1);
        len2 = strlen(s2).wrapping_add(1);
        if len1 != len2 {
            return false;
        }
        result = memcmp(s1 as *const c_void, s2 as *const c_void, len1) == 0;
    } else {
        elog!(ERROR, "unexpected typLen: %d", typLen);
    }

    result
}

/*-------------------------------------------------------------------------
 * datum_image_hash
 *
 * Generate a hash value based on the binary representation of 'value' when
 * represented as a signed integer of typLen bytes.  Most use cases will want
 * to use the hash function specific to the Datum's type, however, some corner
 * cases require generating a hash value based on the actual bits rather than
 * the logical value.
 *-------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datum_image_hash(
    mut value: Datum,
    typByVal: bool,
    typLen: c_int,
) -> uint32 {
    pg_func!(datum_image_hash);
    let len: Size;
    let result: uint32;

    if typByVal {
        match typLen {
            SIZEOF_CHAR => {
                value = CharGetDatum(DatumGetChar(value));
            }
            SIZEOF_INT16 => {
                value = Int16GetDatum(DatumGetInt16(value));
            }
            SIZEOF_INT32 => {
                value = Int32GetDatum(DatumGetInt32(value));
            }
            /* Nothing needs done for 64-bit types */
            _ => {}
        }

        result = hash_bytes(
            &raw const value as *const c_uchar,
            size_of::<Datum>() as c_int,
        );
    } else if typLen > 0 {
        result = hash_bytes(DatumGetPointer(value) as *const c_uchar, typLen);
    } else if typLen == -1 {
        let val: *mut varlena;

        len = toast_raw_datum_size(value);

        val = PG_DETOAST_DATUM_PACKED(value);

        /* Size - int32 is computed in Size, then converted to int */
        result = hash_bytes(
            VARDATA_ANY(val) as *const c_uchar,
            len.wrapping_sub(VARHDRSZ as Size) as c_int,
        );

        /* Only free memory if it's a copy made here. */
        if val as Pointer != DatumGetPointer(value) {
            pfree(val as *mut c_void);
        }
    } else if typLen == -2 {
        let s: *mut c_char;

        s = DatumGetCString(value);
        len = strlen(s).wrapping_add(1);

        result = hash_bytes(s as *const c_uchar, len as c_int);
    } else {
        elog!(ERROR, "unexpected typLen: %d", typLen);
        /* result = 0; -- keep compiler quiet: elog(ERROR) does not return */
    }

    result
}

/*-------------------------------------------------------------------------
 * btequalimage
 *
 * Generic "equalimage" support function.
 *
 * B-Tree operator classes whose equality function could safely be replaced by
 * datum_image_eq() in all cases can use this as their "equalimage" support
 * function.
 *
 * Currently, we unconditionally assume that any B-Tree operator class that
 * registers btequalimage as its support function 4 must be able to safely use
 * optimizations like deduplication (i.e. we return true unconditionally).  If
 * it ever proved necessary to rescind support for an operator class, we could
 * do that in a targeted fashion by doing something with the opcintype
 * argument.
 *-------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn btequalimage(fcinfo: FunctionCallInfo) -> Datum {
    #[cfg(NOT_USED)]
    let opcintype: Oid = PG_GETARG_OID(fcinfo, 0);

    BoolGetDatum(true)
}

/*-------------------------------------------------------------------------
 * datumEstimateSpace
 *
 * Compute the amount of space that datumSerialize will require for a
 * particular Datum.
 *-------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datumEstimateSpace(
    value: Datum,
    isnull: bool,
    typByVal: bool,
    typLen: c_int,
) -> Size {
    let mut sz: Size = size_of::<c_int>();

    if !isnull {
        /* no need to use add_size, can't overflow */
        if typByVal {
            sz = sz.wrapping_add(size_of::<Datum>());
        } else if typLen == -1 && VARATT_IS_EXTERNAL_EXPANDED(DatumGetPointer(value)) {
            /* Expanded objects need to be flattened, see comment below */
            sz = sz.wrapping_add(EOH_get_flat_size(DatumGetEOHP(value)));
        } else {
            sz = sz.wrapping_add(datumGetSize(value, typByVal, typLen));
        }
    }

    sz
}

/*-------------------------------------------------------------------------
 * datumSerialize
 *
 * Serialize a possibly-NULL datum into caller-provided storage.
 *
 * Note: "expanded" objects are flattened so as to produce a self-contained
 * representation, but other sorts of toast pointers are transferred as-is.
 * This is because the intended use of this function is to pass the value
 * to another process within the same database server.  The other process
 * could not access an "expanded" object within this process's memory, but
 * we assume it can dereference the same TOAST pointers this one can.
 *
 * The format is as follows: first, we write a 4-byte header word, which
 * is either the length of a pass-by-reference datum, -1 for a
 * pass-by-value datum, or -2 for a NULL.  If the value is NULL, nothing
 * further is written.  If it is pass-by-value, sizeof(Datum) bytes
 * follow.  Otherwise, the number of bytes indicated by the header word
 * follow.  The caller is responsible for ensuring that there is enough
 * storage to store the number of bytes that will be written; use
 * datumEstimateSpace() to find out how many will be needed.
 * *start_address is updated to point to the byte immediately following
 * those written.
 *-------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datumSerialize(
    value: Datum,
    isnull: bool,
    typByVal: bool,
    typLen: c_int,
    start_address: *mut *mut c_char,
) {
    let mut eoh: *mut ExpandedObjectHeader = null_mut();
    let header: c_int;

    /* Write header word. */
    if isnull {
        header = -2;
    } else if typByVal {
        header = -1;
    } else if typLen == -1 && VARATT_IS_EXTERNAL_EXPANDED(DatumGetPointer(value)) {
        eoh = DatumGetEOHP(value);
        /* Size converted to int on assignment */
        header = EOH_get_flat_size(eoh) as c_int;
    } else {
        /* Size converted to int on assignment */
        header = datumGetSize(value, typByVal, typLen) as c_int;
    }
    memcpy(
        *start_address as *mut c_void,
        &raw const header as *const c_void,
        size_of::<c_int>(),
    );
    *start_address = (*start_address).add(size_of::<c_int>());

    /* If not null, write payload bytes. */
    if !isnull {
        if typByVal {
            memcpy(
                *start_address as *mut c_void,
                &raw const value as *const c_void,
                size_of::<Datum>(),
            );
            *start_address = (*start_address).add(size_of::<Datum>());
        } else if !eoh.is_null() {
            let tmp: *mut c_char;

            /*
             * EOH_flatten_into expects the target address to be maxaligned,
             * so we can't store directly to *start_address.
             */
            tmp = palloc(header as Size) as *mut c_char;
            EOH_flatten_into(eoh, tmp as *mut c_void, header as Size);
            memcpy(
                *start_address as *mut c_void,
                tmp as *const c_void,
                header as usize,
            );
            *start_address = (*start_address).offset(header as isize);

            /* be tidy. */
            pfree(tmp as *mut c_void);
        } else {
            memcpy(
                *start_address as *mut c_void,
                DatumGetPointer(value) as *const c_void,
                header as usize,
            );
            *start_address = (*start_address).offset(header as isize);
        }
    }
}

/*-------------------------------------------------------------------------
 * datumRestore
 *
 * Restore a possibly-NULL datum previously serialized by datumSerialize.
 * *start_address is updated according to the number of bytes consumed.
 *-------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datumRestore(start_address: *mut *mut c_char, isnull: *mut bool) -> Datum {
    let mut header: c_int = 0;
    let d: *mut c_void;

    /* Read header word. */
    memcpy(
        &raw mut header as *mut c_void,
        *start_address as *const c_void,
        size_of::<c_int>(),
    );
    *start_address = (*start_address).add(size_of::<c_int>());

    /* If this datum is NULL, we can stop here. */
    if header == -2 {
        *isnull = true;
        return 0 as Datum;
    }

    /* OK, datum is not null. */
    *isnull = false;

    /* If this datum is pass-by-value, sizeof(Datum) bytes follow. */
    if header == -1 {
        let mut val: Datum = 0;

        memcpy(
            &raw mut val as *mut c_void,
            *start_address as *const c_void,
            size_of::<Datum>(),
        );
        *start_address = (*start_address).add(size_of::<Datum>());
        return val;
    }

    /* Pass-by-reference case; copy indicated number of bytes. */
    Assert!(header > 0);
    d = palloc(header as Size);
    memcpy(d, *start_address as *const c_void, header as usize);
    *start_address = (*start_address).offset(header as isize);
    PointerGetDatum(d)
}

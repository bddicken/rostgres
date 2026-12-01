/*-------------------------------------------------------------------------
 *
 * array_expanded.rs
 *	  Basic functions for manipulating expanded arrays.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/array_expanded.rs
 *
 * Ported from array_expanded.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(expand_array(_, _, _));
pg_check_decl!(DatumGetExpandedArray(_));
pg_check_decl!(DatumGetExpandedArrayX(_, _));
pg_check_decl!(DatumGetAnyArrayP(_));
pg_check_decl!(deconstruct_expanded_array(_));

/* "Methods" required for an expanded object */
/*
 * EA_get_flat_size and EA_flatten_into are static in the C, but are called
 * through the function pointers of the table below, so they have the C ABI.
 */
static EA_methods: ExpandedObjectMethods = ExpandedObjectMethods {
    get_flat_size: Some(EA_get_flat_size),
    flatten_into: Some(EA_flatten_into),
};

/*
 * expand_array: convert an array Datum into an expanded array
 *
 * The expanded object will be a child of parentcontext.
 *
 * Some callers can provide cache space to avoid repeated lookups of element
 * type data across calls; if so, pass a metacache pointer, making sure that
 * metacache->element_type is initialized to InvalidOid before first call.
 * If no cross-call caching is required, pass NULL for metacache.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expand_array(
    arraydatum: Datum,
    parentcontext: MemoryContext,
    mut metacache: *mut ArrayMetaState,
) -> Datum {
    let array: *mut ArrayType;
    let eah: *mut ExpandedArrayHeader;
    let objcxt: MemoryContext;
    let oldcxt: MemoryContext;
    /* uninitialized in the C; only the fields written below are ever read */
    let mut fakecache = MaybeUninit::<ArrayMetaState>::uninit();

    /*
     * Allocate private context for expanded object.  We start by assuming
     * that the array won't be very large; but if it does grow a lot, don't
     * constrain aset.c's large-context behavior.
     */
    objcxt = AllocSetContextCreate(
        parentcontext,
        c"expanded array",
        /* ALLOCSET_START_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /* Set up expanded array header */
    eah = MemoryContextAlloc(objcxt, size_of::<ExpandedArrayHeader>()) as *mut ExpandedArrayHeader;

    EOH_init_header(&raw mut (*eah).hdr, &raw const EA_methods, objcxt);
    (*eah).ea_magic = EA_MAGIC;

    /* If the source is an expanded array, we may be able to optimize */
    if VARATT_IS_EXTERNAL_EXPANDED(DatumGetPointer(arraydatum)) {
        let oldeah: *mut ExpandedArrayHeader = DatumGetEOHP(arraydatum) as *mut ExpandedArrayHeader;

        Assert!((*oldeah).ea_magic == EA_MAGIC);

        /*
         * Update caller's cache if provided; we don't need it this time, but
         * next call might be for a non-expanded source array.  Furthermore,
         * if the caller didn't provide a cache area, use some local storage
         * to cache anyway, thereby avoiding a catalog lookup in the case
         * where we fall through to the flat-copy code path.
         */
        if metacache.is_null() {
            metacache = fakecache.as_mut_ptr();
        }
        (*metacache).element_type = (*oldeah).element_type;
        (*metacache).typlen = (*oldeah).typlen;
        (*metacache).typbyval = (*oldeah).typbyval;
        (*metacache).typalign = (*oldeah).typalign;

        /*
         * If element type is pass-by-value and we have a Datum-array
         * representation, just copy the source's metadata and Datum/isnull
         * arrays.  The original flat array, if present at all, adds no
         * additional information so we need not copy it.
         */
        if (*oldeah).typbyval && !(*oldeah).dvalues.is_null() {
            copy_byval_expanded_array(eah, oldeah);
            /* return a R/W pointer to the expanded array */
            return EOHPGetRWDatum(&raw const (*eah).hdr);
        }

        /*
         * Otherwise, either we have only a flat representation or the
         * elements are pass-by-reference.  In either case, the best thing
         * seems to be to copy the source as a flat representation and then
         * deconstruct that later if necessary.  For the pass-by-ref case, we
         * could perhaps save some cycles with custom code that generates the
         * deconstructed representation in parallel with copying the values,
         * but it would be a lot of extra code for fairly marginal gain.  So,
         * fall through into the flat-source code path.
         */
    }

    /*
     * Detoast and copy source array into private context, as a flat array.
     *
     * Note that this coding risks leaking some memory in the private context
     * if we have to fetch data from a TOAST table; however, experimentation
     * says that the leak is minimal.  Doing it this way saves a copy step,
     * which seems worthwhile, especially if the array is large enough to need
     * external storage.
     */
    oldcxt = MemoryContextSwitchTo(objcxt);
    array = DatumGetArrayTypePCopy(arraydatum);
    MemoryContextSwitchTo(oldcxt);

    (*eah).ndims = ARR_NDIM(array);
    /* note these pointers point into the fvalue header! */
    (*eah).dims = ARR_DIMS(array);
    (*eah).lbound = ARR_LBOUND(array);

    /* Save array's element-type data for possible use later */
    (*eah).element_type = ARR_ELEMTYPE(array);
    if !metacache.is_null() && (*metacache).element_type == (*eah).element_type {
        /* We have a valid cache of representational data */
        (*eah).typlen = (*metacache).typlen;
        (*eah).typbyval = (*metacache).typbyval;
        (*eah).typalign = (*metacache).typalign;
    } else {
        /* No, so look it up */
        get_typlenbyvalalign(
            (*eah).element_type,
            &raw mut (*eah).typlen,
            &raw mut (*eah).typbyval,
            &raw mut (*eah).typalign,
        );
        /* Update cache if provided */
        if !metacache.is_null() {
            (*metacache).element_type = (*eah).element_type;
            (*metacache).typlen = (*eah).typlen;
            (*metacache).typbyval = (*eah).typbyval;
            (*metacache).typalign = (*eah).typalign;
        }
    }

    /* we don't make a deconstructed representation now */
    (*eah).dvalues = null_mut();
    (*eah).dnulls = null_mut();
    (*eah).dvalueslen = 0;
    (*eah).nelems = 0;
    (*eah).flat_size = 0;

    /* remember we have a flat representation */
    (*eah).fvalue = array;
    (*eah).fstartptr = ARR_DATA_PTR(array);
    (*eah).fendptr = (array as *mut c_char).add(ARR_SIZE(array));

    /* return a R/W pointer to the expanded array */
    EOHPGetRWDatum(&raw const (*eah).hdr)
}

/*
 * helper for expand_array(): copy pass-by-value Datum-array representation
 */
unsafe fn copy_byval_expanded_array(
    eah: *mut ExpandedArrayHeader,
    oldeah: *mut ExpandedArrayHeader,
) {
    let objcxt: MemoryContext = (*eah).hdr.eoh_context;
    let ndims: c_int = (*oldeah).ndims;
    let dvalueslen: c_int = (*oldeah).dvalueslen;

    /* Copy array dimensionality information */
    (*eah).ndims = ndims;
    /* We can alloc both dimensionality arrays with one palloc */
    /* ndims * 2 is computed in int, then converted to size_t */
    (*eah).dims = MemoryContextAlloc(
        objcxt,
        (ndims.wrapping_mul(2) as Size).wrapping_mul(size_of::<c_int>()),
    ) as *mut c_int;
    (*eah).lbound = (*eah).dims.offset(ndims as isize);
    /* .. but don't assume the source's arrays are contiguous */
    /* the int count is converted to size_t by the multiplication */
    memcpy(
        (*eah).dims as *mut c_void,
        (*oldeah).dims as *const c_void,
        (ndims as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        (*eah).lbound as *mut c_void,
        (*oldeah).lbound as *const c_void,
        (ndims as usize).wrapping_mul(size_of::<c_int>()),
    );

    /* Copy element-type data */
    (*eah).element_type = (*oldeah).element_type;
    (*eah).typlen = (*oldeah).typlen;
    (*eah).typbyval = (*oldeah).typbyval;
    (*eah).typalign = (*oldeah).typalign;

    /* Copy the deconstructed representation */
    (*eah).dvalues = MemoryContextAlloc(
        objcxt,
        (dvalueslen as Size).wrapping_mul(size_of::<Datum>()),
    ) as *mut Datum;
    memcpy(
        (*eah).dvalues as *mut c_void,
        (*oldeah).dvalues as *const c_void,
        (dvalueslen as usize).wrapping_mul(size_of::<Datum>()),
    );
    if !(*oldeah).dnulls.is_null() {
        (*eah).dnulls =
            MemoryContextAlloc(objcxt, (dvalueslen as Size).wrapping_mul(size_of::<bool>()))
                as *mut bool;
        memcpy(
            (*eah).dnulls as *mut c_void,
            (*oldeah).dnulls as *const c_void,
            (dvalueslen as usize).wrapping_mul(size_of::<bool>()),
        );
    } else {
        (*eah).dnulls = null_mut();
    }
    (*eah).dvalueslen = dvalueslen;
    (*eah).nelems = (*oldeah).nelems;
    (*eah).flat_size = (*oldeah).flat_size;

    /* we don't make a flat representation */
    (*eah).fvalue = null_mut();
    (*eah).fstartptr = null_mut();
    (*eah).fendptr = null_mut();
}

/*
 * get_flat_size method for expanded arrays
 */
unsafe extern "C" fn EA_get_flat_size(eohptr: *mut ExpandedObjectHeader) -> Size {
    pg_func!(EA_get_flat_size);
    let eah: *mut ExpandedArrayHeader = eohptr as *mut ExpandedArrayHeader;
    let nelems: c_int;
    let ndims: c_int;
    let dvalues: *mut Datum;
    let dnulls: *mut bool;
    let mut nbytes: Size;
    let typalignby: uint8;
    let mut i: c_int;

    Assert!((*eah).ea_magic == EA_MAGIC);

    /* Easy if we have a valid flattened value */
    if !(*eah).fvalue.is_null() {
        return ARR_SIZE((*eah).fvalue);
    }

    /* If we have a cached size value, believe that */
    if (*eah).flat_size != 0 {
        return (*eah).flat_size;
    }

    /*
     * Compute space needed by examining dvalues/dnulls.  Note that the result
     * array will have a nulls bitmap if dnulls isn't NULL, even if the array
     * doesn't actually contain any nulls now.
     */
    nelems = (*eah).nelems;
    ndims = (*eah).ndims;
    Assert!(nelems == ArrayGetNItems(ndims, (*eah).dims));
    dvalues = (*eah).dvalues;
    dnulls = (*eah).dnulls;
    nbytes = 0;
    typalignby = typalign_to_alignby((*eah).typalign);
    i = 0;
    while i < nelems {
        if !dnulls.is_null() && *dnulls.offset(i as isize) {
            i += 1;
            continue;
        }
        /* typlen is an int16; the twin takes it as an int */
        nbytes = att_addlength_datum(nbytes, (*eah).typlen as c_int, *dvalues.offset(i as isize));
        /* the uint8 is converted to uintptr_t by TYPEALIGN */
        nbytes = att_nominal_alignby(nbytes, typalignby as usize);
        /* check for overflow of total request */
        if !AllocSizeIsValid(nbytes) {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("array size exceeds the maximum allowed (%zu)", MaxAllocSize)
            );
        }
        i += 1;
    }

    if !dnulls.is_null() {
        nbytes = nbytes.wrapping_add(ARR_OVERHEAD_WITHNULLS(ndims, nelems));
    } else {
        nbytes = nbytes.wrapping_add(ARR_OVERHEAD_NONULLS(ndims));
    }

    /* cache for next time */
    (*eah).flat_size = nbytes;

    nbytes
}

/*
 * flatten_into method for expanded arrays
 */
unsafe extern "C" fn EA_flatten_into(
    eohptr: *mut ExpandedObjectHeader,
    result: *mut c_void,
    allocated_size: Size,
) {
    let eah: *mut ExpandedArrayHeader = eohptr as *mut ExpandedArrayHeader;
    let aresult: *mut ArrayType = result as *mut ArrayType;
    let nelems: c_int;
    let ndims: c_int;
    let dataoffset: int32;

    Assert!((*eah).ea_magic == EA_MAGIC);

    /* Easy if we have a valid flattened value */
    if !(*eah).fvalue.is_null() {
        Assert!(allocated_size == ARR_SIZE((*eah).fvalue));
        memcpy(result, (*eah).fvalue as *const c_void, allocated_size);
        return;
    }

    /* Else allocation should match previous get_flat_size result */
    Assert!(allocated_size == (*eah).flat_size);

    /* Fill result array from dvalues/dnulls */
    nelems = (*eah).nelems;
    ndims = (*eah).ndims;

    if !(*eah).dnulls.is_null() {
        /* the size_t is converted to the int32 by the assignment */
        dataoffset = ARR_OVERHEAD_WITHNULLS(ndims, nelems) as int32;
    } else {
        dataoffset = 0; /* marker for no null bitmap */
    }

    /* We must ensure that any pad space is zero-filled */
    memset(aresult as *mut c_void, 0, allocated_size);

    SET_VARSIZE(aresult, allocated_size);
    (*aresult).ndim = ndims;
    (*aresult).dataoffset = dataoffset;
    (*aresult).elemtype = (*eah).element_type;
    /* the int count is converted to size_t by the multiplication */
    memcpy(
        ARR_DIMS(aresult) as *mut c_void,
        (*eah).dims as *const c_void,
        (ndims as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        ARR_LBOUND(aresult) as *mut c_void,
        (*eah).lbound as *const c_void,
        (ndims as usize).wrapping_mul(size_of::<c_int>()),
    );

    /* typlen is an int16, converted to the int parameter */
    CopyArrayEls(
        aresult,
        (*eah).dvalues,
        (*eah).dnulls,
        nelems,
        (*eah).typlen as c_int,
        (*eah).typbyval,
        (*eah).typalign,
        false,
    );
}

/*
 * Argument fetching support code
 */

/*
 * DatumGetExpandedArray: get a writable expanded array from an input argument
 *
 * Caution: if the input is a read/write pointer, this returns the input
 * argument; so callers must be sure that their changes are "safe", that is
 * they cannot leave the array in a corrupt state.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DatumGetExpandedArray(mut d: Datum) -> *mut ExpandedArrayHeader {
    /* If it's a writable expanded array already, just return it */
    if VARATT_IS_EXTERNAL_EXPANDED_RW(DatumGetPointer(d)) {
        let eah: *mut ExpandedArrayHeader = DatumGetEOHP(d) as *mut ExpandedArrayHeader;

        Assert!((*eah).ea_magic == EA_MAGIC);
        return eah;
    }

    /* Else expand the hard way */
    d = expand_array(d, CurrentMemoryContext, null_mut());
    DatumGetEOHP(d) as *mut ExpandedArrayHeader
}

/*
 * As above, when caller has the ability to cache element type info
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DatumGetExpandedArrayX(
    mut d: Datum,
    metacache: *mut ArrayMetaState,
) -> *mut ExpandedArrayHeader {
    /* If it's a writable expanded array already, just return it */
    if VARATT_IS_EXTERNAL_EXPANDED_RW(DatumGetPointer(d)) {
        let eah: *mut ExpandedArrayHeader = DatumGetEOHP(d) as *mut ExpandedArrayHeader;

        Assert!((*eah).ea_magic == EA_MAGIC);
        /* Update cache if provided */
        if !metacache.is_null() {
            (*metacache).element_type = (*eah).element_type;
            (*metacache).typlen = (*eah).typlen;
            (*metacache).typbyval = (*eah).typbyval;
            (*metacache).typalign = (*eah).typalign;
        }
        return eah;
    }

    /* Else expand using caller's cache if any */
    d = expand_array(d, CurrentMemoryContext, metacache);
    DatumGetEOHP(d) as *mut ExpandedArrayHeader
}

/*
 * DatumGetAnyArrayP: return either an expanded array or a detoasted varlena
 * array.  The result must not be modified in-place.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DatumGetAnyArrayP(d: Datum) -> *mut AnyArrayType {
    let eah: *mut ExpandedArrayHeader;

    /*
     * If it's an expanded array (RW or RO), return the header pointer.
     */
    if VARATT_IS_EXTERNAL_EXPANDED(DatumGetPointer(d)) {
        eah = DatumGetEOHP(d) as *mut ExpandedArrayHeader;
        Assert!((*eah).ea_magic == EA_MAGIC);
        return eah as *mut AnyArrayType;
    }

    /* Else do regular detoasting as needed */
    PG_DETOAST_DATUM(d) as *mut AnyArrayType
}

/*
 * Create the Datum/isnull representation of an expanded array object
 * if we didn't do so previously
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn deconstruct_expanded_array(eah: *mut ExpandedArrayHeader) {
    if (*eah).dvalues.is_null() {
        let oldcxt: MemoryContext = MemoryContextSwitchTo((*eah).hdr.eoh_context);
        /* uninitialized in the C; filled in by deconstruct_array() */
        let mut dvalues: *mut Datum = null_mut();
        let mut dnulls: *mut bool;
        let mut nelems: c_int = 0;

        dnulls = null_mut();
        deconstruct_array(
            (*eah).fvalue,
            (*eah).element_type,
            (*eah).typlen as c_int,
            (*eah).typbyval,
            (*eah).typalign,
            &raw mut dvalues,
            if ARR_HASNULL((*eah).fvalue) {
                &raw mut dnulls
            } else {
                null_mut()
            },
            &raw mut nelems,
        );

        /*
         * Update header only after successful completion of this step.  If
         * deconstruct_array fails partway through, worst consequence is some
         * leaked memory in the object's context.  If the caller fails at a
         * later point, that's fine, since the deconstructed representation is
         * valid anyhow.
         */
        (*eah).dvalues = dvalues;
        (*eah).dnulls = dnulls;
        /* eah->dvalueslen = eah->nelems = nelems; */
        (*eah).nelems = nelems;
        (*eah).dvalueslen = (*eah).nelems;
        MemoryContextSwitchTo(oldcxt);
    }
}

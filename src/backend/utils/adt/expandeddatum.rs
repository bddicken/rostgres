/*-------------------------------------------------------------------------
 *
 * expandeddatum.rs
 *	  Support functions for "expanded" value representations.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/expandeddatum.rs
 *
 * Ported from expandeddatum.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_void;
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(DatumGetEOHP(_));
pg_check_decl!(EOH_init_header(_, _, _));
pg_check_decl!(EOH_get_flat_size(_));
pg_check_decl!(EOH_flatten_into(_, _, _));
pg_check_decl!(MakeExpandedObjectReadOnlyInternal(_));
pg_check_decl!(TransferExpandedObject(_, _));
pg_check_decl!(DeleteExpandedObject(_));

/*
 * DatumGetEOHP
 *
 * Given a Datum that is an expanded-object reference, extract the pointer.
 *
 * This is a bit tedious since the pointer may not be properly aligned;
 * compare VARATT_EXTERNAL_GET_POINTER().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DatumGetEOHP(d: Datum) -> *mut ExpandedObjectHeader {
    let datum: *mut varattrib_1b_e = DatumGetPointer(d) as *mut varattrib_1b_e;
    let mut ptr = MaybeUninit::<varatt_expanded>::uninit();

    Assert!(VARATT_IS_EXTERNAL_EXPANDED(datum));
    memcpy(
        ptr.as_mut_ptr().cast(),
        VARDATA_EXTERNAL(datum).cast(),
        size_of::<varatt_expanded>(),
    );
    Assert!(VARATT_IS_EXPANDED_HEADER((*ptr.as_ptr()).eohptr));
    (*ptr.as_ptr()).eohptr
}

/*
 * EOH_init_header
 *
 * Initialize the common header of an expanded object.
 *
 * The main thing this encapsulates is initializing the TOAST pointers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EOH_init_header(
    eohptr: *mut ExpandedObjectHeader,
    methods: *const ExpandedObjectMethods,
    obj_context: MemoryContext,
) {
    let mut ptr: varatt_expanded = varatt_expanded { eohptr: null_mut() };

    (*eohptr).vl_len_ = EOH_HEADER_MAGIC;
    (*eohptr).eoh_methods = methods;
    (*eohptr).eoh_context = obj_context;

    ptr.eohptr = eohptr;

    SET_VARTAG_EXTERNAL(&raw mut (*eohptr).eoh_rw_ptr, VARTAG_EXPANDED_RW);
    memcpy(
        VARDATA_EXTERNAL(&raw mut (*eohptr).eoh_rw_ptr).cast(),
        (&raw const ptr).cast(),
        size_of::<varatt_expanded>(),
    );

    SET_VARTAG_EXTERNAL(&raw mut (*eohptr).eoh_ro_ptr, VARTAG_EXPANDED_RO);
    memcpy(
        VARDATA_EXTERNAL(&raw mut (*eohptr).eoh_ro_ptr).cast(),
        (&raw const ptr).cast(),
        size_of::<varatt_expanded>(),
    );
}

/*
 * EOH_get_flat_size
 * EOH_flatten_into
 *
 * Convenience functions for invoking the "methods" of an expanded object.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn EOH_get_flat_size(eohptr: *mut ExpandedObjectHeader) -> Size {
    (*(*eohptr).eoh_methods).get_flat_size.unwrap_unchecked()(eohptr)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn EOH_flatten_into(
    eohptr: *mut ExpandedObjectHeader,
    result: *mut c_void,
    allocated_size: Size,
) {
    (*(*eohptr).eoh_methods).flatten_into.unwrap_unchecked()(eohptr, result, allocated_size);
}

/*
 * If the Datum represents a R/W expanded object, change it to R/O.
 * Otherwise return the original Datum.
 *
 * Caller must ensure that the datum is a non-null varlena value.  Typically
 * this is invoked via MakeExpandedObjectReadOnly(), which checks that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MakeExpandedObjectReadOnlyInternal(d: Datum) -> Datum {
    let eohptr: *mut ExpandedObjectHeader;

    /* Nothing to do if not a read-write expanded-object pointer */
    if !VARATT_IS_EXTERNAL_EXPANDED_RW(DatumGetPointer(d)) {
        return d;
    }

    /* Now safe to extract the object pointer */
    eohptr = DatumGetEOHP(d);

    /* Return the built-in read-only pointer instead of given pointer */
    EOHPGetRODatum(eohptr)
}

/*
 * Transfer ownership of an expanded object to a new parent memory context.
 * The object must be referenced by a R/W pointer, and what we return is
 * always its "standard" R/W pointer, which is certain to have the same
 * lifespan as the object itself.  (The passed-in pointer might not, and
 * in any case wouldn't provide a unique identifier if it's not that one.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TransferExpandedObject(d: Datum, new_parent: MemoryContext) -> Datum {
    let eohptr: *mut ExpandedObjectHeader = DatumGetEOHP(d);

    /* Assert caller gave a R/W pointer */
    Assert!(VARATT_IS_EXTERNAL_EXPANDED_RW(DatumGetPointer(d)));

    /* Transfer ownership */
    MemoryContextSetParent((*eohptr).eoh_context, new_parent);

    /* Return the object's standard read-write pointer */
    EOHPGetRWDatum(eohptr)
}

/*
 * Delete an expanded object (must be referenced by a R/W pointer).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DeleteExpandedObject(d: Datum) {
    let eohptr: *mut ExpandedObjectHeader = DatumGetEOHP(d);

    /* Assert caller gave a R/W pointer */
    Assert!(VARATT_IS_EXTERNAL_EXPANDED_RW(DatumGetPointer(d)));

    /* Kill it */
    MemoryContextDelete((*eohptr).eoh_context);
}

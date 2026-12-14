/*-------------------------------------------------------------------------
 *
 * tupdesc.rs
 *	  POSTGRES tuple descriptor support code
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/common/tupdesc.rs
 *
 * NOTES
 *	  some of the executor utility code such as "ExecTypeFromTL" should be
 *	  moved here.
 *
 * Ported from tupdesc.c.
 *
 * The bit-fields of CompactAttribute (attispackable, atthasmissing,
 * attisdropped, attgenerated: each a bool:1) are read and written through
 * bindgen's raw-pointer accessors.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
/* MaybeUninit is used only under USE_ASSERT_CHECKING */
#[allow(unused_imports)]
use core::mem::MaybeUninit;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset, strcmp};
use pg_sys::*;

pg_check_decl!(populate_compact_attribute(_, _));
#[cfg(USE_ASSERT_CHECKING)]
pg_check_decl!(verify_compact_attribute(_, _));
pg_check_decl!(CreateTemplateTupleDesc(_));
pg_check_decl!(CreateTupleDesc(_, _));
pg_check_decl!(CreateTupleDescCopy(_));
pg_check_decl!(CreateTupleDescTruncatedCopy(_, _));
pg_check_decl!(CreateTupleDescCopyConstr(_));
pg_check_decl!(TupleDescCopySize(_));
pg_check_decl!(TupleDescCopySized(_, _, _));
pg_check_decl!(TupleDescCopy(_, _));
pg_check_decl!(TupleDescCopyEntry(_, _, _, _));
pg_check_decl!(TupleDescFinalize(_));
pg_check_decl!(FreeTupleDesc(_));
pg_check_decl!(IncrTupleDescRefCount(_));
pg_check_decl!(DecrTupleDescRefCount(_));
pg_check_decl!(TupleDescGetVersion(_));
pg_check_decl!(TupleDescSetVersion(_, _));
pg_check_decl!(TupleDescGetAttrVersion(_, _));
pg_check_decl!(TupleDescSetAttrVersion(_, _, _));
pg_check_decl!(equalTupleDescs(_, _));
pg_check_decl!(equalRowTypes(_, _));
pg_check_decl!(hashRowType(_));
pg_check_decl!(TupleDescInitEntry(_, _, _, _, _, _));
pg_check_decl!(TupleDescInitBuiltinEntry(_, _, _, _, _, _));
pg_check_decl!(TupleDescInitEntryCollation(_, _, _));
pg_check_decl!(BuildDescFromLists(_, _, _, _));
pg_check_decl!(TupleDescGetDefault(_, _));

/* ResourceOwner callbacks to hold tupledesc references  */
/*
 * static void ResOwnerReleaseTupleDesc(Datum res);
 * static char *ResOwnerPrintTupleDesc(Datum res);
 */

static tupdesc_resowner_desc: ResourceOwnerDesc = ResourceOwnerDesc {
    name: c"tupdesc reference".as_ptr(),
    release_phase: RESOURCE_RELEASE_AFTER_LOCKS,
    release_priority: RELEASE_PRIO_TUPDESC_REFS as ResourceReleasePriority,
    ReleaseResource: Some(ResOwnerReleaseTupleDesc),
    DebugPrint: Some(ResOwnerPrintTupleDesc),
};

/* Convenience wrappers over ResourceOwnerRemember/Forget */
#[inline]
unsafe fn ResourceOwnerRememberTupleDesc(owner: ResourceOwner, tupdesc: TupleDesc) {
    ResourceOwnerRemember(
        owner,
        PointerGetDatum(tupdesc),
        &raw const tupdesc_resowner_desc,
    );
}

#[inline]
unsafe fn ResourceOwnerForgetTupleDesc(owner: ResourceOwner, tupdesc: TupleDesc) {
    ResourceOwnerForget(
        owner,
        PointerGetDatum(tupdesc),
        &raw const tupdesc_resowner_desc,
    );
}

/* &tupdesc->compact_attrs[attnum] */
#[inline(always)]
unsafe fn compact_attrs_at(tupdesc: TupleDesc, attnum: c_int) -> *mut CompactAttribute {
    (&raw mut (*tupdesc).compact_attrs)
        .cast::<CompactAttribute>()
        .offset(attnum as isize)
}

/*
 * populate_compact_attribute_internal
 *		Helper function for populate_compact_attribute()
 */
#[inline]
unsafe fn populate_compact_attribute_internal(src: Form_pg_attribute, dst: *mut CompactAttribute) {
    memset(dst as *mut c_void, 0, size_of::<CompactAttribute>());

    (*dst).attcacheoff = -1;
    (*dst).attlen = (*src).attlen;

    (*dst).attbyval = (*src).attbyval;
    /* bool:1 bit-fields, written through bindgen's accessors */
    CompactAttribute::set_attispackable_raw(dst, (*src).attstorage != TYPSTORAGE_PLAIN as c_char);
    CompactAttribute::set_atthasmissing_raw(dst, (*src).atthasmissing);
    CompactAttribute::set_attisdropped_raw(dst, (*src).attisdropped);
    CompactAttribute::set_attgenerated_raw(dst, (*src).attgenerated != 0);

    /*
     * Assign nullability status for this column.  Assuming that a constraint
     * exists, at this point we don't know if a not-null constraint is valid,
     * so we assign UNKNOWN unless the table is a catalog, in which case we
     * know it's valid.
     */
    (*dst).attnullability = if !(*src).attnotnull {
        ATTNULLABLE_UNRESTRICTED as c_char
    } else if IsCatalogRelationOid((*src).attrelid) {
        ATTNULLABLE_VALID as c_char
    } else {
        ATTNULLABLE_UNKNOWN as c_char
    };

    /* Compute numeric alignment requirement, too */
    (*dst).attalignby = typalign_to_alignby((*src).attalign);
}

/*
 * populate_compact_attribute
 *		Fill in the corresponding CompactAttribute element from the
 *		Form_pg_attribute for the given attribute number.  This must be called
 *		whenever a change is made to a Form_pg_attribute in the TupleDesc.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn populate_compact_attribute(tupdesc: TupleDesc, attnum: c_int) {
    let src: Form_pg_attribute = TupleDescAttr(tupdesc, attnum);
    let dst: *mut CompactAttribute;

    /*
     * Don't use TupleDescCompactAttr to prevent infinite recursion in assert
     * builds.
     */
    dst = compact_attrs_at(tupdesc, attnum);

    populate_compact_attribute_internal(src, dst);
}

/*
 * verify_compact_attribute
 *		In Assert enabled builds, we verify that the CompactAttribute is
 *		populated correctly.  This helps find bugs in places such as ALTER
 *		TABLE where code makes changes to the FormData_pg_attribute but
 *		forgets to call populate_compact_attribute().
 *
 * This is used in TupleDescCompactAttr(), but declared here to allow access
 * to populate_compact_attribute_internal().
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn verify_compact_attribute(tupdesc: TupleDesc, attnum: c_int) {
    #[cfg(USE_ASSERT_CHECKING)]
    {
        let mut cattr: MaybeUninit<CompactAttribute> = MaybeUninit::uninit();
        let attr: Form_pg_attribute = TupleDescAttr(tupdesc, attnum);
        let mut tmp: MaybeUninit<CompactAttribute> = MaybeUninit::uninit();

        /*
         * Make a temp copy of the TupleDesc's CompactAttribute.  This may be a
         * shared TupleDesc and the attcacheoff might get changed by another
         * backend.
         */
        memcpy(
            cattr.as_mut_ptr() as *mut c_void,
            compact_attrs_at(tupdesc, attnum) as *const c_void,
            size_of::<CompactAttribute>(),
        );

        /*
         * Populate the temporary CompactAttribute from the corresponding
         * Form_pg_attribute
         */
        populate_compact_attribute_internal(attr, tmp.as_mut_ptr());

        /*
         * Make the attcacheoff match since it's been reset to -1 by
         * populate_compact_attribute_internal.  Same with attnullability.
         */
        (*tmp.as_mut_ptr()).attcacheoff = (*cattr.as_ptr()).attcacheoff;
        (*tmp.as_mut_ptr()).attnullability = (*cattr.as_ptr()).attnullability;

        /* Check the freshly populated CompactAttribute matches the TupleDesc's */
        Assert!(
            pg_sys::libc::memcmp(
                tmp.as_ptr() as *const c_void,
                cattr.as_ptr() as *const c_void,
                size_of::<CompactAttribute>()
            ) == 0
        );
    }
}

/*
 * Attribute versions, stored after the attribute arrays in the back branches.
 * versions[0] is the aggregate version, versions[1..natts] are the
 * per-attribute versions.  See "Version storage in tuple descriptors" in
 * src/backend/catalog/README.attver.md.
 */
#[repr(C)]
struct TupleDescVersionData {
    magic: uint64,             /* TUPLEDESC_VERSION_MAGIC */
    versions: [XLogRecPtr; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<TupleDescVersionData>() == 8);
const _: () = assert!(offset_of!(TupleDescVersionData, magic) == 0);
const _: () = assert!(offset_of!(TupleDescVersionData, versions) == 8);

const TUPLEDESC_VERSION_MAGIC: uint64 = 0xDE5C00000001DE5C;

/* size of the version storage for a descriptor with natts attributes */
/* natts + 1 is an int, converted to size_t for the multiplication */
#[inline]
unsafe fn TupleDescVersionDataSize(natts: c_int) -> Size {
    offset_of!(TupleDescVersionData, versions)
        .wrapping_add(size_of::<XLogRecPtr>().wrapping_mul(natts.wrapping_add(1) as usize))
}

/* each int natts is converted to size_t; the sum is a size_t */
#[inline]
unsafe fn TupleDescGetVersionData(tupdesc: TupleDesc) -> *mut TupleDescVersionData {
    let off: Size = offset_of!(TupleDescData, compact_attrs)
        .wrapping_add(((*tupdesc).natts as usize).wrapping_mul(size_of::<CompactAttribute>()))
        .wrapping_add(((*tupdesc).natts as usize).wrapping_mul(size_of::<FormData_pg_attribute>()));

    (tupdesc as *mut c_char).wrapping_add(MAXALIGN(off)) as *mut TupleDescVersionData
}

/*
 * Address of the attribute version array.  A descriptor not allocated by
 * CreateTemplateTupleDesc() doesn't have one, which the magic number
 * detects.
 */
#[inline]
unsafe fn TupleDescVersionArray(tupdesc: TupleDesc) -> *mut XLogRecPtr {
    pg_func!(TupleDescVersionArray);
    let vdata: *mut TupleDescVersionData = TupleDescGetVersionData(tupdesc);

    if (*vdata).magic != TUPLEDESC_VERSION_MAGIC {
        elog!(
            ERROR,
            "tuple descriptor for type %u lacks attribute versions",
            (*tupdesc).tdtypeid
        );
    }

    (&raw mut (*vdata).versions).cast::<XLogRecPtr>()
}

/*
 * CreateTemplateTupleDesc
 *		This function allocates an empty tuple descriptor structure.
 *
 * Tuple type ID information is initially set for an anonymous record type;
 * caller can overwrite this if needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateTemplateTupleDesc(natts: c_int) -> TupleDesc {
    let desc: TupleDesc;
    let vdata: *mut TupleDescVersionData;
    let mut sz: usize;

    /*
     * sanity checks
     */
    Assert!(natts >= 0);

    /*
     * Allocate enough memory for the tuple descriptor, the CompactAttribute
     * array and also an array of FormData_pg_attribute.
     *
     * Note: the FormData_pg_attribute array stride is
     * sizeof(FormData_pg_attribute), since we declare the array elements as
     * FormData_pg_attribute for notational convenience.  However, we only
     * guarantee that the first ATTRIBUTE_FIXED_PART_SIZE bytes of each entry
     * are valid; most code that copies tupdesc entries around copies just
     * that much.  In principle that could be less due to trailing padding,
     * although with the current definition of pg_attribute there probably
     * isn't any padding.
     */
    /* natts is converted to size_t for each multiplication */
    sz = offset_of!(TupleDescData, compact_attrs)
        .wrapping_add((natts as usize).wrapping_mul(size_of::<CompactAttribute>()))
        .wrapping_add((natts as usize).wrapping_mul(size_of::<FormData_pg_attribute>()));

    /* Storage for TupleDescVersionData */
    sz = MAXALIGN(sz).wrapping_add(TupleDescVersionDataSize(natts));

    desc = palloc(sz) as TupleDesc;

    /*
     * Initialize other fields of the tupdesc.
     */
    (*desc).natts = natts;
    (*desc).constr = null_mut();
    (*desc).tdtypeid = RECORDOID as Oid;
    (*desc).tdtypmod = -1;
    (*desc).tdrefcount = -1; /* assume not reference-counted */

    /*
     * Zero-initialize the per-attribute and aggregate versions. RECORD
     * descriptors aren't versioned, and we don't know if this is going to be
     * used for something else, so we have to zero it here.
     */
    vdata = TupleDescGetVersionData(desc);
    memset(vdata as *mut c_void, 0, TupleDescVersionDataSize(natts));
    (*vdata).magic = TUPLEDESC_VERSION_MAGIC;

    /* This will be set to the correct value by TupleDescFinalize() */
    (*desc).firstNonCachedOffsetAttr = -1;
    (*desc).firstNonGuaranteedAttr = -1;

    desc
}

/*
 * CreateTupleDesc
 *		This function allocates a new TupleDesc by copying a given
 *		Form_pg_attribute array.
 *
 * Tuple type ID information is initially set for an anonymous record type;
 * caller can overwrite this if needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateTupleDesc(natts: c_int, attrs: *mut Form_pg_attribute) -> TupleDesc {
    let desc: TupleDesc;
    let mut i: c_int;

    desc = CreateTemplateTupleDesc(natts);

    i = 0;
    while i < natts {
        memcpy(
            TupleDescAttr(desc, i) as *mut c_void,
            *attrs.offset(i as isize) as *const c_void,
            ATTRIBUTE_FIXED_PART_SIZE,
        );
        populate_compact_attribute(desc, i);
        i += 1;
    }

    TupleDescFinalize(desc);

    desc
}

/*
 * CopyTupleDescVersions
 *		Copy the attribute versions from src into dst.
 *
 * dst may have fewer attributes than src (a truncated copy), in which case
 * the aggregate version becomes that of dst's last attribute, preserving the
 * invariant that the aggregate is the last attribute's version.
 */
unsafe fn CopyTupleDescVersions(dst: TupleDesc, src: TupleDesc) {
    Assert!((*src).tdtypeid != RECORDOID as Oid);

    if (*dst).natts == 0 {
        TupleDescSetVersion(dst, InvalidXLogRecPtr as XLogRecPtr);
        return;
    }

    /* i is converted to the AttrNumber the functions take */
    let mut i: c_int = 1;
    while i <= (*dst).natts {
        TupleDescSetAttrVersion(
            dst,
            i as AttrNumber,
            TupleDescGetAttrVersion(src, i as AttrNumber),
        );
        i += 1;
    }

    TupleDescSetVersion(
        dst,
        TupleDescGetAttrVersion(src, (*dst).natts as AttrNumber),
    );
}

/*
 * CreateTupleDescCopy
 *		This function creates a new TupleDesc by copying from an existing
 *		TupleDesc.
 *
 * !!! Constraints and defaults are not copied !!!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateTupleDescCopy(tupdesc: TupleDesc) -> TupleDesc {
    let desc: TupleDesc;
    let mut i: c_int;

    desc = CreateTemplateTupleDesc((*tupdesc).natts);

    /* Flat-copy the attribute array (unless there are no attributes) */
    if (*desc).natts > 0 {
        /* natts converted to size_t */
        memcpy(
            TupleDescAttr(desc, 0) as *mut c_void,
            TupleDescAttr(tupdesc, 0) as *const c_void,
            ((*desc).natts as usize).wrapping_mul(size_of::<FormData_pg_attribute>()),
        );
    }

    /*
     * Since we're not copying constraints and defaults, clear fields
     * associated with them.
     */
    i = 0;
    while i < (*desc).natts {
        let att: Form_pg_attribute = TupleDescAttr(desc, i);

        (*att).attnotnull = false;
        (*att).atthasdef = false;
        (*att).atthasmissing = false;
        (*att).attidentity = 0;
        (*att).attgenerated = 0;

        populate_compact_attribute(desc, i);
        i += 1;
    }

    /* We can copy the tuple type identification, too */
    (*desc).tdtypeid = (*tupdesc).tdtypeid;
    (*desc).tdtypmod = (*tupdesc).tdtypmod;

    if (*tupdesc).tdtypeid != RECORDOID as Oid {
        CopyTupleDescVersions(desc, tupdesc);
    }

    TupleDescFinalize(desc);

    desc
}

/*
 * CreateTupleDescTruncatedCopy
 *		This function creates a new TupleDesc with only the first 'natts'
 *		attributes from an existing TupleDesc
 *
 * !!! Constraints and defaults are not copied !!!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateTupleDescTruncatedCopy(
    tupdesc: TupleDesc,
    natts: c_int,
) -> TupleDesc {
    let desc: TupleDesc;
    let mut i: c_int;

    Assert!(natts <= (*tupdesc).natts);

    desc = CreateTemplateTupleDesc(natts);

    /* Flat-copy the attribute array (unless there are no attributes) */
    if (*desc).natts > 0 {
        /* natts converted to size_t */
        memcpy(
            TupleDescAttr(desc, 0) as *mut c_void,
            TupleDescAttr(tupdesc, 0) as *const c_void,
            ((*desc).natts as usize).wrapping_mul(size_of::<FormData_pg_attribute>()),
        );
    }

    /*
     * Since we're not copying constraints and defaults, clear fields
     * associated with them.
     */
    i = 0;
    while i < (*desc).natts {
        let att: Form_pg_attribute = TupleDescAttr(desc, i);

        (*att).attnotnull = false;
        (*att).atthasdef = false;
        (*att).atthasmissing = false;
        (*att).attidentity = 0;
        (*att).attgenerated = 0;

        populate_compact_attribute(desc, i);
        i += 1;
    }

    /* We can copy the tuple type identification, too */
    (*desc).tdtypeid = (*tupdesc).tdtypeid;
    (*desc).tdtypmod = (*tupdesc).tdtypmod;

    if (*tupdesc).tdtypeid != RECORDOID as Oid {
        CopyTupleDescVersions(desc, tupdesc);
    }

    TupleDescFinalize(desc);

    desc
}

/*
 * CreateTupleDescCopyConstr
 *		This function creates a new TupleDesc by copying from an existing
 *		TupleDesc (including its constraints and defaults).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateTupleDescCopyConstr(tupdesc: TupleDesc) -> TupleDesc {
    let desc: TupleDesc;
    let constr: *mut TupleConstr = (*tupdesc).constr;
    let mut i: c_int;

    desc = CreateTemplateTupleDesc((*tupdesc).natts);

    /* Flat-copy the attribute array (unless there are no attributes) */
    if (*desc).natts > 0 {
        /* natts converted to size_t */
        memcpy(
            TupleDescAttr(desc, 0) as *mut c_void,
            TupleDescAttr(tupdesc, 0) as *const c_void,
            ((*desc).natts as usize).wrapping_mul(size_of::<FormData_pg_attribute>()),
        );
    }

    i = 0;
    while i < (*desc).natts {
        populate_compact_attribute(desc, i);

        (*TupleDescCompactAttr(desc, i)).attnullability =
            (*TupleDescCompactAttr(tupdesc, i)).attnullability;
        i += 1;
    }

    /* Copy the TupleConstr data structure, if any */
    if !constr.is_null() {
        let cpy: *mut TupleConstr = palloc0_object::<TupleConstr>();

        (*cpy).has_not_null = (*constr).has_not_null;
        (*cpy).has_generated_stored = (*constr).has_generated_stored;
        (*cpy).has_generated_virtual = (*constr).has_generated_virtual;

        (*cpy).num_defval = (*constr).num_defval;
        if (*cpy).num_defval > 0 {
            /* the uint16 is promoted to int, then converted to size_t */
            (*cpy).defval =
                palloc(((*cpy).num_defval as usize).wrapping_mul(size_of::<AttrDefault>()))
                    as *mut AttrDefault;
            memcpy(
                (*cpy).defval as *mut c_void,
                (*constr).defval as *const c_void,
                ((*cpy).num_defval as usize).wrapping_mul(size_of::<AttrDefault>()),
            );
            /* num_defval > 0: num_defval - 1 is at least 0 */
            i = (*cpy).num_defval as c_int - 1;
            while i >= 0 {
                (*(*cpy).defval.offset(i as isize)).adbin =
                    pstrdup((*(*constr).defval.offset(i as isize)).adbin);
                i -= 1;
            }
        }

        if !(*constr).missing.is_null() {
            /* natts converted to size_t */
            (*cpy).missing =
                palloc(((*tupdesc).natts as usize).wrapping_mul(size_of::<AttrMissing>()))
                    as *mut AttrMissing;
            memcpy(
                (*cpy).missing as *mut c_void,
                (*constr).missing as *const c_void,
                ((*tupdesc).natts as usize).wrapping_mul(size_of::<AttrMissing>()),
            );
            /* natts >= 0 here */
            i = (*tupdesc).natts - 1;
            while i >= 0 {
                if (*(*constr).missing.offset(i as isize)).am_present {
                    let attr: *mut CompactAttribute = TupleDescCompactAttr(tupdesc, i);

                    (*(*cpy).missing.offset(i as isize)).am_value = datumCopy(
                        (*(*constr).missing.offset(i as isize)).am_value,
                        (*attr).attbyval,
                        (*attr).attlen as c_int,
                    );
                }
                i -= 1;
            }
        }

        (*cpy).num_check = (*constr).num_check;
        if (*cpy).num_check > 0 {
            /* the uint16 is promoted to int, then converted to size_t */
            (*cpy).check =
                palloc(((*cpy).num_check as usize).wrapping_mul(size_of::<ConstrCheck>()))
                    as *mut ConstrCheck;
            memcpy(
                (*cpy).check as *mut c_void,
                (*constr).check as *const c_void,
                ((*cpy).num_check as usize).wrapping_mul(size_of::<ConstrCheck>()),
            );
            /* num_check > 0: num_check - 1 is at least 0 */
            i = (*cpy).num_check as c_int - 1;
            while i >= 0 {
                let dst: *mut ConstrCheck = (*cpy).check.offset(i as isize);
                let src: *mut ConstrCheck = (*constr).check.offset(i as isize);

                (*dst).ccname = pstrdup((*src).ccname);
                (*dst).ccbin = pstrdup((*src).ccbin);
                (*dst).ccenforced = (*src).ccenforced;
                (*dst).ccvalid = (*src).ccvalid;
                (*dst).ccnoinherit = (*src).ccnoinherit;
                i -= 1;
            }
        }

        (*desc).constr = cpy;
    }

    /* We can copy the tuple type identification, too */
    (*desc).tdtypeid = (*tupdesc).tdtypeid;
    (*desc).tdtypmod = (*tupdesc).tdtypmod;

    if (*tupdesc).tdtypeid != RECORDOID as Oid {
        CopyTupleDescVersions(desc, tupdesc);
    }

    TupleDescFinalize(desc);

    desc
}

/*
 * TupleDescCopySize
 *		Return the number of bytes TupleDescCopySized() needs to copy src.
 *
 * In the back branches this includes the attribute version storage, so that
 * the copy is laid out like a descriptor allocated by
 * CreateTemplateTupleDesc().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleDescCopySize(src: TupleDesc) -> Size {
    MAXALIGN(TupleDescSize(src)).wrapping_add(TupleDescVersionDataSize((*src).natts))
}

/*
 * Implementation of TupleDescCopy() and TupleDescCopySized(): flat-copy the
 * header and attribute arrays of src into dst.
 */
unsafe fn TupleDescCopyInternal(dst: TupleDesc, src: TupleDesc) {
    memcpy(dst as *mut c_void, src as *const c_void, TupleDescSize(src));

    /*
     * Since we're not copying constraints and defaults, clear fields
     * associated with them.
     */
    let mut i: c_int = 0;
    while i < (*dst).natts {
        let att: Form_pg_attribute = TupleDescAttr(dst, i);

        (*att).attnotnull = false;
        (*att).atthasdef = false;
        (*att).atthasmissing = false;
        (*att).attidentity = 0;
        (*att).attgenerated = 0;

        populate_compact_attribute(dst, i);
        i += 1;
    }
    (*dst).constr = null_mut();

    /*
     * Also, assume the destination is not to be ref-counted.  (Copying the
     * source's refcount would be wrong in any case.)
     */
    (*dst).tdrefcount = -1;

    TupleDescFinalize(dst);
}

/*
 * TupleDescCopySized
 *		Copy a tuple descriptor into caller-supplied memory of dstsize bytes.
 *		The memory may be shared memory mapped at any address, and must
 *		be sufficient to hold TupleDescCopySize(src) bytes.
 *
 * !!! Constraints and defaults are not copied !!!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleDescCopySized(dst: TupleDesc, dstsize: Size, src: TupleDesc) {
    pg_func!(TupleDescCopySized);
    let sz: Size = TupleDescCopySize(src);
    let tvdata: *mut TupleDescVersionData;

    if dstsize < sz {
        elog!(
            ERROR,
            "insufficient space to copy tuple descriptor: %zu bytes, need %zu",
            dstsize,
            sz
        );
    }

    /* Flat-copy the header and attribute arrays */
    TupleDescCopyInternal(dst, src);

    /*
     * Fill in the version storage.  A !RECORDOID source has to have version
     * storage, copy it.  RECORDOID descriptors aren't versioned, and the
     * source could theoretically be a copy made with TupleDescCopy(), lacking
     * the version storage; don't read it and initialize it as
     * CreateTemplateTupleDesc() does.
     */
    tvdata = TupleDescGetVersionData(dst);
    if (*src).tdtypeid != RECORDOID as Oid {
        /* verifies that the source has a valid array */
        let _ = TupleDescVersionArray(src);
        memcpy(
            tvdata as *mut c_void,
            TupleDescGetVersionData(src) as *const c_void,
            TupleDescVersionDataSize((*src).natts),
        );
    } else {
        memset(
            tvdata as *mut c_void,
            0,
            TupleDescVersionDataSize((*src).natts),
        );
        (*tvdata).magic = TUPLEDESC_VERSION_MAGIC;
    }
}

/*
 * TupleDescCopy
 *		Copy a tuple descriptor into caller-supplied memory.
 *		The memory may be shared memory mapped at any address, and must
 *		be sufficient to hold TupleDescSize(src) bytes.
 *
 *		Only supports RECORDOID tupledescs, see TupleDescCopySized() for a
 *		version without that restriction.
 *
 * !!! Constraints and defaults are not copied !!!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleDescCopy(dst: TupleDesc, src: TupleDesc) {
    pg_func!(TupleDescCopy);
    /*
     * See "Version storage in tuple descriptors" in
     * src/backend/catalog/README.attver.md
     */
    if (*src).tdtypeid != RECORDOID as Oid {
        ereport!(
            ERROR,
            errmsg_internal!("TupleDescCopy() only supports RECORDOID tupledescs"),
            errhint_internal!("Use TupleDescCopySized() instead.")
        );
    }

    /* Flat-copy the header and attribute arrays */
    TupleDescCopyInternal(dst, src);
}

/*
 * TupleDescCopyEntry
 *		This function copies a single attribute structure from one tuple
 *		descriptor to another.
 *
 * !!! Constraints and defaults are not copied !!!
 *
 * The caller must take care of calling TupleDescFinalize() on 'dst' once all
 * TupleDesc changes have been made.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleDescCopyEntry(
    dst: TupleDesc,
    dstAttno: AttrNumber,
    src: TupleDesc,
    srcAttno: AttrNumber,
) {
    /* the AttrNumbers are promoted to int: subtracting 1 cannot overflow */
    let dstAtt: Form_pg_attribute = TupleDescAttr(dst, dstAttno as c_int - 1);
    let srcAtt: Form_pg_attribute = TupleDescAttr(src, srcAttno as c_int - 1);

    /*
     * sanity checks
     */
    Assert!(!src.is_null());
    Assert!(!dst.is_null());
    Assert!(srcAttno >= 1);
    Assert!(srcAttno as c_int <= (*src).natts);
    Assert!(dstAttno >= 1);
    Assert!(dstAttno as c_int <= (*dst).natts);

    memcpy(
        dstAtt as *mut c_void,
        srcAtt as *const c_void,
        ATTRIBUTE_FIXED_PART_SIZE,
    );

    (*dstAtt).attnum = dstAttno;

    /* since we're not copying constraints or defaults, clear these */
    (*dstAtt).attnotnull = false;
    (*dstAtt).atthasdef = false;
    (*dstAtt).atthasmissing = false;
    (*dstAtt).attidentity = 0;
    (*dstAtt).attgenerated = 0;

    populate_compact_attribute(dst, dstAttno as c_int - 1);
}

/*
 * TupleDescFinalize
 *		Finalize the given TupleDesc.  This must be called after the
 *		attributes arrays have been populated or adjusted by any code.
 *
 * Must be called after populate_compact_attribute() and before
 * BlessTupleDesc().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleDescFinalize(tupdesc: TupleDesc) {
    let mut firstNonCachedOffsetAttr: c_int = 0;
    let mut firstNonGuaranteedAttr: c_int = (*tupdesc).natts;
    let mut off: c_int = 0;

    let mut i: c_int = 0;
    while i < (*tupdesc).natts {
        let cattr: *mut CompactAttribute = TupleDescCompactAttr(tupdesc, i);
        let attr: Form_pg_attribute = TupleDescAttr(tupdesc, i);

        /*
         * Find the highest attnum which is guaranteed to exist in all tuples
         * in the table.  We currently only pay attention to byval attributes
         * to allow additional optimizations during tuple deformation.
         */
        if firstNonGuaranteedAttr == (*tupdesc).natts
            && ((*cattr).attnullability != ATTNULLABLE_VALID as c_char
                || !(*cattr).attbyval
                || CompactAttribute::atthasmissing_raw(cattr)
                || CompactAttribute::attisdropped_raw(cattr)
                || (*cattr).attlen <= 0
                || (*attr).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char)
        {
            firstNonGuaranteedAttr = i;
        }

        /*
         * Don't cache offsets beyond fixed-width attributes.  Virtual
         * generated attributes are stored as NULLs in the tuple, so we don't
         * cache offsets beyond these.
         */
        if (*cattr).attlen <= 0 || (*attr).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
            break;
        }

        /* TYPEALIGN's uintptr_t result is stored back in the int */
        off = att_nominal_alignby(off as usize, (*cattr).attalignby as usize) as c_int;

        /*
         * attcacheoff is an int16, so don't try to cache any offsets larger
         * than will fit in that type.  Any attributes which are offset more
         * than 2^15 are likely due to variable-length attributes.  Since we
         * don't cache offsets for or beyond variable-length attributes, using
         * an int16 rather than an int32 here is unlikely to cost us anything.
         */
        if off > PG_INT16_MAX {
            break;
        }

        (*cattr).attcacheoff = off as int16;

        /* off <= PG_INT16_MAX and attlen an int16: the int sum cannot overflow */
        off += (*cattr).attlen as c_int;
        firstNonCachedOffsetAttr = i + 1;
        i += 1;
    }

    (*tupdesc).firstNonCachedOffsetAttr = firstNonCachedOffsetAttr;
    (*tupdesc).firstNonGuaranteedAttr = firstNonGuaranteedAttr;
}

/*
 * Free a TupleDesc including all substructure
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FreeTupleDesc(tupdesc: TupleDesc) {
    let mut i: c_int;

    /*
     * Possibly this should assert tdrefcount == 0, to disallow explicit
     * freeing of un-refcounted tupdescs?
     */
    Assert!((*tupdesc).tdrefcount <= 0);

    if !(*tupdesc).constr.is_null() {
        if (*(*tupdesc).constr).num_defval > 0 {
            let attrdef: *mut AttrDefault = (*(*tupdesc).constr).defval;

            /* num_defval > 0: num_defval - 1 is at least 0 */
            i = (*(*tupdesc).constr).num_defval as c_int - 1;
            while i >= 0 {
                pfree((*attrdef.offset(i as isize)).adbin as *mut c_void);
                i -= 1;
            }
            pfree(attrdef as *mut c_void);
        }
        if !(*(*tupdesc).constr).missing.is_null() {
            let attrmiss: *mut AttrMissing = (*(*tupdesc).constr).missing;

            /* natts >= 0 */
            i = (*tupdesc).natts - 1;
            while i >= 0 {
                if (*attrmiss.offset(i as isize)).am_present
                    && !(*TupleDescAttr(tupdesc, i)).attbyval
                {
                    pfree(DatumGetPointer((*attrmiss.offset(i as isize)).am_value));
                }
                i -= 1;
            }
            pfree(attrmiss as *mut c_void);
        }
        if (*(*tupdesc).constr).num_check > 0 {
            let check: *mut ConstrCheck = (*(*tupdesc).constr).check;

            /* num_check > 0: num_check - 1 is at least 0 */
            i = (*(*tupdesc).constr).num_check as c_int - 1;
            while i >= 0 {
                pfree((*check.offset(i as isize)).ccname as *mut c_void);
                pfree((*check.offset(i as isize)).ccbin as *mut c_void);
                i -= 1;
            }
            pfree(check as *mut c_void);
        }
        pfree((*tupdesc).constr as *mut c_void);
    }

    pfree(tupdesc as *mut c_void);
}

/*
 * Increment the reference count of a tupdesc, and log the reference in
 * CurrentResourceOwner.
 *
 * Do not apply this to tupdescs that are not being refcounted.  (Use the
 * macro PinTupleDesc for tupdescs of uncertain status.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IncrTupleDescRefCount(tupdesc: TupleDesc) {
    Assert!((*tupdesc).tdrefcount >= 0);

    ResourceOwnerEnlarge(CurrentResourceOwner);
    (*tupdesc).tdrefcount = (*tupdesc).tdrefcount.wrapping_add(1);
    ResourceOwnerRememberTupleDesc(CurrentResourceOwner, tupdesc);
}

/*
 * Decrement the reference count of a tupdesc, remove the corresponding
 * reference from CurrentResourceOwner, and free the tupdesc if no more
 * references remain.
 *
 * Do not apply this to tupdescs that are not being refcounted.  (Use the
 * macro ReleaseTupleDesc for tupdescs of uncertain status.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DecrTupleDescRefCount(tupdesc: TupleDesc) {
    Assert!((*tupdesc).tdrefcount > 0);

    ResourceOwnerForgetTupleDesc(CurrentResourceOwner, tupdesc);
    (*tupdesc).tdrefcount = (*tupdesc).tdrefcount.wrapping_sub(1);
    if (*tupdesc).tdrefcount == 0 {
        FreeTupleDesc(tupdesc);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleDescGetVersion(tupdesc: TupleDesc) -> XLogRecPtr {
    /*
     * RECORDOID descriptors are often created by copying the descriptor of a
     * named composite type and relabeling the copy. The versions of the named
     * type remain in the copy, but don't apply to it.
     *
     * Also, RECORDOID descriptors might have been allocated via
     * TupleDescSize() + TupleDescCopy(). We don't have the extra allocated
     * memory in that case, so we'd better not access it.
     */
    if (*tupdesc).tdtypeid == RECORDOID as Oid {
        return InvalidXLogRecPtr as XLogRecPtr;
    }
    *TupleDescVersionArray(tupdesc).offset(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleDescSetVersion(tupdesc: TupleDesc, version: XLogRecPtr) {
    Assert!((*tupdesc).tdtypeid != RECORDOID as Oid);

    *TupleDescVersionArray(tupdesc).offset(0) = version;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleDescGetAttrVersion(
    tupdesc: TupleDesc,
    attnum: AttrNumber,
) -> XLogRecPtr {
    Assert!(attnum >= 1 && attnum as c_int <= (*tupdesc).natts);
    /* see TupleDescGetVersion() */
    if (*tupdesc).tdtypeid == RECORDOID as Oid {
        return InvalidXLogRecPtr as XLogRecPtr;
    }
    *TupleDescVersionArray(tupdesc).offset(attnum as isize)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleDescSetAttrVersion(
    tupdesc: TupleDesc,
    attnum: AttrNumber,
    version: XLogRecPtr,
) {
    Assert!(
        attnum >= 1
            && attnum as c_int <= (*tupdesc).natts
            && (*tupdesc).tdtypeid != RECORDOID as Oid
    );
    *TupleDescVersionArray(tupdesc).offset(attnum as isize) = version;
}

/*
 * Compare two TupleDesc structures for logical equality
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn equalTupleDescs(tupdesc1: TupleDesc, tupdesc2: TupleDesc) -> bool {
    let mut i: c_int;
    let mut n: c_int;

    if (*tupdesc1).natts != (*tupdesc2).natts {
        return false;
    }
    if (*tupdesc1).tdtypeid != (*tupdesc2).tdtypeid {
        return false;
    }

    /*
     * Need to take the version into account, otherwise
     * RelationRebuildRelation() will consider two tupledescs that differ just
     * by version equal and not swap them.
     */
    if TupleDescGetVersion(tupdesc1) != TupleDescGetVersion(tupdesc2) {
        return false;
    }

    /* tdtypmod and tdrefcount are not checked */

    i = 0;
    while i < (*tupdesc1).natts {
        let attr1: Form_pg_attribute = TupleDescAttr(tupdesc1, i);
        let attr2: Form_pg_attribute = TupleDescAttr(tupdesc2, i);

        /*
         * We do not need to check every single field here: we can disregard
         * attrelid and attnum (which were used to place the row in the attrs
         * array in the first place).  It might look like we could dispense
         * with checking attlen/attbyval/attalign, since these are derived
         * from atttypid; but in the case of dropped columns we must check
         * them (since atttypid will be zero for all dropped columns) and in
         * general it seems safer to check them always.
         *
         * We intentionally ignore atthasmissing, since that's not very
         * relevant in tupdescs, which lack the attmissingval field.
         */
        if strcmp(
            NameStr(&raw const (*attr1).attname),
            NameStr(&raw const (*attr2).attname),
        ) != 0
        {
            return false;
        }
        if (*attr1).atttypid != (*attr2).atttypid {
            return false;
        }
        if (*attr1).attlen != (*attr2).attlen {
            return false;
        }
        if (*attr1).attndims != (*attr2).attndims {
            return false;
        }
        if (*attr1).atttypmod != (*attr2).atttypmod {
            return false;
        }
        if (*attr1).attbyval != (*attr2).attbyval {
            return false;
        }
        if (*attr1).attalign != (*attr2).attalign {
            return false;
        }
        if (*attr1).attstorage != (*attr2).attstorage {
            return false;
        }
        if (*attr1).attcompression != (*attr2).attcompression {
            return false;
        }
        if (*attr1).attnotnull != (*attr2).attnotnull {
            return false;
        }

        /*
         * When the column has a not-null constraint, we also need to consider
         * its validity aspect, which only manifests in CompactAttribute->
         * attnullability, so verify that.
         */
        if (*attr1).attnotnull {
            let cattr1: *mut CompactAttribute = TupleDescCompactAttr(tupdesc1, i);
            let cattr2: *mut CompactAttribute = TupleDescCompactAttr(tupdesc2, i);

            Assert!((*cattr1).attnullability != ATTNULLABLE_UNKNOWN as c_char);
            Assert!(
                ((*cattr1).attnullability == ATTNULLABLE_UNKNOWN as c_char)
                    == ((*cattr2).attnullability == ATTNULLABLE_UNKNOWN as c_char)
            );

            if (*cattr1).attnullability != (*cattr2).attnullability {
                return false;
            }
        }
        if (*attr1).atthasdef != (*attr2).atthasdef {
            return false;
        }
        if (*attr1).attidentity != (*attr2).attidentity {
            return false;
        }
        if (*attr1).attgenerated != (*attr2).attgenerated {
            return false;
        }
        if (*attr1).attisdropped != (*attr2).attisdropped {
            return false;
        }
        if (*attr1).attislocal != (*attr2).attislocal {
            return false;
        }
        if (*attr1).attinhcount != (*attr2).attinhcount {
            return false;
        }
        if (*attr1).attcollation != (*attr2).attcollation {
            return false;
        }
        /* variable-length fields are not even present... */
        i += 1;
    }

    if !(*tupdesc1).constr.is_null() {
        let constr1: *mut TupleConstr = (*tupdesc1).constr;
        let constr2: *mut TupleConstr = (*tupdesc2).constr;

        if constr2.is_null() {
            return false;
        }
        if (*constr1).has_not_null != (*constr2).has_not_null {
            return false;
        }
        if (*constr1).has_generated_stored != (*constr2).has_generated_stored {
            return false;
        }
        if (*constr1).has_generated_virtual != (*constr2).has_generated_virtual {
            return false;
        }
        n = (*constr1).num_defval as c_int;
        if n != (*constr2).num_defval as c_int {
            return false;
        }
        /* We assume here that both AttrDefault arrays are in adnum order */
        i = 0;
        while i < n {
            let defval1: *mut AttrDefault = (*constr1).defval.offset(i as isize);
            let defval2: *mut AttrDefault = (*constr2).defval.offset(i as isize);

            if (*defval1).adnum != (*defval2).adnum {
                return false;
            }
            if strcmp((*defval1).adbin, (*defval2).adbin) != 0 {
                return false;
            }
            i += 1;
        }
        if !(*constr1).missing.is_null() {
            if (*constr2).missing.is_null() {
                return false;
            }
            i = 0;
            while i < (*tupdesc1).natts {
                let missval1: *mut AttrMissing = (*constr1).missing.offset(i as isize);
                let missval2: *mut AttrMissing = (*constr2).missing.offset(i as isize);

                if (*missval1).am_present != (*missval2).am_present {
                    return false;
                }
                if (*missval1).am_present {
                    let missatt1: *mut CompactAttribute = TupleDescCompactAttr(tupdesc1, i);

                    if !datumIsEqual(
                        (*missval1).am_value,
                        (*missval2).am_value,
                        (*missatt1).attbyval,
                        (*missatt1).attlen as c_int,
                    ) {
                        return false;
                    }
                }
                i += 1;
            }
        } else if !(*constr2).missing.is_null() {
            return false;
        }
        n = (*constr1).num_check as c_int;
        if n != (*constr2).num_check as c_int {
            return false;
        }

        /*
         * Similarly, we rely here on the ConstrCheck entries being sorted by
         * name.  If there are duplicate names, the outcome of the comparison
         * is uncertain, but that should not happen.
         */
        i = 0;
        while i < n {
            let check1: *mut ConstrCheck = (*constr1).check.offset(i as isize);
            let check2: *mut ConstrCheck = (*constr2).check.offset(i as isize);

            if !(strcmp((*check1).ccname, (*check2).ccname) == 0
                && strcmp((*check1).ccbin, (*check2).ccbin) == 0
                && (*check1).ccenforced == (*check2).ccenforced
                && (*check1).ccvalid == (*check2).ccvalid
                && (*check1).ccnoinherit == (*check2).ccnoinherit)
            {
                return false;
            }
            i += 1;
        }
    } else if !(*tupdesc2).constr.is_null() {
        return false;
    }
    true
}

/*
 * equalRowTypes
 *
 * This determines whether two tuple descriptors have equal row types.  This
 * only checks those fields in pg_attribute that are applicable for row types,
 * while ignoring those fields that define the physical row storage or those
 * that define table column metadata.
 *
 * Specifically, this checks:
 *
 * - same number of attributes
 * - same composite type ID (but could both be zero)
 * - corresponding attributes (in order) have same the name, type, typmod,
 *   collation
 * - corresponding dropped attributes have the same width and alignment
 *   (needed because no other test reliably detects pairs of dropped
 *   attributes whose types would otherwise make tuple deformation unsafe)
 * - the versions of the descriptors
 *
 * This is used to check whether two record types are compatible, whether
 * function return row types are the same, and other similar situations.
 *
 * (XXX There was some discussion whether attndims should be checked here, but
 * for now it has been decided not to.)
 *
 * Note: We deliberately do not check the tdtypmod field.  This allows
 * typcache.c to use this routine to see if a cached record type matches a
 * requested type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn equalRowTypes(tupdesc1: TupleDesc, tupdesc2: TupleDesc) -> bool {
    if (*tupdesc1).natts != (*tupdesc2).natts {
        return false;
    }
    if (*tupdesc1).tdtypeid != (*tupdesc2).tdtypeid {
        return false;
    }

    /*
     * For !RECORDOID style descriptors, check that the versions match. That's
     * important, as several callers assume that they can continue to use the
     * old descriptor if this function returns true - which in turn can
     * trigger errors about version mismatches. Note that this does not make
     * this function much more aggressive, even without this check we'd return
     * false for descriptors of two tables with equivalent schemas, due to the
     * tdtypeid check above.
     *
     * We explicitly do *not* perform this check in the RECORDOID case (see
     * also function comment): For one, the version is not normally set for
     * RECORDOID descriptors, for another, these are transient types, so it's
     * normal to transfer data between semantically equivalent, but separately
     * instantiated descriptors.
     */
    if (*tupdesc1).tdtypeid != RECORDOID as Oid
        && TupleDescGetVersion(tupdesc1) != TupleDescGetVersion(tupdesc2)
    {
        return false;
    }

    let mut i: c_int = 0;
    while i < (*tupdesc1).natts {
        let attr1: Form_pg_attribute = TupleDescAttr(tupdesc1, i);
        let attr2: Form_pg_attribute = TupleDescAttr(tupdesc2, i);

        if strcmp(
            NameStr(&raw const (*attr1).attname),
            NameStr(&raw const (*attr2).attname),
        ) != 0
        {
            return false;
        }
        if (*attr1).atttypid != (*attr2).atttypid {
            return false;
        }
        if (*attr1).atttypmod != (*attr2).atttypmod {
            return false;
        }
        if (*attr1).attcollation != (*attr2).attcollation {
            return false;
        }

        /* Record types derived from tables could have dropped fields. */
        if (*attr1).attisdropped != (*attr2).attisdropped {
            return false;
        }

        /*
         * Dropped fields could have incompatible lengths/alignments (can't
         * rely on atttypid for this)
         */
        if (*attr1).attisdropped {
            if (*attr1).attlen != (*attr2).attlen {
                return false;
            }
            if (*attr1).attalign != (*attr2).attalign {
                return false;
            }
        }
        i += 1;
    }

    true
}

/*
 * hashRowType
 *
 * If two tuple descriptors would be considered equal by equalRowTypes()
 * then their hash value will be equal according to this function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashRowType(desc: TupleDesc) -> uint32 {
    let mut s: uint32;
    let mut i: c_int;

    /* natts is converted to the uint32 hash_bytes_uint32 takes */
    s = hash_combine(0, hash_bytes_uint32((*desc).natts as uint32));
    s = hash_combine(s, hash_bytes_uint32((*desc).tdtypeid));
    i = 0;
    while i < (*desc).natts {
        s = hash_combine(s, hash_bytes_uint32((*TupleDescAttr(desc, i)).atttypid));
        i += 1;
    }

    s
}

/*
 * TupleDescInitEntry
 *		This function initializes a single attribute structure in
 *		a previously allocated tuple descriptor.
 *
 * If attributeName is NULL, the attname field is set to an empty string
 * (this is for cases where we don't know or need a name for the field).
 * Also, some callers use this function to change the datatype-related fields
 * in an existing tupdesc; they pass attributeName = NameStr(att->attname)
 * to indicate that the attname field shouldn't be modified.
 *
 * Note that attcollation is set to the default for the specified datatype.
 * If a nondefault collation is needed, insert it afterwards using
 * TupleDescInitEntryCollation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleDescInitEntry(
    desc: TupleDesc,
    attributeNumber: AttrNumber,
    attributeName: *const c_char,
    oidtypeid: Oid,
    typmod: int32,
    attdim: c_int,
) {
    pg_func!(TupleDescInitEntry);
    let att: Form_pg_attribute;

    /*
     * sanity checks
     */
    Assert!(!desc.is_null());
    Assert!(attributeNumber >= 1);
    Assert!(attributeNumber as c_int <= (*desc).natts);
    Assert!(attdim >= 0);
    Assert!(attdim <= PG_INT16_MAX);

    /*
     * initialize the attribute fields
     */
    /* the AttrNumber is promoted to int: subtracting 1 cannot overflow */
    att = TupleDescAttr(desc, attributeNumber as c_int - 1);

    (*att).attrelid = 0; /* dummy value */

    /*
     * Note: attributeName can be NULL, because the planner doesn't always
     * fill in valid resname values in targetlists, particularly for resjunk
     * attributes. Also, do nothing if caller wants to re-use the old attname.
     */
    if attributeName.is_null() {
        MemSet(NameStr(&raw const (*att).attname), 0, NAMEDATALEN as Size);
    } else if !core::ptr::eq(
        attributeName,
        NameStr(&raw const (*att).attname) as *const c_char,
    ) {
        namestrcpy(&raw mut (*att).attname, attributeName);
    }

    (*att).atttypmod = typmod;

    (*att).attnum = attributeNumber;
    /* the int is converted to the int16 field */
    (*att).attndims = attdim as int16;

    (*att).attnotnull = false;
    (*att).atthasdef = false;
    (*att).atthasmissing = false;
    (*att).attidentity = 0;
    (*att).attgenerated = 0;
    (*att).attisdropped = false;
    (*att).attislocal = true;
    (*att).attinhcount = 0;
    /* variable-length fields are not present in tupledescs */

    /*
     * PERF: the pg_type fields come from the memo in lsyscache.rs, which
     * holds what the catalog cache would return (see the comment there).
     */
    if !pg_rs_type_memo_tupdesc(
        oidtypeid,
        &raw mut (*att).attlen,
        &raw mut (*att).attbyval,
        &raw mut (*att).attalign,
        &raw mut (*att).attstorage,
        &raw mut (*att).attcollation,
    ) {
        elog!(ERROR, "cache lookup failed for type %u", oidtypeid);
    }

    (*att).atttypid = oidtypeid;
    (*att).attcompression = InvalidCompressionMethod as c_char;

    populate_compact_attribute(desc, attributeNumber as c_int - 1);
}

unsafe extern "C" {
    /* utils/cache/lsyscache.rs */
    fn pg_rs_type_memo_tupdesc(
        typid: Oid,
        typlen: *mut int16,
        typbyval: *mut bool,
        typalign: *mut c_char,
        typstorage: *mut c_char,
        typcollation: *mut Oid,
    ) -> bool;
}

/*
 * TupleDescInitBuiltinEntry
 *		Initialize a tuple descriptor without catalog access.  Only
 *		a limited range of builtin types are supported.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleDescInitBuiltinEntry(
    desc: TupleDesc,
    attributeNumber: AttrNumber,
    attributeName: *const c_char,
    oidtypeid: Oid,
    typmod: int32,
    attdim: c_int,
) {
    pg_func!(TupleDescInitBuiltinEntry);
    let att: Form_pg_attribute;

    /* sanity checks */
    Assert!(!desc.is_null());
    Assert!(attributeNumber >= 1);
    Assert!(attributeNumber as c_int <= (*desc).natts);
    Assert!(attdim >= 0);
    Assert!(attdim <= PG_INT16_MAX);

    /* initialize the attribute fields */
    /* the AttrNumber is promoted to int: subtracting 1 cannot overflow */
    att = TupleDescAttr(desc, attributeNumber as c_int - 1);
    (*att).attrelid = 0; /* dummy value */

    /* unlike TupleDescInitEntry, we require an attribute name */
    Assert!(!attributeName.is_null());
    namestrcpy(&raw mut (*att).attname, attributeName);

    (*att).atttypmod = typmod;

    (*att).attnum = attributeNumber;
    /* the int is converted to the int16 field */
    (*att).attndims = attdim as int16;

    (*att).attnotnull = false;
    (*att).atthasdef = false;
    (*att).atthasmissing = false;
    (*att).attidentity = 0;
    (*att).attgenerated = 0;
    (*att).attisdropped = false;
    (*att).attislocal = true;
    (*att).attinhcount = 0;
    /* variable-length fields are not present in tupledescs */

    (*att).atttypid = oidtypeid;

    /*
     * Our goal here is to support just enough types to let basic builtin
     * commands work without catalog access - e.g. so that we can do certain
     * things even in processes that are not connected to a database.
     */
    match oidtypeid {
        x if x == TEXTOID as Oid || x == TEXTARRAYOID as Oid => {
            (*att).attlen = -1;
            (*att).attbyval = false;
            (*att).attalign = TYPALIGN_INT as c_char;
            (*att).attstorage = TYPSTORAGE_EXTENDED as c_char;
            (*att).attcompression = InvalidCompressionMethod as c_char;
            (*att).attcollation = DEFAULT_COLLATION_OID as Oid;
        }

        x if x == BOOLOID as Oid => {
            (*att).attlen = 1;
            (*att).attbyval = true;
            (*att).attalign = TYPALIGN_CHAR as c_char;
            (*att).attstorage = TYPSTORAGE_PLAIN as c_char;
            (*att).attcompression = InvalidCompressionMethod as c_char;
            (*att).attcollation = InvalidOid;
        }

        x if x == INT4OID as Oid => {
            (*att).attlen = 4;
            (*att).attbyval = true;
            (*att).attalign = TYPALIGN_INT as c_char;
            (*att).attstorage = TYPSTORAGE_PLAIN as c_char;
            (*att).attcompression = InvalidCompressionMethod as c_char;
            (*att).attcollation = InvalidOid;
        }

        x if x == INT8OID as Oid => {
            (*att).attlen = 8;
            (*att).attbyval = true;
            (*att).attalign = TYPALIGN_DOUBLE as c_char;
            (*att).attstorage = TYPSTORAGE_PLAIN as c_char;
            (*att).attcompression = InvalidCompressionMethod as c_char;
            (*att).attcollation = InvalidOid;
        }

        x if x == OIDOID as Oid => {
            (*att).attlen = 4;
            (*att).attbyval = true;
            (*att).attalign = TYPALIGN_INT as c_char;
            (*att).attstorage = TYPSTORAGE_PLAIN as c_char;
            (*att).attcompression = InvalidCompressionMethod as c_char;
            (*att).attcollation = InvalidOid;
        }

        _ => {
            elog!(ERROR, "unsupported type %u", oidtypeid);
        }
    }

    populate_compact_attribute(desc, attributeNumber as c_int - 1);
}

/*
 * TupleDescInitEntryCollation
 *
 * Assign a nondefault collation to a previously initialized tuple descriptor
 * entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleDescInitEntryCollation(
    desc: TupleDesc,
    attributeNumber: AttrNumber,
    collationid: Oid,
) {
    /*
     * sanity checks
     */
    Assert!(!desc.is_null());
    Assert!(attributeNumber >= 1);
    Assert!(attributeNumber as c_int <= (*desc).natts);

    /* the AttrNumber is promoted to int: subtracting 1 cannot overflow */
    (*TupleDescAttr(desc, attributeNumber as c_int - 1)).attcollation = collationid;
}

/*
 * BuildDescFromLists
 *
 * Build a TupleDesc given lists of column names (as String nodes),
 * column type OIDs, typmods, and collation OIDs.
 *
 * No constraints are generated.
 *
 * This is for use with functions returning RECORD.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BuildDescFromLists(
    names: *const List,
    types: *const List,
    typmods: *const List,
    collations: *const List,
) -> TupleDesc {
    let natts: c_int;
    let mut attnum: AttrNumber;
    let mut l1: *mut ListCell;
    let mut l2: *mut ListCell;
    let mut l3: *mut ListCell;
    let mut l4: *mut ListCell;
    let desc: TupleDesc;

    natts = list_length(names);
    Assert!(natts == list_length(types));
    Assert!(natts == list_length(typmods));
    Assert!(natts == list_length(collations));

    /*
     * allocate a new tuple descriptor
     */
    desc = CreateTemplateTupleDesc(natts);

    attnum = 0;
    forfour!(l1, names, l2, types, l3, typmods, l4, collations, {
        let attname: *mut c_char = strVal(*lfirst(l1));
        let atttypid: Oid = lfirst_oid(l2);
        let atttypmod: int32 = *lfirst_int(l3);
        let attcollation: Oid = lfirst_oid(l4);

        /* int16 ++ in the C: promoted to int, converted back (wraps past 32767) */
        attnum = attnum.wrapping_add(1);

        TupleDescInitEntry(desc, attnum, attname, atttypid, atttypmod, 0);
        TupleDescInitEntryCollation(desc, attnum, attcollation);
    });

    TupleDescFinalize(desc);

    desc
}

/*
 * Get default expression (or NULL if none) for the given attribute number.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleDescGetDefault(tupdesc: TupleDesc, attnum: AttrNumber) -> *mut Node {
    let mut result: *mut Node = null_mut();

    if !(*tupdesc).constr.is_null() {
        let attrdef: *mut AttrDefault = (*(*tupdesc).constr).defval;

        let mut i: c_int = 0;
        /* num_defval, a uint16, is promoted to int for the comparison */
        while i < (*(*tupdesc).constr).num_defval as c_int {
            if (*attrdef.offset(i as isize)).adnum == attnum {
                result = stringToNode((*attrdef.offset(i as isize)).adbin) as *mut Node;
                break;
            }
            i += 1;
        }
    }

    result
}

/* ResourceOwner callbacks */

unsafe extern "C" fn ResOwnerReleaseTupleDesc(res: Datum) {
    let tupdesc: TupleDesc = DatumGetPointer(res) as TupleDesc;

    /* Like DecrTupleDescRefCount, but don't call ResourceOwnerForget() */
    Assert!((*tupdesc).tdrefcount > 0);
    (*tupdesc).tdrefcount = (*tupdesc).tdrefcount.wrapping_sub(1);
    if (*tupdesc).tdrefcount == 0 {
        FreeTupleDesc(tupdesc);
    }
}

unsafe extern "C" fn ResOwnerPrintTupleDesc(res: Datum) -> *mut c_char {
    let tupdesc: TupleDesc = DatumGetPointer(res) as TupleDesc;

    psprintf!(
        "TupleDesc %p (%u,%d)",
        tupdesc as *mut c_void,
        (*tupdesc).tdtypeid,
        (*tupdesc).tdtypmod
    )
}

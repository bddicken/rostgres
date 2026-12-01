/*-------------------------------------------------------------------------
 *
 * expandedrecord.rs
 *	  Functions for manipulating composite expanded objects.
 *
 * This module supports "expanded objects" (cf. expandeddatum.h) that can
 * store values of named composite types, domains over named composite types,
 * and record types (registered or anonymous).
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/expandedrecord.rs
 *
 * Ported from expandedrecord.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(make_expanded_record_from_typeid(_, _, _));
pg_check_decl!(make_expanded_record_from_tupdesc(_, _));
pg_check_decl!(make_expanded_record_from_exprecord(_, _));
pg_check_decl!(expanded_record_set_tuple(_, _, _, _));
pg_check_decl!(make_expanded_record_from_datum(_, _));
pg_check_decl!(expanded_record_fetch_tupdesc(_));
pg_check_decl!(expanded_record_get_tuple(_));
pg_check_decl!(DatumGetExpandedRecord(_));
pg_check_decl!(deconstruct_expanded_record(_));
pg_check_decl!(expanded_record_lookup_field(_, _, _));
pg_check_decl!(expanded_record_fetch_field(_, _, _));
pg_check_decl!(expanded_record_set_field_internal(_, _, _, _, _, _));
pg_check_decl!(expanded_record_set_fields(_, _, _, _));

/* "Methods" required for an expanded object */
/*
 * ER_get_flat_size and ER_flatten_into are static in the C, but are called
 * through the function pointers of the table below, so they have the C ABI.
 */
static ER_methods: ExpandedObjectMethods = ExpandedObjectMethods {
    get_flat_size: Some(ER_get_flat_size),
    flatten_into: Some(ER_flatten_into),
};

/* Other local functions */
/*
 * ER_mc_callback is static in the C, but is called through the function
 * pointer of a MemoryContextCallback, so it has the C ABI.
 *
 * check_domain_for_new_field and check_domain_for_new_tuple are pg_noinline
 * in the C, which is #[inline(never)] here.
 */

/*
 * Build an expanded record of the specified composite type
 *
 * type_id can be RECORDOID, but only if a positive typmod is given.
 *
 * The expanded record is initially "empty", having a state logically
 * equivalent to a NULL composite value (not ROW(NULL, NULL, ...)).
 * Note that this might not be a valid state for a domain type;
 * if the caller needs to check that, call
 * expanded_record_set_tuple(erh, NULL, false, false).
 *
 * The expanded object will be a child of parentcontext.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_expanded_record_from_typeid(
    type_id: Oid,
    typmod: int32,
    parentcontext: MemoryContext,
) -> *mut ExpandedRecordHeader {
    pg_func!(make_expanded_record_from_typeid);
    let erh: *mut ExpandedRecordHeader;
    let mut flags: c_int = 0;
    let tupdesc: TupleDesc;
    let tupdesc_id: uint64;
    let objcxt: MemoryContext;
    let chunk: *mut c_char;

    if type_id != RECORDOID as Oid {
        /*
         * Consult the typcache to see if it's a domain over composite, and in
         * any case to get the tupdesc and tupdesc identifier.
         */
        let mut typentry: *mut TypeCacheEntry;

        typentry = lookup_type_cache(type_id, TYPECACHE_TUPDESC | TYPECACHE_DOMAIN_BASE_INFO);
        if (*typentry).typtype as c_int == TYPTYPE_DOMAIN as c_int {
            flags |= ER_FLAG_IS_DOMAIN;
            typentry = lookup_type_cache((*typentry).domainBaseType, TYPECACHE_TUPDESC);
        }
        if (*typentry).tupDesc.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("type %s is not composite", format_type_be(type_id))
            );
        }
        tupdesc = (*typentry).tupDesc;
        tupdesc_id = (*typentry).tupDesc_identifier;
    } else {
        /*
         * For RECORD types, get the tupdesc and identifier from typcache.
         */
        tupdesc = lookup_rowtype_tupdesc(type_id, typmod);
        tupdesc_id = assign_record_type_identifier(type_id, typmod);
    }

    /*
     * Allocate private context for expanded object.  We use a regular-size
     * context, not a small one, to improve the odds that we can fit a tupdesc
     * into it without needing an extra malloc block.  (This code path doesn't
     * ever need to copy a tupdesc into the expanded record, but let's be
     * consistent with the other ways of making an expanded record.)
     */
    objcxt = AllocSetContextCreate(
        parentcontext,
        c"expanded record",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * Since we already know the number of fields in the tupdesc, we can
     * allocate the dvalues/dnulls arrays along with the record header.  This
     * is useless if we never need those arrays, but it costs almost nothing,
     * and it will save a palloc cycle if we do need them.
     */
    /* natts is an int, converted to size_t by the multiplication */
    erh = MemoryContextAlloc(
        objcxt,
        MAXALIGN(size_of::<ExpandedRecordHeader>()).wrapping_add(
            ((*tupdesc).natts as Size).wrapping_mul(size_of::<Datum>() + size_of::<bool>()),
        ),
    ) as *mut ExpandedRecordHeader;

    /* Ensure all header fields are initialized to 0/null */
    memset(erh as *mut c_void, 0, size_of::<ExpandedRecordHeader>());

    EOH_init_header(&raw mut (*erh).hdr, &raw const ER_methods, objcxt);
    (*erh).er_magic = ER_MAGIC;

    /* Set up dvalues/dnulls, with no valid contents as yet */
    chunk = (erh as *mut c_char).add(MAXALIGN(size_of::<ExpandedRecordHeader>()));
    (*erh).dvalues = chunk as *mut Datum;
    (*erh).dnulls =
        chunk.add(((*tupdesc).natts as usize).wrapping_mul(size_of::<Datum>())) as *mut bool;
    (*erh).nfields = (*tupdesc).natts;

    /* Fill in composite-type identification info */
    (*erh).er_decltypeid = type_id;
    (*erh).er_typeid = (*tupdesc).tdtypeid;
    (*erh).er_typmod = (*tupdesc).tdtypmod;
    (*erh).er_tupdesc_id = tupdesc_id;

    (*erh).flags = flags;

    /*
     * If what we got from the typcache is a refcounted tupdesc, we need to
     * acquire our own refcount on it.  We manage the refcount with a memory
     * context callback rather than assuming that the CurrentResourceOwner is
     * longer-lived than this expanded object.
     */
    if (*tupdesc).tdrefcount >= 0 {
        /* Register callback to release the refcount */
        (*erh).er_mcb.func = Some(ER_mc_callback);
        (*erh).er_mcb.arg = erh as *mut c_void;
        MemoryContextRegisterResetCallback((*erh).hdr.eoh_context, &raw mut (*erh).er_mcb);

        /* And save the pointer */
        (*erh).er_tupdesc = tupdesc;
        (*tupdesc).tdrefcount += 1;

        /* If we called lookup_rowtype_tupdesc, release the pin it took */
        if type_id == RECORDOID as Oid {
            ReleaseTupleDesc(tupdesc);
        }
    } else {
        /*
         * If it's not refcounted, just assume it will outlive the expanded
         * object.  (This can happen for shared record types, for instance.)
         */
        (*erh).er_tupdesc = tupdesc;
    }

    /*
     * We don't set ER_FLAG_DVALUES_VALID or ER_FLAG_FVALUE_VALID, so the
     * record remains logically empty.
     */

    erh
}

/*
 * Build an expanded record of the rowtype defined by the tupdesc
 *
 * The tupdesc is copied if necessary (i.e., if we can't just bump its
 * reference count instead).
 *
 * The expanded record is initially "empty", having a state logically
 * equivalent to a NULL composite value (not ROW(NULL, NULL, ...)).
 *
 * The expanded object will be a child of parentcontext.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_expanded_record_from_tupdesc(
    mut tupdesc: TupleDesc,
    parentcontext: MemoryContext,
) -> *mut ExpandedRecordHeader {
    pg_func!(make_expanded_record_from_tupdesc);
    let erh: *mut ExpandedRecordHeader;
    let tupdesc_id: uint64;
    let objcxt: MemoryContext;
    let oldcxt: MemoryContext;
    let chunk: *mut c_char;

    if (*tupdesc).tdtypeid != RECORDOID as Oid {
        /*
         * If it's a named composite type (not RECORD), we prefer to reference
         * the typcache's copy of the tupdesc, which is guaranteed to be
         * refcounted (the given tupdesc might not be).  In any case, we need
         * to consult the typcache to get the correct tupdesc identifier.
         *
         * Note that tdtypeid couldn't be a domain type, so we need not
         * consider that case here.
         */
        let typentry: *mut TypeCacheEntry;

        typentry = lookup_type_cache((*tupdesc).tdtypeid, TYPECACHE_TUPDESC);
        if (*typentry).tupDesc.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "type %s is not composite",
                    format_type_be((*tupdesc).tdtypeid)
                )
            );
        }
        tupdesc = (*typentry).tupDesc;
        tupdesc_id = (*typentry).tupDesc_identifier;
    } else {
        /*
         * For RECORD types, get the appropriate unique identifier (possibly
         * freshly assigned).
         */
        tupdesc_id = assign_record_type_identifier((*tupdesc).tdtypeid, (*tupdesc).tdtypmod);
    }

    /*
     * Allocate private context for expanded object.  We use a regular-size
     * context, not a small one, to improve the odds that we can fit a tupdesc
     * into it without needing an extra malloc block.
     */
    objcxt = AllocSetContextCreate(
        parentcontext,
        c"expanded record",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * Since we already know the number of fields in the tupdesc, we can
     * allocate the dvalues/dnulls arrays along with the record header.  This
     * is useless if we never need those arrays, but it costs almost nothing,
     * and it will save a palloc cycle if we do need them.
     */
    /* natts is an int, converted to size_t by the multiplication */
    erh = MemoryContextAlloc(
        objcxt,
        MAXALIGN(size_of::<ExpandedRecordHeader>()).wrapping_add(
            ((*tupdesc).natts as Size).wrapping_mul(size_of::<Datum>() + size_of::<bool>()),
        ),
    ) as *mut ExpandedRecordHeader;

    /* Ensure all header fields are initialized to 0/null */
    memset(erh as *mut c_void, 0, size_of::<ExpandedRecordHeader>());

    EOH_init_header(&raw mut (*erh).hdr, &raw const ER_methods, objcxt);
    (*erh).er_magic = ER_MAGIC;

    /* Set up dvalues/dnulls, with no valid contents as yet */
    chunk = (erh as *mut c_char).add(MAXALIGN(size_of::<ExpandedRecordHeader>()));
    (*erh).dvalues = chunk as *mut Datum;
    (*erh).dnulls =
        chunk.add(((*tupdesc).natts as usize).wrapping_mul(size_of::<Datum>())) as *mut bool;
    (*erh).nfields = (*tupdesc).natts;

    /* Fill in composite-type identification info */
    /* erh->er_decltypeid = erh->er_typeid = tupdesc->tdtypeid; */
    (*erh).er_typeid = (*tupdesc).tdtypeid;
    (*erh).er_decltypeid = (*erh).er_typeid;
    (*erh).er_typmod = (*tupdesc).tdtypmod;
    (*erh).er_tupdesc_id = tupdesc_id;

    /*
     * Copy tupdesc if needed, but we prefer to bump its refcount if possible.
     * We manage the refcount with a memory context callback rather than
     * assuming that the CurrentResourceOwner is longer-lived than this
     * expanded object.
     */
    if (*tupdesc).tdrefcount >= 0 {
        /* Register callback to release the refcount */
        (*erh).er_mcb.func = Some(ER_mc_callback);
        (*erh).er_mcb.arg = erh as *mut c_void;
        MemoryContextRegisterResetCallback((*erh).hdr.eoh_context, &raw mut (*erh).er_mcb);

        /* And save the pointer */
        (*erh).er_tupdesc = tupdesc;
        (*tupdesc).tdrefcount += 1;
    } else {
        /* Just copy it */
        oldcxt = MemoryContextSwitchTo(objcxt);
        (*erh).er_tupdesc = CreateTupleDescCopy(tupdesc);
        (*erh).flags |= ER_FLAG_TUPDESC_ALLOCED;
        MemoryContextSwitchTo(oldcxt);
    }

    /*
     * We don't set ER_FLAG_DVALUES_VALID or ER_FLAG_FVALUE_VALID, so the
     * record remains logically empty.
     */

    erh
}

/*
 * Build an expanded record of the same rowtype as the given expanded record
 *
 * This is faster than either of the above routines because we can bypass
 * typcache lookup(s).
 *
 * The expanded record is initially "empty" --- we do not copy whatever
 * tuple might be in the source expanded record.
 *
 * The expanded object will be a child of parentcontext.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_expanded_record_from_exprecord(
    olderh: *mut ExpandedRecordHeader,
    parentcontext: MemoryContext,
) -> *mut ExpandedRecordHeader {
    let erh: *mut ExpandedRecordHeader;
    let tupdesc: TupleDesc = expanded_record_get_tupdesc(olderh);
    let objcxt: MemoryContext;
    let oldcxt: MemoryContext;
    let chunk: *mut c_char;

    /*
     * Allocate private context for expanded object.  We use a regular-size
     * context, not a small one, to improve the odds that we can fit a tupdesc
     * into it without needing an extra malloc block.
     */
    objcxt = AllocSetContextCreate(
        parentcontext,
        c"expanded record",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * Since we already know the number of fields in the tupdesc, we can
     * allocate the dvalues/dnulls arrays along with the record header.  This
     * is useless if we never need those arrays, but it costs almost nothing,
     * and it will save a palloc cycle if we do need them.
     */
    /* natts is an int, converted to size_t by the multiplication */
    erh = MemoryContextAlloc(
        objcxt,
        MAXALIGN(size_of::<ExpandedRecordHeader>()).wrapping_add(
            ((*tupdesc).natts as Size).wrapping_mul(size_of::<Datum>() + size_of::<bool>()),
        ),
    ) as *mut ExpandedRecordHeader;

    /* Ensure all header fields are initialized to 0/null */
    memset(erh as *mut c_void, 0, size_of::<ExpandedRecordHeader>());

    EOH_init_header(&raw mut (*erh).hdr, &raw const ER_methods, objcxt);
    (*erh).er_magic = ER_MAGIC;

    /* Set up dvalues/dnulls, with no valid contents as yet */
    chunk = (erh as *mut c_char).add(MAXALIGN(size_of::<ExpandedRecordHeader>()));
    (*erh).dvalues = chunk as *mut Datum;
    (*erh).dnulls =
        chunk.add(((*tupdesc).natts as usize).wrapping_mul(size_of::<Datum>())) as *mut bool;
    (*erh).nfields = (*tupdesc).natts;

    /* Fill in composite-type identification info */
    (*erh).er_decltypeid = (*olderh).er_decltypeid;
    (*erh).er_typeid = (*olderh).er_typeid;
    (*erh).er_typmod = (*olderh).er_typmod;
    (*erh).er_tupdesc_id = (*olderh).er_tupdesc_id;

    /* The only flag bit that transfers over is IS_DOMAIN */
    (*erh).flags = (*olderh).flags & ER_FLAG_IS_DOMAIN;

    /*
     * Copy tupdesc if needed, but we prefer to bump its refcount if possible.
     * We manage the refcount with a memory context callback rather than
     * assuming that the CurrentResourceOwner is longer-lived than this
     * expanded object.
     */
    if (*tupdesc).tdrefcount >= 0 {
        /* Register callback to release the refcount */
        (*erh).er_mcb.func = Some(ER_mc_callback);
        (*erh).er_mcb.arg = erh as *mut c_void;
        MemoryContextRegisterResetCallback((*erh).hdr.eoh_context, &raw mut (*erh).er_mcb);

        /* And save the pointer */
        (*erh).er_tupdesc = tupdesc;
        (*tupdesc).tdrefcount += 1;
    } else if (*olderh).flags & ER_FLAG_TUPDESC_ALLOCED != 0 {
        /* We need to make our own copy of the tupdesc */
        oldcxt = MemoryContextSwitchTo(objcxt);
        (*erh).er_tupdesc = CreateTupleDescCopy(tupdesc);
        (*erh).flags |= ER_FLAG_TUPDESC_ALLOCED;
        MemoryContextSwitchTo(oldcxt);
    } else {
        /*
         * Assume the tupdesc will outlive this expanded object, just like
         * we're assuming it will outlive the source object.
         */
        (*erh).er_tupdesc = tupdesc;
    }

    /*
     * We don't set ER_FLAG_DVALUES_VALID or ER_FLAG_FVALUE_VALID, so the
     * record remains logically empty.
     */

    erh
}

/*
 * Insert given tuple as the value of the expanded record
 *
 * It is caller's responsibility that the tuple matches the record's
 * previously-assigned rowtype.  (However domain constraints, if any,
 * will be checked here.)  A versioned datum tuple is checked against the
 * record's descriptor here, other tuples can't be.  The match matters beyond
 * deforming: the tuple becomes the record's flat value, which
 * ER_flatten_into() copies and stamps with the version of the record's
 * descriptor, so a mismatched tuple would pass later version checks.
 *
 * The tuple is physically copied into the expanded record's local storage
 * if "copy" is true, otherwise it's caller's responsibility that the tuple
 * will live as long as the expanded record does.
 *
 * Out-of-line field values in the tuple are automatically inlined if
 * "expand_external" is true, otherwise not.  (The combination copy = false,
 * expand_external = true is not sensible and not supported.)
 *
 * Alternatively, tuple can be NULL, in which case we just set the expanded
 * record to be empty.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expanded_record_set_tuple(
    erh: *mut ExpandedRecordHeader,
    mut tuple: HeapTuple,
    copy: bool,
    mut expand_external: bool,
) {
    let oldflags: c_int;
    let oldtuple: HeapTuple;
    let oldfstartptr: *mut c_char;
    let oldfendptr: *mut c_char;
    let mut newflags: c_int;
    let newtuple: HeapTuple;
    let mut oldcxt: MemoryContext;

    /* Shouldn't ever be trying to assign new data to a dummy header */
    Assert!((*erh).flags & ER_FLAG_IS_DUMMY == 0);

    /*
     * XXX: This is needed right now because some sources of caller tuples
     * don't match the tupledesc.  But arguably we should have caught the
     * problem earlier.
     */
    if !tuple.is_null() && HeapTupleHeaderIsVersionedDatum((*tuple).t_data) {
        heap_datum_check((*tuple).t_data, (*erh).er_tupdesc);
    }

    /*
     * Before performing the assignment, see if result will satisfy domain.
     */
    if (*erh).flags & ER_FLAG_IS_DOMAIN != 0 {
        check_domain_for_new_tuple(erh, tuple);
    }

    /*
     * If we need to get rid of out-of-line field values, do so, using the
     * short-term context to avoid leaking whatever cruft the toast fetch
     * might generate.
     */
    if expand_external && !tuple.is_null() {
        /* Assert caller didn't ask for unsupported case */
        Assert!(copy);
        if HeapTupleHasExternal(tuple) {
            oldcxt = MemoryContextSwitchTo(get_short_term_cxt(erh));
            tuple = toast_flatten_tuple(tuple, (*erh).er_tupdesc);
            MemoryContextSwitchTo(oldcxt);
        } else {
            expand_external = false; /* need not clean up below */
        }
    }

    /*
     * Initialize new flags, keeping only non-data status bits.
     */
    oldflags = (*erh).flags;
    newflags = oldflags & ER_FLAGS_NON_DATA;

    /*
     * Copy tuple into local storage if needed.  We must be sure this succeeds
     * before we start to modify the expanded record's state.
     */
    if copy && !tuple.is_null() {
        oldcxt = MemoryContextSwitchTo((*erh).hdr.eoh_context);
        newtuple = heap_copytuple(tuple);
        newflags |= ER_FLAG_FVALUE_ALLOCED;
        MemoryContextSwitchTo(oldcxt);

        /* We can now flush anything that detoasting might have leaked. */
        if expand_external {
            MemoryContextReset((*erh).er_short_term_cxt);
        }
    } else {
        newtuple = tuple;
    }

    /* Make copies of fields we're about to overwrite */
    oldtuple = (*erh).fvalue;
    oldfstartptr = (*erh).fstartptr;
    oldfendptr = (*erh).fendptr;

    /*
     * It's now safe to update the expanded record's state.
     */
    if !newtuple.is_null() {
        /* Save flat representation */
        (*erh).fvalue = newtuple;
        (*erh).fstartptr = (*newtuple).t_data as *mut c_char;
        (*erh).fendptr = ((*newtuple).t_data as *mut c_char).add((*newtuple).t_len as usize);
        newflags |= ER_FLAG_FVALUE_VALID;

        /* Remember if we have any out-of-line field values */
        if HeapTupleHasExternal(newtuple) {
            newflags |= ER_FLAG_HAVE_EXTERNAL;
        }
    } else {
        (*erh).fvalue = null_mut();
        /* erh->fstartptr = erh->fendptr = NULL; */
        (*erh).fendptr = null_mut();
        (*erh).fstartptr = (*erh).fendptr;
    }

    (*erh).flags = newflags;

    /* Reset flat-size info; we don't bother to make it valid now */
    (*erh).flat_size = 0;

    /*
     * Now, release any storage belonging to old field values.  It's safe to
     * do this because ER_FLAG_DVALUES_VALID is no longer set in erh->flags;
     * even if we fail partway through, the record is valid, and at worst
     * we've failed to reclaim some space.
     */
    if oldflags & ER_FLAG_DVALUES_ALLOCED != 0 {
        let tupdesc: TupleDesc = (*erh).er_tupdesc;
        let mut i: c_int;

        i = 0;
        while i < (*erh).nfields {
            if !*(*erh).dnulls.offset(i as isize) && !(*TupleDescCompactAttr(tupdesc, i)).attbyval {
                let oldValue: *mut c_char =
                    DatumGetPointer(*(*erh).dvalues.offset(i as isize)) as *mut c_char;

                if oldValue < oldfstartptr || oldValue >= oldfendptr {
                    pfree(oldValue as *mut c_void);
                }
            }
            i += 1;
        }
    }

    /* Likewise free the old tuple, if it was locally allocated */
    if oldflags & ER_FLAG_FVALUE_ALLOCED != 0 {
        heap_freetuple(oldtuple);
    }

    /* We won't make a new deconstructed representation until/unless needed */
}

/*
 * make_expanded_record_from_datum: build expanded record from composite Datum
 *
 * This combines the functions of make_expanded_record_from_typeid and
 * expanded_record_set_tuple.
 *
 * The expanded object will be a child of parentcontext.
 *
 * Note: a composite datum cannot self-identify as being of a domain type,
 * so we need not consider domain cases here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_expanded_record_from_datum(
    recorddatum: Datum,
    parentcontext: MemoryContext,
) -> Datum {
    let erh: *mut ExpandedRecordHeader;
    let tuphdr: HeapTupleHeader;
    let mut tmptup = MaybeUninit::<HeapTupleData>::uninit();
    let tmptup: *mut HeapTupleData = tmptup.as_mut_ptr();

    tuphdr = DatumGetHeapTupleHeader(recorddatum);

    erh = make_expanded_record_from_typeid(
        HeapTupleHeaderGetTypeId(tuphdr),
        HeapTupleHeaderGetTypMod(tuphdr),
        parentcontext,
    );

    (*tmptup).t_len = HeapTupleHeaderGetDatumLength(tuphdr);
    ItemPointerSetInvalid(&raw mut (*tmptup).t_self);
    (*tmptup).t_tableOid = InvalidOid;
    (*tmptup).t_data = tuphdr;

    /* Composite datums must not contain out-of-line field values */
    Assert!(!HeapTupleHeaderHasExternal(tuphdr));

    expanded_record_set_tuple(erh, tmptup, true, false);

    /* return a R/W pointer to the expanded record */
    EOHPGetRWDatum(&raw const (*erh).hdr)
}

/*
 * get_flat_size method for expanded records
 *
 * Note: call this in a reasonably short-lived memory context, in case of
 * memory leaks from activities such as detoasting.
 */
unsafe extern "C" fn ER_get_flat_size(eohptr: *mut ExpandedObjectHeader) -> Size {
    let erh: *mut ExpandedRecordHeader = eohptr as *mut ExpandedRecordHeader;
    let mut tupdesc: TupleDesc;
    let mut len: Size;
    let data_len: Size;
    let hoff: c_int;
    let mut hasnull: bool;
    let mut i: c_int;

    Assert!((*erh).er_magic == ER_MAGIC);

    /*
     * The flat representation has to be a valid composite datum.  Make sure
     * that we have a registered, not anonymous, RECORD type.
     */
    if (*erh).er_typeid == RECORDOID as Oid && (*erh).er_typmod < 0 {
        tupdesc = expanded_record_get_tupdesc(erh);
        assign_record_type_typmod(tupdesc);
        (*erh).er_typmod = (*tupdesc).tdtypmod;
    }

    /*
     * If we have a valid flattened value without out-of-line fields, we can
     * just use it as-is.
     */
    if (*erh).flags & ER_FLAG_FVALUE_VALID != 0 && (*erh).flags & ER_FLAG_HAVE_EXTERNAL == 0 {
        return (*(*erh).fvalue).t_len as Size;
    }

    /* If we have a cached size value, believe that */
    if (*erh).flat_size != 0 {
        return (*erh).flat_size;
    }

    /* If we haven't yet deconstructed the tuple, do that */
    if (*erh).flags & ER_FLAG_DVALUES_VALID == 0 {
        deconstruct_expanded_record(erh);
    }

    tupdesc = (*erh).er_tupdesc;

    /*
     * Composite datums mustn't contain any out-of-line values.
     */
    if (*erh).flags & ER_FLAG_HAVE_EXTERNAL != 0 {
        i = 0;
        while i < (*erh).nfields {
            let attr: *mut CompactAttribute = TupleDescCompactAttr(tupdesc, i);

            if !*(*erh).dnulls.offset(i as isize)
                && !(*attr).attbyval
                && (*attr).attlen as c_int == -1
                && VARATT_IS_EXTERNAL(DatumGetPointer(*(*erh).dvalues.offset(i as isize)))
            {
                /*
                 * expanded_record_set_field_internal can do the actual work
                 * of detoasting.  It needn't recheck domain constraints.
                 */
                expanded_record_set_field_internal(
                    erh,
                    i + 1,
                    *(*erh).dvalues.offset(i as isize),
                    false,
                    true,
                    false,
                );
            }
            i += 1;
        }

        /*
         * We have now removed all external field values, so we can clear the
         * flag about them.  This won't cause ER_flatten_into() to mistakenly
         * take the fast path, since expanded_record_set_field() will have
         * cleared ER_FLAG_FVALUE_VALID.
         */
        (*erh).flags &= !ER_FLAG_HAVE_EXTERNAL;
    }

    /* Test if we currently have any null values */
    hasnull = false;
    i = 0;
    while i < (*erh).nfields {
        if *(*erh).dnulls.offset(i as isize) {
            hasnull = true;
            break;
        }
        i += 1;
    }

    /* Determine total space needed */
    len = offset_of!(HeapTupleHeaderData, t_bits);

    if hasnull {
        /* BITMAPLEN's int is converted to size_t by the addition */
        len = len.wrapping_add(BITMAPLEN((*tupdesc).natts) as Size);
    }

    /* hoff = len = MAXALIGN(len); */
    len = MAXALIGN(len); /* align user data safely */
    hoff = len as c_int;

    data_len = heap_compute_data_size(tupdesc, (*erh).dvalues, (*erh).dnulls);

    len = len.wrapping_add(data_len);

    /* Cache for next time */
    (*erh).flat_size = len;
    (*erh).data_len = data_len;
    (*erh).hoff = hoff;
    (*erh).hasnull = hasnull;

    len
}

/*
 * flatten_into method for expanded records
 */
unsafe extern "C" fn ER_flatten_into(
    eohptr: *mut ExpandedObjectHeader,
    result: *mut c_void,
    allocated_size: Size,
) {
    let erh: *mut ExpandedRecordHeader = eohptr as *mut ExpandedRecordHeader;
    let tuphdr: HeapTupleHeader = result as HeapTupleHeader;
    let tupdesc: TupleDesc = expanded_record_get_tupdesc(erh);

    Assert!((*erh).er_magic == ER_MAGIC);

    /* Easy if we have a valid flattened value without out-of-line fields */
    if (*erh).flags & ER_FLAG_FVALUE_VALID != 0 && (*erh).flags & ER_FLAG_HAVE_EXTERNAL == 0 {
        Assert!(allocated_size == (*(*erh).fvalue).t_len as Size);
        memcpy(
            tuphdr as *mut c_void,
            (*(*erh).fvalue).t_data as *const c_void,
            allocated_size,
        );
        /* The original flattened value might not have datum header fields */
        /* the Size is converted to the uint32 parameter */
        heap_tuple_set_datum(tuphdr, tupdesc, allocated_size as uint32);
        return;
    }

    /* Else allocation should match previous get_flat_size result */
    Assert!(allocated_size == (*erh).flat_size);

    /* We must ensure that any pad space is zero-filled */
    memset(tuphdr as *mut c_void, 0, allocated_size);

    /* Set up header fields of composite Datum */
    HeapTupleHeaderSetNatts(tuphdr, (*tupdesc).natts);
    /* the int is converted to the uint8 field */
    (*tuphdr).t_hoff = (*erh).hoff as uint8;
    heap_tuple_set_datum(tuphdr, tupdesc, allocated_size as uint32);

    /* And fill the data area from dvalues/dnulls */
    heap_fill_tuple(
        tupdesc,
        (*erh).dvalues,
        (*erh).dnulls,
        (tuphdr as *mut c_char).offset((*erh).hoff as isize),
        (*erh).data_len,
        &raw mut (*tuphdr).t_infomask,
        if (*erh).hasnull {
            (&raw mut (*tuphdr).t_bits).cast::<uint8>()
        } else {
            null_mut()
        },
    );
}

/*
 * Get the tupdesc for the expanded record's actual type
 *
 * Kept for ABI compatibility with callers compiled when tuple descriptor
 * lookup could be deferred.  New code should use expanded_record_get_tupdesc.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expanded_record_fetch_tupdesc(
    erh: *mut ExpandedRecordHeader,
) -> TupleDesc {
    expanded_record_get_tupdesc(erh)
}

/*
 * Get a HeapTuple representing the current value of the expanded record
 *
 * If valid, the originally stored tuple is returned, so caller must not
 * scribble on it.  Otherwise, we return a HeapTuple created in the current
 * memory context.  In either case, no attempt has been made to inline
 * out-of-line toasted values, so the tuple isn't usable as a composite
 * datum.
 *
 * Returns NULL if expanded record is empty.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expanded_record_get_tuple(erh: *mut ExpandedRecordHeader) -> HeapTuple {
    /* Easy case if we still have original tuple */
    if (*erh).flags & ER_FLAG_FVALUE_VALID != 0 {
        return (*erh).fvalue;
    }

    /* Else just build a tuple from datums */
    if (*erh).flags & ER_FLAG_DVALUES_VALID != 0 {
        return heap_form_tuple((*erh).er_tupdesc, (*erh).dvalues, (*erh).dnulls);
    }

    /* Expanded record is empty */
    null_mut()
}

/*
 * Memory context reset callback for cleaning up external resources
 */
unsafe extern "C" fn ER_mc_callback(arg: *mut c_void) {
    let erh: *mut ExpandedRecordHeader = arg as *mut ExpandedRecordHeader;
    let tupdesc: TupleDesc = (*erh).er_tupdesc;

    /* Release our privately-managed tupdesc refcount, if any */
    if !tupdesc.is_null() {
        (*erh).er_tupdesc = null_mut(); /* just for luck */
        if (*tupdesc).tdrefcount > 0 {
            (*tupdesc).tdrefcount -= 1;
            if (*tupdesc).tdrefcount == 0 {
                FreeTupleDesc(tupdesc);
            }
        }
    }
}

/*
 * DatumGetExpandedRecord: get a writable expanded record from an input argument
 *
 * Caution: if the input is a read/write pointer, this returns the input
 * argument; so callers must be sure that their changes are "safe", that is
 * they cannot leave the record in a corrupt state.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DatumGetExpandedRecord(mut d: Datum) -> *mut ExpandedRecordHeader {
    /* If it's a writable expanded record already, just return it */
    if VARATT_IS_EXTERNAL_EXPANDED_RW(DatumGetPointer(d)) {
        let erh: *mut ExpandedRecordHeader = DatumGetEOHP(d) as *mut ExpandedRecordHeader;

        Assert!((*erh).er_magic == ER_MAGIC);
        return erh;
    }

    /* Else expand the hard way */
    d = make_expanded_record_from_datum(d, CurrentMemoryContext);
    DatumGetEOHP(d) as *mut ExpandedRecordHeader
}

/*
 * Create the Datum/isnull representation of an expanded record object
 * if we didn't do so already.  After calling this, it's OK to read the
 * dvalues/dnulls arrays directly, rather than going through get_field.
 *
 * Note that if the object is currently empty ("null"), this will change
 * it to represent a row of nulls.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn deconstruct_expanded_record(erh: *mut ExpandedRecordHeader) {
    let tupdesc: TupleDesc = (*erh).er_tupdesc;
    let dvalues: *mut Datum = (*erh).dvalues;
    let dnulls: *mut bool = (*erh).dnulls;
    let nfields: c_int = (*erh).nfields;

    if (*erh).flags & ER_FLAG_DVALUES_VALID != 0 {
        return; /* already valid, nothing to do */
    }

    Assert!(!dvalues.is_null() && !dnulls.is_null());
    Assert!(nfields == (*tupdesc).natts);

    if (*erh).flags & ER_FLAG_FVALUE_VALID != 0 {
        /* Deconstruct tuple */
        heap_deform_tuple((*erh).fvalue, tupdesc, dvalues, dnulls);
    } else {
        /* If record was empty, instantiate it as a row of nulls */
        /* the int count is converted to size_t by the multiplication */
        memset(
            dvalues as *mut c_void,
            0,
            (nfields as usize).wrapping_mul(size_of::<Datum>()),
        );
        memset(
            dnulls as *mut c_void,
            true as c_int,
            (nfields as usize).wrapping_mul(size_of::<bool>()),
        );
    }

    /* Mark the dvalues as valid */
    (*erh).flags |= ER_FLAG_DVALUES_VALID;
}

/*
 * Look up a record field by name
 *
 * If there is a field named "fieldname", fill in the contents of finfo
 * and return "true".  Else return "false" without changing *finfo.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expanded_record_lookup_field(
    erh: *mut ExpandedRecordHeader,
    fieldname: *const c_char,
    finfo: *mut ExpandedRecordFieldInfo,
) -> bool {
    let tupdesc: TupleDesc;
    let mut fno: c_int;
    let mut attr: Form_pg_attribute;
    let sysattr: *const FormData_pg_attribute;

    tupdesc = expanded_record_get_tupdesc(erh);

    /* First, check user-defined attributes */
    fno = 0;
    while fno < (*tupdesc).natts {
        attr = TupleDescAttr(tupdesc, fno);
        if namestrcmp(&raw mut (*attr).attname, fieldname) == 0 && !(*attr).attisdropped {
            /* the int16 attnum is converted to the int field */
            (*finfo).fnumber = (*attr).attnum as c_int;
            (*finfo).ftypeid = (*attr).atttypid;
            (*finfo).ftypmod = (*attr).atttypmod;
            (*finfo).fcollation = (*attr).attcollation;
            return true;
        }
        fno += 1;
    }

    /* How about system attributes? */
    sysattr = SystemAttributeByName(fieldname);
    if !sysattr.is_null() {
        (*finfo).fnumber = (*sysattr).attnum as c_int;
        (*finfo).ftypeid = (*sysattr).atttypid;
        (*finfo).ftypmod = (*sysattr).atttypmod;
        (*finfo).fcollation = (*sysattr).attcollation;
        return true;
    }

    false
}

/*
 * Fetch value of record field
 *
 * expanded_record_get_field is the frontend for this; it handles the
 * easy inline-able cases.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expanded_record_fetch_field(
    erh: *mut ExpandedRecordHeader,
    fnumber: c_int,
    isnull: *mut bool,
) -> Datum {
    if fnumber > 0 {
        /* Empty record has null fields */
        if ExpandedRecordIsEmpty(erh) {
            *isnull = true;
            return 0 as Datum;
        }
        /* Make sure we have deconstructed form */
        deconstruct_expanded_record(erh);
        /* Out-of-range field number reads as null */
        if unlikely(fnumber > (*erh).nfields) {
            *isnull = true;
            return 0 as Datum;
        }
        *isnull = *(*erh).dnulls.offset((fnumber - 1) as isize);
        *(*erh).dvalues.offset((fnumber - 1) as isize)
    } else {
        /* System columns read as null if we haven't got flat tuple */
        if (*erh).fvalue.is_null() {
            *isnull = true;
            return 0 as Datum;
        }
        /* heap_getsysattr doesn't actually use tupdesc, so just pass null */
        heap_getsysattr((*erh).fvalue, fnumber, null_mut(), isnull)
    }
}

/*
 * Set value of record field
 *
 * If the expanded record is of domain type, the assignment will be rejected
 * (without changing the record's state) if the domain's constraints would
 * be violated.
 *
 * If expand_external is true and newValue is an out-of-line value, we'll
 * forcibly detoast it so that the record does not depend on external storage.
 *
 * Internal callers can pass check_constraints = false to skip application
 * of domain constraints.  External callers should never do that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expanded_record_set_field_internal(
    erh: *mut ExpandedRecordHeader,
    fnumber: c_int,
    mut newValue: Datum,
    isnull: bool,
    mut expand_external: bool,
    check_constraints: bool,
) {
    pg_func!(expanded_record_set_field_internal);
    let tupdesc: TupleDesc;
    let attr: *mut CompactAttribute;
    let dvalues: *mut Datum;
    let dnulls: *mut bool;
    let oldValue: *mut c_char;

    /*
     * Shouldn't ever be trying to assign new data to a dummy header, except
     * in the case of an internal call for field inlining.
     */
    Assert!((*erh).flags & ER_FLAG_IS_DUMMY == 0 || !check_constraints);

    /* Before performing the assignment, see if result will satisfy domain */
    if ((*erh).flags & ER_FLAG_IS_DOMAIN) != 0 && check_constraints {
        check_domain_for_new_field(erh, fnumber, newValue, isnull);
    }

    /* If we haven't yet deconstructed the tuple, do that */
    if (*erh).flags & ER_FLAG_DVALUES_VALID == 0 {
        deconstruct_expanded_record(erh);
    }

    tupdesc = (*erh).er_tupdesc;
    Assert!((*erh).nfields == (*tupdesc).natts);

    /* Caller error if fnumber is system column or nonexistent column */
    if unlikely(fnumber <= 0 || fnumber > (*erh).nfields) {
        elog!(
            ERROR,
            "cannot assign to field %d of expanded record",
            fnumber
        );
    }

    /*
     * Copy new field value into record's context, and deal with detoasting,
     * if needed.
     */
    attr = TupleDescCompactAttr(tupdesc, fnumber - 1);
    if !isnull && !(*attr).attbyval {
        let mut oldcxt: MemoryContext;

        /* If requested, detoast any external value */
        if expand_external {
            if (*attr).attlen as c_int == -1 && VARATT_IS_EXTERNAL(DatumGetPointer(newValue)) {
                /* Detoasting should be done in short-lived context. */
                oldcxt = MemoryContextSwitchTo(get_short_term_cxt(erh));
                newValue = PointerGetDatum(detoast_external_attr(
                    DatumGetPointer(newValue) as *mut varlena
                ));
                MemoryContextSwitchTo(oldcxt);
            } else {
                expand_external = false; /* need not clean up below */
            }
        }

        /* Copy value into record's context */
        oldcxt = MemoryContextSwitchTo((*erh).hdr.eoh_context);
        /* the int16 attlen is converted to the int parameter */
        newValue = datumCopy(newValue, false, (*attr).attlen as c_int);
        MemoryContextSwitchTo(oldcxt);

        /* We can now flush anything that detoasting might have leaked */
        if expand_external {
            MemoryContextReset((*erh).er_short_term_cxt);
        }

        /* Remember that we have field(s) that may need to be pfree'd */
        (*erh).flags |= ER_FLAG_DVALUES_ALLOCED;

        /*
         * While we're here, note whether it's an external toasted value,
         * because that could mean we need to inline it later.  (Think not to
         * merge this into the previous expand_external logic: datumCopy could
         * by itself have made the value non-external.)
         */
        if (*attr).attlen as c_int == -1 && VARATT_IS_EXTERNAL(DatumGetPointer(newValue)) {
            (*erh).flags |= ER_FLAG_HAVE_EXTERNAL;
        }
    }

    /*
     * We're ready to make irreversible changes.
     */
    dvalues = (*erh).dvalues;
    dnulls = (*erh).dnulls;

    /* Flattened value will no longer represent record accurately */
    (*erh).flags &= !ER_FLAG_FVALUE_VALID;
    /* And we don't know the flattened size either */
    (*erh).flat_size = 0;

    /* Grab old field value for pfree'ing, if needed. */
    if !(*attr).attbyval && !*dnulls.offset((fnumber - 1) as isize) {
        oldValue = DatumGetPointer(*dvalues.offset((fnumber - 1) as isize)) as *mut c_char;
    } else {
        oldValue = null_mut();
    }

    /* And finally we can insert the new field. */
    *dvalues.offset((fnumber - 1) as isize) = newValue;
    *dnulls.offset((fnumber - 1) as isize) = isnull;

    /*
     * Free old field if needed; this keeps repeated field replacements from
     * bloating the record's storage.  If the pfree somehow fails, it won't
     * corrupt the record.
     *
     * If we're updating a dummy header, we can't risk pfree'ing the old
     * value, because most likely the expanded record's main header still has
     * a pointer to it.  This won't result in any sustained memory leak, since
     * whatever we just allocated here is in the short-lived domain check
     * context.
     */
    if !oldValue.is_null() && (*erh).flags & ER_FLAG_IS_DUMMY == 0 {
        /* Don't try to pfree a part of the original flat record */
        if oldValue < (*erh).fstartptr || oldValue >= (*erh).fendptr {
            pfree(oldValue as *mut c_void);
        }
    }
}

/*
 * Set all record field(s)
 *
 * Caller must ensure that the provided datums are of the right types
 * to match the record's previously assigned rowtype.
 *
 * If expand_external is true, we'll forcibly detoast out-of-line field values
 * so that the record does not depend on external storage.
 *
 * Unlike repeated application of expanded_record_set_field(), this does not
 * guarantee to leave the expanded record in a non-corrupt state in event
 * of an error.  Typically it would only be used for initializing a new
 * expanded record.  Also, because we expect this to be applied at most once
 * in the lifespan of an expanded record, we do not worry about any cruft
 * that detoasting might leak.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expanded_record_set_fields(
    erh: *mut ExpandedRecordHeader,
    newValues: *const Datum,
    isnulls: *const bool,
    expand_external: bool,
) {
    let tupdesc: TupleDesc;
    let dvalues: *mut Datum;
    let dnulls: *mut bool;
    let mut fnumber: c_int;
    let oldcxt: MemoryContext;

    /* Shouldn't ever be trying to assign new data to a dummy header */
    Assert!((*erh).flags & ER_FLAG_IS_DUMMY == 0);

    /* If we haven't yet deconstructed the tuple, do that */
    if (*erh).flags & ER_FLAG_DVALUES_VALID == 0 {
        deconstruct_expanded_record(erh);
    }

    tupdesc = (*erh).er_tupdesc;
    Assert!((*erh).nfields == (*tupdesc).natts);

    /* Flattened value will no longer represent record accurately */
    (*erh).flags &= !ER_FLAG_FVALUE_VALID;
    /* And we don't know the flattened size either */
    (*erh).flat_size = 0;

    oldcxt = MemoryContextSwitchTo((*erh).hdr.eoh_context);

    dvalues = (*erh).dvalues;
    dnulls = (*erh).dnulls;

    fnumber = 0;
    while fnumber < (*erh).nfields {
        let attr: *mut CompactAttribute = TupleDescCompactAttr(tupdesc, fnumber);
        let mut newValue: Datum;
        let isnull: bool;

        /* Ignore dropped columns */
        if CompactAttribute::attisdropped_raw(attr) {
            fnumber += 1;
            continue;
        }

        newValue = *newValues.offset(fnumber as isize);
        isnull = *isnulls.offset(fnumber as isize);

        if !(*attr).attbyval {
            /*
             * Copy new field value into record's context, and deal with
             * detoasting, if needed.
             */
            if !isnull {
                /* Is it an external toasted value? */
                if (*attr).attlen as c_int == -1 && VARATT_IS_EXTERNAL(DatumGetPointer(newValue)) {
                    if expand_external {
                        /* Detoast as requested while copying the value */
                        newValue = PointerGetDatum(detoast_external_attr(
                            DatumGetPointer(newValue) as *mut varlena,
                        ));
                    } else {
                        /* Just copy the value */
                        newValue = datumCopy(newValue, false, -1);
                        /* If it's still external, remember that */
                        if VARATT_IS_EXTERNAL(DatumGetPointer(newValue)) {
                            (*erh).flags |= ER_FLAG_HAVE_EXTERNAL;
                        }
                    }
                } else {
                    /* Not an external value, just copy it */
                    /* the int16 attlen is converted to the int parameter */
                    newValue = datumCopy(newValue, false, (*attr).attlen as c_int);
                }

                /* Remember that we have field(s) that need to be pfree'd */
                (*erh).flags |= ER_FLAG_DVALUES_ALLOCED;
            }

            /*
             * Free old field value, if any (not likely, since really we ought
             * to be inserting into an empty record).
             */
            if unlikely(!*dnulls.offset(fnumber as isize)) {
                let oldValue: *mut c_char;

                oldValue = DatumGetPointer(*dvalues.offset(fnumber as isize)) as *mut c_char;
                /* Don't try to pfree a part of the original flat record */
                if oldValue < (*erh).fstartptr || oldValue >= (*erh).fendptr {
                    pfree(oldValue as *mut c_void);
                }
            }
        }

        /* And finally we can insert the new field. */
        *dvalues.offset(fnumber as isize) = newValue;
        *dnulls.offset(fnumber as isize) = isnull;
        fnumber += 1;
    }

    /*
     * Because we don't guarantee atomicity of set_fields(), we can just leave
     * checking of domain constraints to occur as the final step; if it throws
     * an error, too bad.
     */
    if (*erh).flags & ER_FLAG_IS_DOMAIN != 0 {
        /* We run domain_check in a short-lived context to limit cruft */
        MemoryContextSwitchTo(get_short_term_cxt(erh));

        domain_check(
            ExpandedRecordGetRODatum(erh),
            false,
            (*erh).er_decltypeid,
            &raw mut (*erh).er_domaininfo,
            (*erh).hdr.eoh_context,
        );
    }

    MemoryContextSwitchTo(oldcxt);
}

/*
 * Construct (or reset) working memory context for short-term operations.
 *
 * This context is used for domain check evaluation and for detoasting.
 *
 * If we don't have a short-lived memory context, make one; if we have one,
 * reset it to get rid of any leftover cruft.  (It is a tad annoying to need a
 * whole context for this, since it will often go unused --- but it's hard to
 * avoid memory leaks otherwise.  We can make the context small, at least.)
 */
unsafe fn get_short_term_cxt(erh: *mut ExpandedRecordHeader) -> MemoryContext {
    if (*erh).er_short_term_cxt.is_null() {
        (*erh).er_short_term_cxt = AllocSetContextCreate(
            (*erh).hdr.eoh_context,
            c"expanded record short-term context",
            /* ALLOCSET_SMALL_SIZES */
            ALLOCSET_SMALL_MINSIZE as Size,
            ALLOCSET_SMALL_INITSIZE as Size,
            ALLOCSET_SMALL_MAXSIZE as Size,
        );
    } else {
        MemoryContextReset((*erh).er_short_term_cxt);
    }
    (*erh).er_short_term_cxt
}

/*
 * Construct "dummy header" for checking domain constraints.
 *
 * Since we don't want to modify the state of the expanded record until
 * we've validated the constraints, our approach is to set up a dummy
 * record header containing the new field value(s) and then pass that to
 * domain_check.  We retain the dummy header as part of the expanded
 * record's state to save palloc cycles, but reinitialize (most of)
 * its contents on each use.
 */
unsafe fn build_dummy_expanded_header(main_erh: *mut ExpandedRecordHeader) {
    let mut erh: *mut ExpandedRecordHeader;
    let tupdesc: TupleDesc = expanded_record_get_tupdesc(main_erh);

    /* Ensure we have a short-lived context */
    let _ = get_short_term_cxt(main_erh);

    /*
     * Allocate dummy header on first time through.  Include space for its
     * field values in the request.
     */
    erh = (*main_erh).er_dummy_header;
    if erh.is_null() {
        let chunk: *mut c_char;

        /* natts is an int, converted to size_t by the multiplication */
        erh = MemoryContextAlloc(
            (*main_erh).hdr.eoh_context,
            MAXALIGN(size_of::<ExpandedRecordHeader>()).wrapping_add(
                ((*tupdesc).natts as Size).wrapping_mul(size_of::<Datum>() + size_of::<bool>()),
            ),
        ) as *mut ExpandedRecordHeader;

        /* Ensure all header fields are initialized to 0/null */
        memset(erh as *mut c_void, 0, size_of::<ExpandedRecordHeader>());

        /*
         * We set up the dummy header with an indication that its memory
         * context is the short-lived context.  This is so that, if any
         * detoasting of out-of-line values happens due to an attempt to
         * extract a composite datum from the dummy header, the detoasted
         * stuff will end up in the short-lived context and not cause a leak.
         * This is cheating a bit on the expanded-object protocol; but since
         * we never pass a R/W pointer to the dummy object to any other code,
         * nothing else is authorized to delete or transfer ownership of the
         * object's context, so it should be safe enough.
         */
        EOH_init_header(
            &raw mut (*erh).hdr,
            &raw const ER_methods,
            (*main_erh).er_short_term_cxt,
        );
        (*erh).er_magic = ER_MAGIC;

        /* Set up dvalues/dnulls, with no valid contents as yet */
        chunk = (erh as *mut c_char).add(MAXALIGN(size_of::<ExpandedRecordHeader>()));
        (*erh).dvalues = chunk as *mut Datum;
        (*erh).dnulls =
            chunk.add(((*tupdesc).natts as usize).wrapping_mul(size_of::<Datum>())) as *mut bool;
        (*erh).nfields = (*tupdesc).natts;

        /*
         * The fields we just set are assumed to remain constant through
         * multiple uses of the dummy header to check domain constraints.  All
         * other dummy header fields should be explicitly reset below, to
         * ensure there's not accidental effects of one check on the next one.
         */

        (*main_erh).er_dummy_header = erh;
    }

    /*
     * If anything inquires about the dummy header's declared type, it should
     * report the composite base type, not the domain type (since the VALUE in
     * a domain check constraint is of the base type not the domain).  Hence
     * we do not transfer over the IS_DOMAIN flag, nor indeed any of the main
     * header's flags, since the dummy header is empty of data at this point.
     * But don't forget to mark header as dummy.
     */
    (*erh).flags = ER_FLAG_IS_DUMMY;

    /* Copy composite-type identification info */
    /* erh->er_decltypeid = erh->er_typeid = main_erh->er_typeid; */
    (*erh).er_typeid = (*main_erh).er_typeid;
    (*erh).er_decltypeid = (*erh).er_typeid;
    (*erh).er_typmod = (*main_erh).er_typmod;

    /* Dummy header does not need its own tupdesc refcount */
    (*erh).er_tupdesc = tupdesc;
    (*erh).er_tupdesc_id = (*main_erh).er_tupdesc_id;

    /*
     * It's tempting to copy over whatever we know about the flat size, but
     * there's no point since we're surely about to modify the dummy record's
     * field(s).  Instead just clear anything left over from a previous usage
     * cycle.
     */
    (*erh).flat_size = 0;

    /* Copy over fvalue if we have it, so that system columns are available */
    (*erh).fvalue = (*main_erh).fvalue;
    (*erh).fstartptr = (*main_erh).fstartptr;
    (*erh).fendptr = (*main_erh).fendptr;

    /*
     * We must create a new short-term context (if needed) in each cycle of
     * usage of the dummy header.  This is because if we create one, it will
     * be a child of the main header's short-term context, as per above, and
     * therefore will go away anytime something resets that context.  The
     * immediate callers of this function do so at their ends, so no long-term
     * leakage is implied, but the next time we come through here the dummy's
     * er_short_term_cxt will be a dangling pointer.
     */
    (*erh).er_short_term_cxt = null_mut();

    /*
     * Needn't worry about the dummy header's er_dummy_header, er_domaininfo,
     * or er_mcb; none of them will be used.
     */
}

/*
 * Precheck domain constraints for a set_field operation
 */
#[inline(never)]
unsafe fn check_domain_for_new_field(
    erh: *mut ExpandedRecordHeader,
    fnumber: c_int,
    newValue: Datum,
    isnull: bool,
) {
    pg_func!(check_domain_for_new_field);
    let dummy_erh: *mut ExpandedRecordHeader;
    let oldcxt: MemoryContext;

    /* Construct dummy header to contain proposed new field set */
    build_dummy_expanded_header(erh);
    dummy_erh = (*erh).er_dummy_header;

    /*
     * If record isn't empty, just deconstruct it (if needed) and copy over
     * the existing field values.  If it is empty, just fill fields with nulls
     * manually --- don't call deconstruct_expanded_record prematurely.
     */
    if !ExpandedRecordIsEmpty(erh) {
        deconstruct_expanded_record(erh);
        /* the int count is converted to size_t by the multiplication */
        memcpy(
            (*dummy_erh).dvalues as *mut c_void,
            (*erh).dvalues as *const c_void,
            ((*dummy_erh).nfields as usize).wrapping_mul(size_of::<Datum>()),
        );
        memcpy(
            (*dummy_erh).dnulls as *mut c_void,
            (*erh).dnulls as *const c_void,
            ((*dummy_erh).nfields as usize).wrapping_mul(size_of::<bool>()),
        );
        /* There might be some external values in there... */
        (*dummy_erh).flags |= (*erh).flags & ER_FLAG_HAVE_EXTERNAL;
    } else {
        memset(
            (*dummy_erh).dvalues as *mut c_void,
            0,
            ((*dummy_erh).nfields as usize).wrapping_mul(size_of::<Datum>()),
        );
        memset(
            (*dummy_erh).dnulls as *mut c_void,
            true as c_int,
            ((*dummy_erh).nfields as usize).wrapping_mul(size_of::<bool>()),
        );
    }

    /* Either way, we now have valid dvalues */
    (*dummy_erh).flags |= ER_FLAG_DVALUES_VALID;

    /* Caller error if fnumber is system column or nonexistent column */
    if unlikely(fnumber <= 0 || fnumber > (*dummy_erh).nfields) {
        elog!(
            ERROR,
            "cannot assign to field %d of expanded record",
            fnumber
        );
    }

    /* Insert proposed new value into dummy field array */
    *(*dummy_erh).dvalues.offset((fnumber - 1) as isize) = newValue;
    *(*dummy_erh).dnulls.offset((fnumber - 1) as isize) = isnull;

    /*
     * The proposed new value might be external, in which case we'd better set
     * the flag for that in dummy_erh.  (This matters in case something in the
     * domain check expressions tries to extract a flat value from the dummy
     * header.)
     */
    if !isnull {
        let attr: *mut CompactAttribute = TupleDescCompactAttr((*erh).er_tupdesc, fnumber - 1);

        if !(*attr).attbyval
            && (*attr).attlen as c_int == -1
            && VARATT_IS_EXTERNAL(DatumGetPointer(newValue))
        {
            (*dummy_erh).flags |= ER_FLAG_HAVE_EXTERNAL;
        }
    }

    /*
     * We call domain_check in the short-lived context, so that any cruft
     * leaked by expression evaluation can be reclaimed.
     */
    oldcxt = MemoryContextSwitchTo((*erh).er_short_term_cxt);

    /*
     * And now we can apply the check.  Note we use main header's domain cache
     * space, so that caching carries across repeated uses.
     */
    domain_check(
        ExpandedRecordGetRODatum(dummy_erh),
        false,
        (*erh).er_decltypeid,
        &raw mut (*erh).er_domaininfo,
        (*erh).hdr.eoh_context,
    );

    MemoryContextSwitchTo(oldcxt);

    /* We might as well clean up cruft immediately. */
    MemoryContextReset((*erh).er_short_term_cxt);
}

/*
 * Precheck domain constraints for a set_tuple operation
 */
#[inline(never)]
unsafe fn check_domain_for_new_tuple(erh: *mut ExpandedRecordHeader, tuple: HeapTuple) {
    let dummy_erh: *mut ExpandedRecordHeader;
    let oldcxt: MemoryContext;

    /* If we're being told to set record to empty, just see if NULL is OK */
    if tuple.is_null() {
        /* We run domain_check in a short-lived context to limit cruft */
        oldcxt = MemoryContextSwitchTo(get_short_term_cxt(erh));

        domain_check(
            0 as Datum,
            true,
            (*erh).er_decltypeid,
            &raw mut (*erh).er_domaininfo,
            (*erh).hdr.eoh_context,
        );

        MemoryContextSwitchTo(oldcxt);

        /* We might as well clean up cruft immediately. */
        MemoryContextReset((*erh).er_short_term_cxt);

        return;
    }

    /* Construct dummy header to contain replacement tuple */
    build_dummy_expanded_header(erh);
    dummy_erh = (*erh).er_dummy_header;

    /* Insert tuple, but don't bother to deconstruct its fields for now */
    (*dummy_erh).fvalue = tuple;
    (*dummy_erh).fstartptr = (*tuple).t_data as *mut c_char;
    (*dummy_erh).fendptr = ((*tuple).t_data as *mut c_char).add((*tuple).t_len as usize);
    (*dummy_erh).flags |= ER_FLAG_FVALUE_VALID;

    /* Remember if we have any out-of-line field values */
    if HeapTupleHasExternal(tuple) {
        (*dummy_erh).flags |= ER_FLAG_HAVE_EXTERNAL;
    }

    /*
     * We call domain_check in the short-lived context, so that any cruft
     * leaked by expression evaluation can be reclaimed.
     */
    oldcxt = MemoryContextSwitchTo((*erh).er_short_term_cxt);

    /*
     * And now we can apply the check.  Note we use main header's domain cache
     * space, so that caching carries across repeated uses.
     */
    domain_check(
        ExpandedRecordGetRODatum(dummy_erh),
        false,
        (*erh).er_decltypeid,
        &raw mut (*erh).er_domaininfo,
        (*erh).hdr.eoh_context,
    );

    MemoryContextSwitchTo(oldcxt);

    /* We might as well clean up cruft immediately. */
    MemoryContextReset((*erh).er_short_term_cxt);
}

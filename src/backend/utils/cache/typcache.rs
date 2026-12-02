/*-------------------------------------------------------------------------
 *
 * typcache.rs
 *	  POSTGRES type cache code
 *
 * The type cache exists to speed lookup of certain information about data
 * types that is not directly available from a type's pg_type row.  For
 * example, we use a type's default btree opclass, or the default hash
 * opclass if no btree opclass exists, to determine which operators should
 * be used for grouping and sorting the type (GROUP BY, ORDER BY ASC/DESC).
 *
 * Several seemingly-odd choices have been made to support use of the type
 * cache by generic array and record handling routines, such as array_eq(),
 * record_cmp(), and hash_array().  Because those routines are used as index
 * support operations, they cannot leak memory.  To allow them to execute
 * efficiently, all information that they would like to re-use across calls
 * is kept in the type cache.
 *
 * Once created, a type cache entry lives as long as the backend does, so
 * there is no need for a call to release a cache entry.  If the type is
 * dropped, the cache entry simply becomes wasted storage.  This is not
 * expected to happen often, and assuming that typcache entries are good
 * permanently allows caching pointers to them in long-lived places.
 *
 * We have some provisions for updating cache entries if the stored data
 * becomes obsolete.  Core data extracted from the pg_type row is updated
 * when we detect updates to pg_type.  Information dependent on opclasses is
 * cleared if we detect updates to pg_opclass.  We also support clearing the
 * tuple descriptor and operator/function parts of a rowtype's cache entry,
 * since those may need to change as a consequence of ALTER TABLE.  Domain
 * constraint changes are also tracked properly.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/cache/typcache.rs
 *
 * Ported from typcache.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{INT_MAX, bsearch, memcpy, strcmp};
use pg_sys::*;

pg_check_decl!(lookup_type_cache(_, _));
pg_check_decl!(InitDomainConstraintRef(_, _, _, _));
pg_check_decl!(UpdateDomainConstraintRef(_));
pg_check_decl!(DomainHasConstraints(_, _));
pg_check_decl!(lookup_rowtype_tupdesc(_, _));
pg_check_decl!(lookup_rowtype_tupdesc_noerror(_, _, _));
pg_check_decl!(lookup_rowtype_tupdesc_copy(_, _));
pg_check_decl!(lookup_rowtype_tupdesc_domain(_, _, _));
pg_check_decl!(assign_record_type_typmod(_));
pg_check_decl!(assign_record_type_identifier(_, _));
pg_check_decl!(SharedRecordTypmodRegistryEstimate());
pg_check_decl!(SharedRecordTypmodRegistryInit(_, _, _));
pg_check_decl!(SharedRecordTypmodRegistryAttach(_));
pg_check_decl!(compare_values_of_enum(_, _, _));
pg_check_decl!(AtEOXact_TypeCache());
pg_check_decl!(AtEOSubXact_TypeCache());

/* The main type cache hashtable searched by lookup_type_cache */
static mut TypeCacheHash: *mut HTAB = null_mut();

/*
 * Mapping from pg_type.typrelid to pg_type.oid, for composite types only. We
 * never delete entries from this hash table, so any code that uses it must
 * account for the possibility of entries that no longer match TypeCacheHash.
 * We do overwrite entries in this hash table when needed, for example when a
 * relation OID is reused. See comments in InvalidateCompositeTypeCacheEntry.
 */
static mut RelIdToTypeIdCacheHash: *mut HTAB = null_mut();

#[repr(C)]
struct RelIdToTypeIdCacheEntry {
    relid: Oid,           /* OID of the relation */
    composite_typid: Oid, /* OID of the relation's composite type */
}

/* The C's layout (sizeof and offsetof, compiled against the headers). */
const _: () = assert!(size_of::<RelIdToTypeIdCacheEntry>() == 8);
const _: () = assert!(offset_of!(RelIdToTypeIdCacheEntry, relid) == 0);
const _: () = assert!(offset_of!(RelIdToTypeIdCacheEntry, composite_typid) == 4);

/* List of type cache entries for domain types */
static mut firstDomainTypeEntry: *mut TypeCacheEntry = null_mut();

/* Private flag bits in the TypeCacheEntry.flags field */
const TCFLAGS_HAVE_PG_TYPE_DATA: c_int = 0x000001;
const TCFLAGS_CHECKED_BTREE_OPCLASS: c_int = 0x000002;
const TCFLAGS_CHECKED_HASH_OPCLASS: c_int = 0x000004;
const TCFLAGS_CHECKED_EQ_OPR: c_int = 0x000008;
const TCFLAGS_CHECKED_LT_OPR: c_int = 0x000010;
const TCFLAGS_CHECKED_GT_OPR: c_int = 0x000020;
const TCFLAGS_CHECKED_CMP_PROC: c_int = 0x000040;
const TCFLAGS_CHECKED_HASH_PROC: c_int = 0x000080;
const TCFLAGS_CHECKED_HASH_EXTENDED_PROC: c_int = 0x000100;
const TCFLAGS_CHECKED_ELEM_PROPERTIES: c_int = 0x000200;
const TCFLAGS_HAVE_ELEM_EQUALITY: c_int = 0x000400;
const TCFLAGS_HAVE_ELEM_COMPARE: c_int = 0x000800;
const TCFLAGS_HAVE_ELEM_HASHING: c_int = 0x001000;
const TCFLAGS_HAVE_ELEM_EXTENDED_HASHING: c_int = 0x002000;
const TCFLAGS_CHECKED_FIELD_PROPERTIES: c_int = 0x004000;
const TCFLAGS_HAVE_FIELD_EQUALITY: c_int = 0x008000;
const TCFLAGS_HAVE_FIELD_COMPARE: c_int = 0x010000;
const TCFLAGS_HAVE_FIELD_HASHING: c_int = 0x020000;
const TCFLAGS_HAVE_FIELD_EXTENDED_HASHING: c_int = 0x040000;
const TCFLAGS_CHECKED_DOMAIN_CONSTRAINTS: c_int = 0x080000;
const TCFLAGS_DOMAIN_BASE_IS_COMPOSITE: c_int = 0x100000;

/* The flags associated with equality/comparison/hashing are all but these: */
const TCFLAGS_OPERATOR_FLAGS: c_int = !(TCFLAGS_HAVE_PG_TYPE_DATA
    | TCFLAGS_CHECKED_DOMAIN_CONSTRAINTS
    | TCFLAGS_DOMAIN_BASE_IS_COMPOSITE);

/*
 * Data stored about a domain type's constraints.  Note that we do not create
 * this struct for the common case of a constraint-less domain; we just set
 * domainData to NULL to indicate that.
 *
 * Within a DomainConstraintCache, we store expression plan trees, but the
 * check_exprstate fields of the DomainConstraintState nodes are just NULL.
 * When needed, expression evaluation nodes are built by flat-copying the
 * DomainConstraintState nodes and applying ExecInitExpr to check_expr.
 * Such a node tree is not part of the DomainConstraintCache, but is
 * considered to belong to a DomainConstraintRef.
 *
 * (typcache.h only declares the struct; this definition shadows the opaque
 * pg_sys::DomainConstraintCache, and pointers to it are converted where
 * they come out of TypeCacheEntry and DomainConstraintRef.)
 */
#[repr(C)]
struct DomainConstraintCache {
    constraints: *mut List,    /* list of DomainConstraintState nodes */
    dccContext: MemoryContext, /* memory context holding all associated data */
    dccRefCount: c_long,       /* number of references to this struct */
}

const _: () = assert!(size_of::<DomainConstraintCache>() == 24);
const _: () = assert!(offset_of!(DomainConstraintCache, constraints) == 0);
const _: () = assert!(offset_of!(DomainConstraintCache, dccContext) == 8);
const _: () = assert!(offset_of!(DomainConstraintCache, dccRefCount) == 16);

/* Private information to support comparisons of enum values */
#[repr(C)]
struct EnumItem {
    enum_oid: Oid,      /* OID of one enum value */
    sort_order: float4, /* its sort position */
}

const _: () = assert!(size_of::<EnumItem>() == 8);
const _: () = assert!(offset_of!(EnumItem, enum_oid) == 0);
const _: () = assert!(offset_of!(EnumItem, sort_order) == 4);

/* (Declared only in typcache.h; shadows the opaque pg_sys type.) */
#[repr(C)]
struct TypeCacheEnumData {
    bitmap_base: Oid,              /* OID corresponding to bit 0 of bitmapset */
    sorted_values: *mut Bitmapset, /* Set of OIDs known to be in order */
    num_values: c_int,             /* total number of values in enum */
    enum_values: [EnumItem; 0],    /* FLEXIBLE_ARRAY_MEMBER */
}

const _: () = assert!(size_of::<TypeCacheEnumData>() == 24);
const _: () = assert!(offset_of!(TypeCacheEnumData, bitmap_base) == 0);
const _: () = assert!(offset_of!(TypeCacheEnumData, sorted_values) == 8);
const _: () = assert!(offset_of!(TypeCacheEnumData, num_values) == 16);
const _: () = assert!(offset_of!(TypeCacheEnumData, enum_values) == 20);

/*
 * We use a separate table for storing the definitions of non-anonymous
 * record types.  Once defined, a record type will be remembered for the
 * life of the backend.  Subsequent uses of the "same" record type (where
 * sameness means equalRowTypes) will refer to the existing table entry.
 *
 * Stored record types are remembered in a linear array of TupleDescs,
 * which can be indexed quickly with the assigned typmod.  There is also
 * a hash table to speed searches for matching TupleDescs.
 */

#[repr(C)]
struct RecordCacheEntry {
    tupdesc: TupleDesc,
}

const _: () = assert!(size_of::<RecordCacheEntry>() == 8);
const _: () = assert!(offset_of!(RecordCacheEntry, tupdesc) == 0);

/*
 * To deal with non-anonymous record types that are exchanged by backends
 * involved in a parallel query, we also need a shared version of the above.
 *
 * (Declared only in typcache.h; shadows the opaque pg_sys type.  It lives in
 * dynamic shared memory, read by other processes.)
 */
#[repr(C)]
struct SharedRecordTypmodRegistry {
    /* A hash table for finding a matching TupleDesc. */
    record_table_handle: dshash_table_handle,
    /* A hash table for finding a TupleDesc by typmod. */
    typmod_table_handle: dshash_table_handle,
    /* A source of new record typmod numbers. */
    next_typmod: pg_atomic_uint32,
}

const _: () = assert!(size_of::<SharedRecordTypmodRegistry>() == 24);
const _: () = assert!(offset_of!(SharedRecordTypmodRegistry, record_table_handle) == 0);
const _: () = assert!(offset_of!(SharedRecordTypmodRegistry, typmod_table_handle) == 8);
const _: () = assert!(offset_of!(SharedRecordTypmodRegistry, next_typmod) == 16);

/*
 * When using shared tuple descriptors as hash table keys we need a way to be
 * able to search for an equal shared TupleDesc using a backend-local
 * TupleDesc.  So we use this type which can hold either, and hash and compare
 * functions that know how to handle both.
 */
#[repr(C)]
#[derive(Clone, Copy)]
union SharedRecordTableKey_u {
    local_tupdesc: TupleDesc,
    shared_tupdesc: dsa_pointer,
}

#[repr(C)]
struct SharedRecordTableKey {
    u: SharedRecordTableKey_u,
    shared: bool,
}

const _: () = assert!(size_of::<SharedRecordTableKey>() == 16);
const _: () = assert!(offset_of!(SharedRecordTableKey, u) == 0);
const _: () = assert!(size_of::<SharedRecordTableKey_u>() == 8);
const _: () = assert!(offset_of!(SharedRecordTableKey, shared) == 8);

/*
 * The shared version of RecordCacheEntry.  This lets us look up a typmod
 * using a TupleDesc which may be in local or shared memory.
 */
#[repr(C)]
struct SharedRecordTableEntry {
    key: SharedRecordTableKey,
}

const _: () = assert!(size_of::<SharedRecordTableEntry>() == 16);
const _: () = assert!(offset_of!(SharedRecordTableEntry, key) == 0);

/*
 * An entry in SharedRecordTypmodRegistry's typmod table.  This lets us look
 * up a TupleDesc in shared memory using a typmod.
 */
#[repr(C)]
struct SharedTypmodTableEntry {
    typmod: uint32,
    shared_tupdesc: dsa_pointer,
}

const _: () = assert!(size_of::<SharedTypmodTableEntry>() == 16);
const _: () = assert!(offset_of!(SharedTypmodTableEntry, typmod) == 0);
const _: () = assert!(offset_of!(SharedTypmodTableEntry, shared_tupdesc) == 8);

/*
 * A comparator function for SharedRecordTableKey.
 *
 * (Static in the C; passed to dshash as a function pointer, so it has the C
 * ABI.)
 */
#[allow(unused_variables)] /* size is unused, as in the C */
unsafe extern "C" fn shared_record_table_compare(
    a: *const c_void,
    b: *const c_void,
    size: usize,
    arg: *mut c_void,
) -> c_int {
    let area: *mut dsa_area = arg as *mut dsa_area;
    let k1: *const SharedRecordTableKey = a as *const SharedRecordTableKey;
    let k2: *const SharedRecordTableKey = b as *const SharedRecordTableKey;
    let t1: TupleDesc;
    let t2: TupleDesc;

    if (*k1).shared {
        t1 = dsa_get_address(area, (*k1).u.shared_tupdesc) as TupleDesc;
    } else {
        t1 = (*k1).u.local_tupdesc;
    }

    if (*k2).shared {
        t2 = dsa_get_address(area, (*k2).u.shared_tupdesc) as TupleDesc;
    } else {
        t2 = (*k2).u.local_tupdesc;
    }

    if equalRowTypes(t1, t2) { 0 } else { 1 }
}

/*
 * A hash function for SharedRecordTableKey.
 */
#[allow(unused_variables)] /* size is unused, as in the C */
unsafe extern "C" fn shared_record_table_hash(
    a: *const c_void,
    size: usize,
    arg: *mut c_void,
) -> uint32 {
    let area: *mut dsa_area = arg as *mut dsa_area;
    let k: *const SharedRecordTableKey = a as *const SharedRecordTableKey;
    let t: TupleDesc;

    if (*k).shared {
        t = dsa_get_address(area, (*k).u.shared_tupdesc) as TupleDesc;
    } else {
        t = (*k).u.local_tupdesc;
    }

    hashRowType(t)
}

/* Parameters for SharedRecordTypmodRegistry's TupleDesc table. */
static srtr_record_table_params: dshash_parameters = dshash_parameters {
    key_size: size_of::<SharedRecordTableKey>(), /* unused */
    entry_size: size_of::<SharedRecordTableEntry>(),
    compare_function: Some(shared_record_table_compare),
    hash_function: Some(shared_record_table_hash),
    copy_function: Some(dshash_memcpy),
    tranche_id: LWTRANCHE_PER_SESSION_RECORD_TYPE as c_int,
};

/* Parameters for SharedRecordTypmodRegistry's typmod hash table. */
static srtr_typmod_table_params: dshash_parameters = dshash_parameters {
    key_size: size_of::<uint32>(),
    entry_size: size_of::<SharedTypmodTableEntry>(),
    compare_function: Some(dshash_memcmp),
    hash_function: Some(dshash_memhash),
    copy_function: Some(dshash_memcpy),
    tranche_id: LWTRANCHE_PER_SESSION_RECORD_TYPMOD as c_int,
};

/* hashtable for recognizing registered record types */
static mut RecordCacheHash: *mut HTAB = null_mut();

#[repr(C)]
struct RecordCacheArrayEntry {
    id: uint64,
    tupdesc: TupleDesc,
}

const _: () = assert!(size_of::<RecordCacheArrayEntry>() == 16);
const _: () = assert!(offset_of!(RecordCacheArrayEntry, id) == 0);
const _: () = assert!(offset_of!(RecordCacheArrayEntry, tupdesc) == 8);

/* array of info about registered record types, indexed by assigned typmod */
static mut RecordCacheArray: *mut RecordCacheArrayEntry = null_mut();
static mut RecordCacheArrayLen: int32 = 0; /* allocated length of above array */
static mut NextRecordTypmod: int32 = 0; /* number of entries used */

/*
 * Process-wide counter for generating unique tupledesc identifiers.
 * Zero and one (INVALID_TUPLEDESC_IDENTIFIER) aren't allowed to be chosen
 * as identifiers, so we start the counter at INVALID_TUPLEDESC_IDENTIFIER.
 */
static mut tupledesc_id_counter: uint64 = INVALID_TUPLEDESC_IDENTIFIER;

/*
 * Hash function compatible with one-arg system cache hash function.
 */
unsafe extern "C" fn type_cache_syshash(key: *const c_void, keysize: Size) -> uint32 {
    Assert!(keysize == size_of::<Oid>());
    GetSysCacheHashValue1(TYPEOID, ObjectIdGetDatum(*(key as *const Oid)))
}

/*
 * lookup_type_cache
 *
 * Fetch the type cache entry for the specified datatype, and make sure that
 * all the fields requested by bits in 'flags' are valid.
 *
 * The result is never NULL --- we will ereport() if the passed type OID is
 * invalid.  Note however that we may fail to find one or more of the
 * values requested by 'flags'; the caller needs to check whether the fields
 * are InvalidOid or not.
 *
 * Note that while filling TypeCacheEntry we might process concurrent
 * invalidation messages, causing our not-yet-filled TypeCacheEntry to be
 * invalidated.  In this case, we typically only clear flags while values are
 * still available for the caller.  It's expected that the caller holds
 * enough locks on type-depending objects that the values are still relevant.
 * It's also important that the tupdesc is filled after all other
 * TypeCacheEntry items for TYPTYPE_COMPOSITE.  So, tupdesc can't get
 * invalidated during the lookup_type_cache() call.
 */
#[allow(clippy::if_same_then_else)] /* as the C has it */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lookup_type_cache(type_id: Oid, mut flags: c_int) -> *mut TypeCacheEntry {
    pg_func!(lookup_type_cache);
    let mut typentry: *mut TypeCacheEntry;
    let mut found: bool = false;

    if RelIdToTypeIdCacheHash.is_null() {
        /* First time through: initialize the hash table */
        let mut ctl = MaybeUninit::<HASHCTL>::uninit();

        if TypeCacheHash.is_null() {
            (*ctl.as_mut_ptr()).keysize = size_of::<Oid>();
            (*ctl.as_mut_ptr()).entrysize = size_of::<TypeCacheEntry>();

            /*
             * TypeCacheEntry takes hash value from the system cache. For
             * TypeCacheHash we use the same hash in order to speedup search
             * by hash value. This is used by hash_seq_init_with_hash_value().
             */
            (*ctl.as_mut_ptr()).hash = Some(type_cache_syshash);

            TypeCacheHash = hash_create(
                c"Type information cache".as_ptr(),
                64,
                ctl.as_ptr(),
                HASH_ELEM | HASH_FUNCTION,
            );
        }

        /* Also make sure CacheMemoryContext exists */
        if CacheMemoryContext.is_null() {
            CreateCacheMemoryContext();
        }

        (*ctl.as_mut_ptr()).keysize = size_of::<Oid>();
        (*ctl.as_mut_ptr()).entrysize = size_of::<RelIdToTypeIdCacheEntry>();
        RelIdToTypeIdCacheHash = hash_create(
            c"Map from relid to OID of cached composite type".as_ptr(),
            64,
            ctl.as_ptr(),
            HASH_ELEM | HASH_BLOBS,
        );

        /*
         * Set up callbacks for SI invalidations.  These steps are done last,
         * once all the other initializations are done, and can fail only with
         * a FATAL error.
         */
        CacheRegisterRelcacheCallback(Some(TypeCacheRelCallback), 0 as Datum);
        CacheRegisterSyscacheCallback(TYPEOID, Some(TypeCacheTypCallback), 0 as Datum);
        CacheRegisterSyscacheCallback(CLAOID, Some(TypeCacheOpcCallback), 0 as Datum);
        CacheRegisterSyscacheCallback(CONSTROID, Some(TypeCacheConstrCallback), 0 as Datum);
    }

    Assert!(!TypeCacheHash.is_null() && !RelIdToTypeIdCacheHash.is_null());

    /* Try to look up an existing entry */
    typentry = hash_search(
        TypeCacheHash,
        (&raw const type_id) as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as *mut TypeCacheEntry;

    if typentry.is_null() {
        /*
         * If we didn't find one, we want to make one.  But first look up the
         * pg_type row, just to make sure we don't make a cache entry for an
         * invalid type OID.  If the type OID is not valid, present a
         * user-facing error, since some code paths such as domain_in() allow
         * this function to be reached with a user-supplied OID.
         */
        let tp: HeapTuple;
        let typtup: Form_pg_type;

        tp = SearchSysCache1(TYPEOID, ObjectIdGetDatum(type_id));
        if !HeapTupleIsValid(tp) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("type with OID %u does not exist", type_id)
            );
        }
        typtup = GETSTRUCT(tp) as Form_pg_type;
        if !(*typtup).typisdefined {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "type \"%s\" is only a shell",
                    NameStr(&raw const (*typtup).typname)
                )
            );
        }

        /* Now make the typcache entry */
        typentry = hash_search(
            TypeCacheHash,
            (&raw const type_id) as *const c_void,
            HASH_ENTER,
            &raw mut found,
        ) as *mut TypeCacheEntry;
        Assert!(!found); /* it wasn't there a moment ago */

        MemSet(typentry, 0, size_of::<TypeCacheEntry>());

        /* These fields can never change, by definition */
        (*typentry).type_id = type_id;
        (*typentry).type_id_hash =
            get_hash_value(TypeCacheHash, (&raw const type_id) as *const c_void);

        /* Keep this part in sync with the code below */
        (*typentry).typlen = (*typtup).typlen;
        (*typentry).typbyval = (*typtup).typbyval;
        (*typentry).typalign = (*typtup).typalign;
        (*typentry).typstorage = (*typtup).typstorage;
        (*typentry).typtype = (*typtup).typtype;
        (*typentry).typrelid = (*typtup).typrelid;
        (*typentry).typsubscript = (*typtup).typsubscript;
        (*typentry).typelem = (*typtup).typelem;
        (*typentry).typarray = (*typtup).typarray;
        (*typentry).typcollation = (*typtup).typcollation;

        /*
         * Add an entry to RelIdToTypeIdCacheHash, if needed, before setting
         * TCFLAGS_HAVE_PG_TYPE_DATA, so that if it fails, the next call to
         * this function for this type_id will try again to insert it.
         */
        insert_rel_type_cache_if_needed(typentry);
        (*typentry).flags |= TCFLAGS_HAVE_PG_TYPE_DATA;

        /* If it's a domain, immediately thread it into the domain cache list */
        if (*typentry).typtype == TYPTYPE_DOMAIN as c_char {
            (*typentry).nextDomain = firstDomainTypeEntry;
            firstDomainTypeEntry = typentry;
        }

        ReleaseSysCache(tp);
    } else if ((*typentry).flags & TCFLAGS_HAVE_PG_TYPE_DATA) == 0 {
        /*
         * We have an entry, but its pg_type row got changed, so reload the
         * data obtained directly from pg_type.
         */
        let tp: HeapTuple;
        let typtup: Form_pg_type;

        tp = SearchSysCache1(TYPEOID, ObjectIdGetDatum(type_id));
        if !HeapTupleIsValid(tp) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("type with OID %u does not exist", type_id)
            );
        }
        typtup = GETSTRUCT(tp) as Form_pg_type;
        if !(*typtup).typisdefined {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "type \"%s\" is only a shell",
                    NameStr(&raw const (*typtup).typname)
                )
            );
        }

        /*
         * Keep this part in sync with the code above.  Many of these fields
         * shouldn't ever change, particularly typtype, but copy 'em anyway.
         */
        (*typentry).typlen = (*typtup).typlen;
        (*typentry).typbyval = (*typtup).typbyval;
        (*typentry).typalign = (*typtup).typalign;
        (*typentry).typstorage = (*typtup).typstorage;
        (*typentry).typtype = (*typtup).typtype;
        (*typentry).typrelid = (*typtup).typrelid;
        (*typentry).typsubscript = (*typtup).typsubscript;
        (*typentry).typelem = (*typtup).typelem;
        (*typentry).typarray = (*typtup).typarray;
        (*typentry).typcollation = (*typtup).typcollation;

        /*
         * Add an entry to RelIdToTypeIdCacheHash, if needed, before setting
         * TCFLAGS_HAVE_PG_TYPE_DATA, so that if it fails, the next call to
         * this function for this type_id will try again to insert it.
         */
        insert_rel_type_cache_if_needed(typentry);
        (*typentry).flags |= TCFLAGS_HAVE_PG_TYPE_DATA;

        ReleaseSysCache(tp);
    }

    /*
     * Look up opclasses if we haven't already and any dependent info is
     * requested.
     */
    if (flags
        & (TYPECACHE_EQ_OPR
            | TYPECACHE_LT_OPR
            | TYPECACHE_GT_OPR
            | TYPECACHE_CMP_PROC
            | TYPECACHE_EQ_OPR_FINFO
            | TYPECACHE_CMP_PROC_FINFO
            | TYPECACHE_BTREE_OPFAMILY))
        != 0
        && ((*typentry).flags & TCFLAGS_CHECKED_BTREE_OPCLASS) == 0
    {
        let opclass: Oid;

        opclass = GetDefaultOpClass(type_id, BTREE_AM_OID as Oid);
        if OidIsValid(opclass) {
            (*typentry).btree_opf = get_opclass_family(opclass);
            (*typentry).btree_opintype = get_opclass_input_type(opclass);
        } else {
            /* typentry->btree_opf = typentry->btree_opintype = InvalidOid */
            (*typentry).btree_opintype = InvalidOid;
            (*typentry).btree_opf = InvalidOid;
        }

        /*
         * Reset information derived from btree opclass.  Note in particular
         * that we'll redetermine the eq_opr even if we previously found one;
         * this matters in case a btree opclass has been added to a type that
         * previously had only a hash opclass.
         */
        (*typentry).flags &= !(TCFLAGS_CHECKED_EQ_OPR
            | TCFLAGS_CHECKED_LT_OPR
            | TCFLAGS_CHECKED_GT_OPR
            | TCFLAGS_CHECKED_CMP_PROC);
        (*typentry).flags |= TCFLAGS_CHECKED_BTREE_OPCLASS;
    }

    /*
     * If we need to look up equality operator, and there's no btree opclass,
     * force lookup of hash opclass.
     */
    if (flags & (TYPECACHE_EQ_OPR | TYPECACHE_EQ_OPR_FINFO)) != 0
        && ((*typentry).flags & TCFLAGS_CHECKED_EQ_OPR) == 0
        && (*typentry).btree_opf == InvalidOid
    {
        flags |= TYPECACHE_HASH_OPFAMILY;
    }

    if (flags
        & (TYPECACHE_HASH_PROC
            | TYPECACHE_HASH_PROC_FINFO
            | TYPECACHE_HASH_EXTENDED_PROC
            | TYPECACHE_HASH_EXTENDED_PROC_FINFO
            | TYPECACHE_HASH_OPFAMILY))
        != 0
        && ((*typentry).flags & TCFLAGS_CHECKED_HASH_OPCLASS) == 0
    {
        let opclass: Oid;

        opclass = GetDefaultOpClass(type_id, HASH_AM_OID as Oid);
        if OidIsValid(opclass) {
            (*typentry).hash_opf = get_opclass_family(opclass);
            (*typentry).hash_opintype = get_opclass_input_type(opclass);
        } else {
            /* typentry->hash_opf = typentry->hash_opintype = InvalidOid */
            (*typentry).hash_opintype = InvalidOid;
            (*typentry).hash_opf = InvalidOid;
        }

        /*
         * Reset information derived from hash opclass.  We do *not* reset the
         * eq_opr; if we already found one from the btree opclass, that
         * decision is still good.
         */
        (*typentry).flags &= !(TCFLAGS_CHECKED_HASH_PROC | TCFLAGS_CHECKED_HASH_EXTENDED_PROC);
        (*typentry).flags |= TCFLAGS_CHECKED_HASH_OPCLASS;
    }

    /*
     * Look for requested operators and functions, if we haven't already.
     */
    if (flags & (TYPECACHE_EQ_OPR | TYPECACHE_EQ_OPR_FINFO)) != 0
        && ((*typentry).flags & TCFLAGS_CHECKED_EQ_OPR) == 0
    {
        let mut eq_opr: Oid = InvalidOid;

        if (*typentry).btree_opf != InvalidOid {
            eq_opr = get_opfamily_member(
                (*typentry).btree_opf,
                (*typentry).btree_opintype,
                (*typentry).btree_opintype,
                BTEqualStrategyNumber as int16,
            );
        }
        if eq_opr == InvalidOid && (*typentry).hash_opf != InvalidOid {
            eq_opr = get_opfamily_member(
                (*typentry).hash_opf,
                (*typentry).hash_opintype,
                (*typentry).hash_opintype,
                HTEqualStrategyNumber as int16,
            );
        }

        /*
         * If the proposed equality operator is array_eq or record_eq, check
         * to see if the element type or column types support equality.  If
         * not, array_eq or record_eq would fail at runtime, so we don't want
         * to report that the type has equality.  (We can omit similar
         * checking for ranges and multiranges because ranges can't be created
         * in the first place unless their subtypes support equality.)
         */
        if eq_opr == ARRAY_EQ_OP as Oid && !array_element_has_equality(typentry) {
            eq_opr = InvalidOid;
        } else if eq_opr == RECORD_EQ_OP as Oid && !record_fields_have_equality(typentry) {
            eq_opr = InvalidOid;
        }

        /* Force update of eq_opr_finfo only if we're changing state */
        if (*typentry).eq_opr != eq_opr {
            (*typentry).eq_opr_finfo.fn_oid = InvalidOid;
        }

        (*typentry).eq_opr = eq_opr;

        /*
         * Reset info about hash functions whenever we pick up new info about
         * equality operator.  This is so we can ensure that the hash
         * functions match the operator.
         */
        (*typentry).flags &= !(TCFLAGS_CHECKED_HASH_PROC | TCFLAGS_CHECKED_HASH_EXTENDED_PROC);
        (*typentry).flags |= TCFLAGS_CHECKED_EQ_OPR;
    }
    if (flags & TYPECACHE_LT_OPR) != 0 && ((*typentry).flags & TCFLAGS_CHECKED_LT_OPR) == 0 {
        let mut lt_opr: Oid = InvalidOid;

        if (*typentry).btree_opf != InvalidOid {
            lt_opr = get_opfamily_member(
                (*typentry).btree_opf,
                (*typentry).btree_opintype,
                (*typentry).btree_opintype,
                BTLessStrategyNumber as int16,
            );
        }

        /*
         * As above, make sure array_cmp or record_cmp will succeed; but again
         * we need no special check for ranges or multiranges.
         */
        if lt_opr == ARRAY_LT_OP as Oid && !array_element_has_compare(typentry) {
            lt_opr = InvalidOid;
        } else if lt_opr == RECORD_LT_OP as Oid && !record_fields_have_compare(typentry) {
            lt_opr = InvalidOid;
        }

        (*typentry).lt_opr = lt_opr;
        (*typentry).flags |= TCFLAGS_CHECKED_LT_OPR;
    }
    if (flags & TYPECACHE_GT_OPR) != 0 && ((*typentry).flags & TCFLAGS_CHECKED_GT_OPR) == 0 {
        let mut gt_opr: Oid = InvalidOid;

        if (*typentry).btree_opf != InvalidOid {
            gt_opr = get_opfamily_member(
                (*typentry).btree_opf,
                (*typentry).btree_opintype,
                (*typentry).btree_opintype,
                BTGreaterStrategyNumber as int16,
            );
        }

        /*
         * As above, make sure array_cmp or record_cmp will succeed; but again
         * we need no special check for ranges or multiranges.
         */
        if gt_opr == ARRAY_GT_OP as Oid && !array_element_has_compare(typentry) {
            gt_opr = InvalidOid;
        } else if gt_opr == RECORD_GT_OP as Oid && !record_fields_have_compare(typentry) {
            gt_opr = InvalidOid;
        }

        (*typentry).gt_opr = gt_opr;
        (*typentry).flags |= TCFLAGS_CHECKED_GT_OPR;
    }
    if (flags & (TYPECACHE_CMP_PROC | TYPECACHE_CMP_PROC_FINFO)) != 0
        && ((*typentry).flags & TCFLAGS_CHECKED_CMP_PROC) == 0
    {
        let mut cmp_proc: Oid = InvalidOid;

        if (*typentry).btree_opf != InvalidOid {
            cmp_proc = get_opfamily_proc(
                (*typentry).btree_opf,
                (*typentry).btree_opintype,
                (*typentry).btree_opintype,
                BTORDER_PROC as int16,
            );
        }

        /*
         * As above, make sure array_cmp or record_cmp will succeed; but again
         * we need no special check for ranges or multiranges.
         */
        if cmp_proc == F_BTARRAYCMP as Oid && !array_element_has_compare(typentry) {
            cmp_proc = InvalidOid;
        } else if cmp_proc == F_BTRECORDCMP as Oid && !record_fields_have_compare(typentry) {
            cmp_proc = InvalidOid;
        }

        /* Force update of cmp_proc_finfo only if we're changing state */
        if (*typentry).cmp_proc != cmp_proc {
            (*typentry).cmp_proc_finfo.fn_oid = InvalidOid;
        }

        (*typentry).cmp_proc = cmp_proc;
        (*typentry).flags |= TCFLAGS_CHECKED_CMP_PROC;
    }
    if (flags & (TYPECACHE_HASH_PROC | TYPECACHE_HASH_PROC_FINFO)) != 0
        && ((*typentry).flags & TCFLAGS_CHECKED_HASH_PROC) == 0
    {
        let mut hash_proc: Oid = InvalidOid;

        /*
         * We insist that the eq_opr, if one has been determined, match the
         * hash opclass; else report there is no hash function.
         */
        if (*typentry).hash_opf != InvalidOid
            && (!OidIsValid((*typentry).eq_opr)
                || (*typentry).eq_opr
                    == get_opfamily_member(
                        (*typentry).hash_opf,
                        (*typentry).hash_opintype,
                        (*typentry).hash_opintype,
                        HTEqualStrategyNumber as int16,
                    ))
        {
            hash_proc = get_opfamily_proc(
                (*typentry).hash_opf,
                (*typentry).hash_opintype,
                (*typentry).hash_opintype,
                HASHSTANDARD_PROC as int16,
            );
        }

        /*
         * As above, make sure hash_array, hash_record, hash_range, or
         * hash_multirange will succeed.  Here we do need to check the range
         * cases.
         */
        if hash_proc == F_HASH_ARRAY as Oid && !array_element_has_hashing(typentry) {
            hash_proc = InvalidOid;
        } else if hash_proc == F_HASH_RECORD as Oid && !record_fields_have_hashing(typentry) {
            hash_proc = InvalidOid;
        } else if hash_proc == F_HASH_RANGE as Oid && !range_element_has_hashing(typentry) {
            hash_proc = InvalidOid;
        } else if hash_proc == F_HASH_MULTIRANGE as Oid && !multirange_element_has_hashing(typentry)
        {
            hash_proc = InvalidOid;
        }

        /* Force update of hash_proc_finfo only if we're changing state */
        if (*typentry).hash_proc != hash_proc {
            (*typentry).hash_proc_finfo.fn_oid = InvalidOid;
        }

        (*typentry).hash_proc = hash_proc;
        (*typentry).flags |= TCFLAGS_CHECKED_HASH_PROC;
    }
    if (flags & (TYPECACHE_HASH_EXTENDED_PROC | TYPECACHE_HASH_EXTENDED_PROC_FINFO)) != 0
        && ((*typentry).flags & TCFLAGS_CHECKED_HASH_EXTENDED_PROC) == 0
    {
        let mut hash_extended_proc: Oid = InvalidOid;

        /*
         * We insist that the eq_opr, if one has been determined, match the
         * hash opclass; else report there is no hash function.
         */
        if (*typentry).hash_opf != InvalidOid
            && (!OidIsValid((*typentry).eq_opr)
                || (*typentry).eq_opr
                    == get_opfamily_member(
                        (*typentry).hash_opf,
                        (*typentry).hash_opintype,
                        (*typentry).hash_opintype,
                        HTEqualStrategyNumber as int16,
                    ))
        {
            hash_extended_proc = get_opfamily_proc(
                (*typentry).hash_opf,
                (*typentry).hash_opintype,
                (*typentry).hash_opintype,
                HASHEXTENDED_PROC as int16,
            );
        }

        /*
         * As above, make sure hash_array_extended, hash_record_extended,
         * hash_range_extended, or hash_multirange_extended will succeed.
         */
        if hash_extended_proc == F_HASH_ARRAY_EXTENDED as Oid
            && !array_element_has_extended_hashing(typentry)
        {
            hash_extended_proc = InvalidOid;
        } else if hash_extended_proc == F_HASH_RECORD_EXTENDED as Oid
            && !record_fields_have_extended_hashing(typentry)
        {
            hash_extended_proc = InvalidOid;
        } else if hash_extended_proc == F_HASH_RANGE_EXTENDED as Oid
            && !range_element_has_extended_hashing(typentry)
        {
            hash_extended_proc = InvalidOid;
        } else if hash_extended_proc == F_HASH_MULTIRANGE_EXTENDED as Oid
            && !multirange_element_has_extended_hashing(typentry)
        {
            hash_extended_proc = InvalidOid;
        }

        /* Force update of proc finfo only if we're changing state */
        if (*typentry).hash_extended_proc != hash_extended_proc {
            (*typentry).hash_extended_proc_finfo.fn_oid = InvalidOid;
        }

        (*typentry).hash_extended_proc = hash_extended_proc;
        (*typentry).flags |= TCFLAGS_CHECKED_HASH_EXTENDED_PROC;
    }

    /*
     * Set up fmgr lookup info as requested
     *
     * Note: we tell fmgr the finfo structures live in CacheMemoryContext,
     * which is not quite right (they're really in the hash table's private
     * memory context) but this will do for our purposes.
     *
     * Note: the code above avoids invalidating the finfo structs unless the
     * referenced operator/function OID actually changes.  This is to prevent
     * unnecessary leakage of any subsidiary data attached to an finfo, since
     * that would cause session-lifespan memory leaks.
     */
    if (flags & TYPECACHE_EQ_OPR_FINFO) != 0
        && (*typentry).eq_opr_finfo.fn_oid == InvalidOid
        && (*typentry).eq_opr != InvalidOid
    {
        let eq_opr_func: Oid;

        eq_opr_func = get_opcode((*typentry).eq_opr);
        if eq_opr_func != InvalidOid {
            fmgr_info_cxt(
                eq_opr_func,
                &raw mut (*typentry).eq_opr_finfo,
                CacheMemoryContext,
            );
        }
    }
    if (flags & TYPECACHE_CMP_PROC_FINFO) != 0
        && (*typentry).cmp_proc_finfo.fn_oid == InvalidOid
        && (*typentry).cmp_proc != InvalidOid
    {
        fmgr_info_cxt(
            (*typentry).cmp_proc,
            &raw mut (*typentry).cmp_proc_finfo,
            CacheMemoryContext,
        );
    }
    if (flags & TYPECACHE_HASH_PROC_FINFO) != 0
        && (*typentry).hash_proc_finfo.fn_oid == InvalidOid
        && (*typentry).hash_proc != InvalidOid
    {
        fmgr_info_cxt(
            (*typentry).hash_proc,
            &raw mut (*typentry).hash_proc_finfo,
            CacheMemoryContext,
        );
    }
    if (flags & TYPECACHE_HASH_EXTENDED_PROC_FINFO) != 0
        && (*typentry).hash_extended_proc_finfo.fn_oid == InvalidOid
        && (*typentry).hash_extended_proc != InvalidOid
    {
        fmgr_info_cxt(
            (*typentry).hash_extended_proc,
            &raw mut (*typentry).hash_extended_proc_finfo,
            CacheMemoryContext,
        );
    }

    /*
     * If it's a composite type (row type), get tupdesc if requested
     */
    if (flags & TYPECACHE_TUPDESC) != 0
        && (*typentry).tupDesc.is_null()
        && (*typentry).typtype == TYPTYPE_COMPOSITE as c_char
    {
        load_typcache_tupdesc(typentry);
    }

    /*
     * If requested, get information about a range type
     *
     * This includes making sure that the basic info about the range element
     * type is up-to-date.
     */
    if (flags & TYPECACHE_RANGE_INFO) != 0 && (*typentry).typtype == TYPTYPE_RANGE as c_char {
        if (*typentry).rngelemtype.is_null() {
            load_rangetype_info(typentry);
        } else if ((*(*typentry).rngelemtype).flags & TCFLAGS_HAVE_PG_TYPE_DATA) == 0 {
            let _ = lookup_type_cache((*(*typentry).rngelemtype).type_id, 0);
        }
    }

    /*
     * If requested, get information about a multirange type
     */
    if (flags & TYPECACHE_MULTIRANGE_INFO) != 0
        && (*typentry).rngtype.is_null()
        && (*typentry).typtype == TYPTYPE_MULTIRANGE as c_char
    {
        load_multirangetype_info(typentry);
    }

    /*
     * If requested, get information about a domain type
     */
    if (flags & TYPECACHE_DOMAIN_BASE_INFO) != 0
        && (*typentry).domainBaseType == InvalidOid
        && (*typentry).typtype == TYPTYPE_DOMAIN as c_char
    {
        (*typentry).domainBaseTypmod = -1;
        (*typentry).domainBaseType =
            getBaseTypeAndTypmod(type_id, &raw mut (*typentry).domainBaseTypmod);
    }
    if (flags & TYPECACHE_DOMAIN_CONSTR_INFO) != 0
        && ((*typentry).flags & TCFLAGS_CHECKED_DOMAIN_CONSTRAINTS) == 0
        && (*typentry).typtype == TYPTYPE_DOMAIN as c_char
    {
        load_domaintype_info(typentry);
    }

    typentry
}

/*
 * load_typcache_tupdesc --- helper routine to set up composite type's tupDesc
 */
unsafe fn load_typcache_tupdesc(typentry: *mut TypeCacheEntry) {
    pg_func!(load_typcache_tupdesc);
    let rel: Relation;

    if !OidIsValid((*typentry).typrelid) {
        /* should not happen */
        elog!(
            ERROR,
            "invalid typrelid for composite type %u",
            (*typentry).type_id
        );
    }
    rel = relation_open((*typentry).typrelid, AccessShareLock);
    Assert!((*(*rel).rd_rel).reltype == (*typentry).type_id);

    /*
     * Link to the tupdesc and increment its refcount (we assert it's a
     * refcounted descriptor).  We don't use IncrTupleDescRefCount() for this,
     * because the reference mustn't be entered in the current resource owner;
     * it can outlive the current query.
     */
    (*typentry).tupDesc = RelationGetDescr(rel);

    Assert!((*(*typentry).tupDesc).tdrefcount > 0);
    (*(*typentry).tupDesc).tdrefcount += 1;

    /*
     * In future, we could take some pains to not change tupDesc_identifier if
     * the tupdesc didn't really change; but for now it's not worth it.
     */
    tupledesc_id_counter += 1;
    (*typentry).tupDesc_identifier = tupledesc_id_counter;

    relation_close(rel, AccessShareLock);
}

/*
 * load_rangetype_info --- helper routine to set up range type information
 */
unsafe fn load_rangetype_info(typentry: *mut TypeCacheEntry) {
    pg_func!(load_rangetype_info);
    let pg_range: Form_pg_range;
    let tup: HeapTuple;
    let subtypeOid: Oid;
    let opclassOid: Oid;
    let canonicalOid: Oid;
    let subdiffOid: Oid;
    let opfamilyOid: Oid;
    let opcintype: Oid;
    let cmpFnOid: Oid;

    /* get information from pg_range */
    tup = SearchSysCache1(RANGETYPE, ObjectIdGetDatum((*typentry).type_id));
    /* should not fail, since we already checked typtype ... */
    if !HeapTupleIsValid(tup) {
        elog!(
            ERROR,
            "cache lookup failed for range type %u",
            (*typentry).type_id
        );
    }
    pg_range = GETSTRUCT(tup) as Form_pg_range;

    subtypeOid = (*pg_range).rngsubtype;
    (*typentry).rng_collation = (*pg_range).rngcollation;
    opclassOid = (*pg_range).rngsubopc;
    canonicalOid = (*pg_range).rngcanonical;
    subdiffOid = (*pg_range).rngsubdiff;

    ReleaseSysCache(tup);

    /* get opclass properties and look up the comparison function */
    opfamilyOid = get_opclass_family(opclassOid);
    opcintype = get_opclass_input_type(opclassOid);
    (*typentry).rng_opfamily = opfamilyOid;

    cmpFnOid = get_opfamily_proc(opfamilyOid, opcintype, opcintype, BTORDER_PROC as int16);
    if !RegProcedureIsValid(cmpFnOid) {
        elog!(
            ERROR,
            "missing support function %d(%u,%u) in opfamily %u",
            BTORDER_PROC as c_int,
            opcintype,
            opcintype,
            opfamilyOid
        );
    }

    /* set up cached fmgrinfo structs */
    fmgr_info_cxt(
        cmpFnOid,
        &raw mut (*typentry).rng_cmp_proc_finfo,
        CacheMemoryContext,
    );
    if OidIsValid(canonicalOid) {
        fmgr_info_cxt(
            canonicalOid,
            &raw mut (*typentry).rng_canonical_finfo,
            CacheMemoryContext,
        );
    }
    if OidIsValid(subdiffOid) {
        fmgr_info_cxt(
            subdiffOid,
            &raw mut (*typentry).rng_subdiff_finfo,
            CacheMemoryContext,
        );
    }

    /* Lastly, set up link to the element type --- this marks data valid */
    (*typentry).rngelemtype = lookup_type_cache(subtypeOid, 0);
}

/*
 * load_multirangetype_info --- helper routine to set up multirange type
 * information
 */
unsafe fn load_multirangetype_info(typentry: *mut TypeCacheEntry) {
    pg_func!(load_multirangetype_info);
    let rangetypeOid: Oid;

    rangetypeOid = get_multirange_range((*typentry).type_id);
    if !OidIsValid(rangetypeOid) {
        elog!(
            ERROR,
            "cache lookup failed for multirange type %u",
            (*typentry).type_id
        );
    }

    (*typentry).rngtype = lookup_type_cache(rangetypeOid, TYPECACHE_RANGE_INFO);
}

/*
 * load_domaintype_info --- helper routine to set up domain constraint info
 *
 * Note: we assume we're called in a relatively short-lived context, so it's
 * okay to leak data into the current context while scanning pg_constraint.
 * We build the new DomainConstraintCache data in a context underneath
 * CurrentMemoryContext, and reparent it under CacheMemoryContext when
 * complete.
 */
unsafe fn load_domaintype_info(typentry: *mut TypeCacheEntry) {
    pg_func!(load_domaintype_info);
    let mut typeOid: Oid = (*typentry).type_id;
    let mut dcc: *mut DomainConstraintCache;
    let mut notNull: bool = false;
    let mut ccons: *mut *mut DomainConstraintState;
    let mut cconslen: c_int;
    let conRel: Relation;
    let mut oldcxt: MemoryContext;

    /*
     * If we're here, any existing constraint info is stale, so release it.
     * For safety, be sure to null the link before trying to delete the data.
     */
    if !(*typentry).domainData.is_null() {
        dcc = (*typentry).domainData as *mut DomainConstraintCache;
        (*typentry).domainData = null_mut();
        decr_dcc_refcount(dcc);
    }

    /*
     * We try to optimize the common case of no domain constraints, so don't
     * create the dcc object and context until we find a constraint.  Likewise
     * for the temp sorting array.
     */
    dcc = null_mut();
    ccons = null_mut();
    cconslen = 0;

    /*
     * Scan pg_constraint for relevant constraints.  We want to find
     * constraints for not just this domain, but any ancestor domains, so the
     * outer loop crawls up the domain stack.
     */
    conRel = table_open(ConstraintRelationId as Oid, AccessShareLock);

    loop {
        let tup: HeapTuple;
        let mut conTup: HeapTuple;
        let typTup: Form_pg_type;
        let mut nccons: c_int = 0;
        let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
        let scan: SysScanDesc;

        tup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typeOid));
        if !HeapTupleIsValid(tup) {
            elog!(ERROR, "cache lookup failed for type %u", typeOid);
        }
        typTup = GETSTRUCT(tup) as Form_pg_type;

        if (*typTup).typtype != TYPTYPE_DOMAIN as c_char {
            /* Not a domain, so done */
            ReleaseSysCache(tup);
            break;
        }

        /* Test for NOT NULL Constraint */
        if (*typTup).typnotnull {
            notNull = true;
        }

        /* Look for CHECK Constraints on this domain */
        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>(),
            Anum_pg_constraint_contypid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(typeOid),
        );

        scan = systable_beginscan(
            conRel,
            ConstraintTypidIndexId as Oid,
            true,
            null_mut(),
            1,
            key.as_mut_ptr().cast::<ScanKeyData>(),
        );

        loop {
            conTup = systable_getnext(scan);
            if !HeapTupleIsValid(conTup) {
                break;
            }
            let c: Form_pg_constraint = GETSTRUCT(conTup) as Form_pg_constraint;
            let val: Datum;
            let mut isNull: bool = false;
            let constring: *mut c_char;
            let mut check_expr: *mut Expr;
            let r: *mut DomainConstraintState;

            /* Ignore non-CHECK constraints */
            if (*c).contype != CONSTRAINT_CHECK as c_char {
                continue;
            }

            /* Not expecting conbin to be NULL, but we'll test for it anyway */
            val = fastgetattr(
                conTup,
                Anum_pg_constraint_conbin,
                (*conRel).rd_att,
                &raw mut isNull,
            );
            if isNull {
                elog!(
                    ERROR,
                    "domain \"%s\" constraint \"%s\" has NULL conbin",
                    NameStr(&raw const (*typTup).typname),
                    NameStr(&raw const (*c).conname)
                );
            }

            /* Create the DomainConstraintCache object and context if needed */
            if dcc.is_null() {
                let cxt: MemoryContext;

                cxt = AllocSetContextCreate(
                    CurrentMemoryContext,
                    c"Domain constraints",
                    /* ALLOCSET_SMALL_SIZES */
                    ALLOCSET_SMALL_MINSIZE as Size,
                    ALLOCSET_SMALL_INITSIZE as Size,
                    ALLOCSET_SMALL_MAXSIZE as Size,
                );
                dcc = MemoryContextAlloc(cxt, size_of::<DomainConstraintCache>())
                    as *mut DomainConstraintCache;
                (*dcc).constraints = NIL;
                (*dcc).dccContext = cxt;
                (*dcc).dccRefCount = 0;
            }

            /* Convert conbin to a node tree, still in caller's context */
            constring = TextDatumGetCString(val);
            check_expr = stringToNode(constring) as *mut Expr;

            /*
             * Plan the expression, since ExecInitExpr will expect that.
             *
             * Note: caching the result of expression_planner() is not very
             * good practice.  Ideally we'd use a CachedExpression here so
             * that we would react promptly to, eg, changes in inlined
             * functions.  However, because we don't support mutable domain
             * CHECK constraints, it's not really clear that it's worth the
             * extra overhead to do that.
             */
            check_expr = expression_planner(check_expr);

            /* Create only the minimally needed stuff in dccContext */
            oldcxt = MemoryContextSwitchTo((*dcc).dccContext);

            r = makeNode::<DomainConstraintState>(T_DomainConstraintState);
            (*r).constrainttype = DOM_CONSTRAINT_CHECK;
            (*r).name = pstrdup(NameStr(&raw const (*c).conname));
            (*r).check_expr = copyObject(check_expr);
            (*r).check_exprstate = null_mut();

            MemoryContextSwitchTo(oldcxt);

            /* Accumulate constraints in an array, for sorting below */
            if ccons.is_null() {
                cconslen = 8;
                ccons = palloc(
                    (cconslen as Size).wrapping_mul(size_of::<*mut DomainConstraintState>()),
                ) as *mut *mut DomainConstraintState;
            } else if nccons >= cconslen {
                cconslen = cconslen.wrapping_mul(2);
                ccons = repalloc(
                    ccons as *mut c_void,
                    (cconslen as Size).wrapping_mul(size_of::<*mut DomainConstraintState>()),
                ) as *mut *mut DomainConstraintState;
            }
            *ccons.offset(nccons as isize) = r;
            nccons += 1;
        }

        systable_endscan(scan);

        if nccons > 0 {
            /*
             * Sort the items for this domain, so that CHECKs are applied in a
             * deterministic order.
             */
            if nccons > 1 {
                qsort(
                    ccons,
                    nccons as usize,
                    size_of::<*mut DomainConstraintState>(),
                    dcs_cmp,
                );
            }

            /*
             * Now attach them to the overall list.  Use lcons() here because
             * constraints of parent domains should be applied earlier.
             */
            oldcxt = MemoryContextSwitchTo((*dcc).dccContext);
            while nccons > 0 {
                nccons -= 1;
                (*dcc).constraints = lcons(
                    *ccons.offset(nccons as isize) as *mut c_void,
                    (*dcc).constraints,
                );
            }
            MemoryContextSwitchTo(oldcxt);
        }

        /* loop to next domain in stack */
        typeOid = (*typTup).typbasetype;
        ReleaseSysCache(tup);
    }

    table_close(conRel, AccessShareLock);

    /*
     * Only need to add one NOT NULL check regardless of how many domains in
     * the stack request it.
     */
    if notNull {
        let r: *mut DomainConstraintState;

        /* Create the DomainConstraintCache object and context if needed */
        if dcc.is_null() {
            let cxt: MemoryContext;

            cxt = AllocSetContextCreate(
                CurrentMemoryContext,
                c"Domain constraints",
                /* ALLOCSET_SMALL_SIZES */
                ALLOCSET_SMALL_MINSIZE as Size,
                ALLOCSET_SMALL_INITSIZE as Size,
                ALLOCSET_SMALL_MAXSIZE as Size,
            );
            dcc = MemoryContextAlloc(cxt, size_of::<DomainConstraintCache>())
                as *mut DomainConstraintCache;
            (*dcc).constraints = NIL;
            (*dcc).dccContext = cxt;
            (*dcc).dccRefCount = 0;
        }

        /* Create node trees in DomainConstraintCache's context */
        oldcxt = MemoryContextSwitchTo((*dcc).dccContext);

        r = makeNode::<DomainConstraintState>(T_DomainConstraintState);

        (*r).constrainttype = DOM_CONSTRAINT_NOTNULL;
        (*r).name = pstrdup(c"NOT NULL".as_ptr());
        (*r).check_expr = null_mut();
        (*r).check_exprstate = null_mut();

        /* lcons to apply the nullness check FIRST */
        (*dcc).constraints = lcons(r as *mut c_void, (*dcc).constraints);

        MemoryContextSwitchTo(oldcxt);
    }

    /*
     * If we made a constraint object, move it into CacheMemoryContext and
     * attach it to the typcache entry.
     */
    if !dcc.is_null() {
        MemoryContextSetParent((*dcc).dccContext, CacheMemoryContext);
        (*typentry).domainData = dcc as *mut pg_sys::DomainConstraintCache;
        (*dcc).dccRefCount += 1; /* count the typcache's reference */
    }

    /* Either way, the typcache entry's domain data is now valid. */
    (*typentry).flags |= TCFLAGS_CHECKED_DOMAIN_CONSTRAINTS;
}

/*
 * qsort comparator to sort DomainConstraintState pointers by name
 *
 * (Static in the C; passed to qsort as a function pointer.)
 */
unsafe extern "C" fn dcs_cmp(a: *const c_void, b: *const c_void) -> c_int {
    let ca: *const *const DomainConstraintState = a as *const *const DomainConstraintState;
    let cb: *const *const DomainConstraintState = b as *const *const DomainConstraintState;

    strcmp((**ca).name, (**cb).name)
}

/*
 * decr_dcc_refcount --- decrement a DomainConstraintCache's refcount,
 * and free it if no references remain
 */
unsafe fn decr_dcc_refcount(dcc: *mut DomainConstraintCache) {
    Assert!((*dcc).dccRefCount > 0);
    (*dcc).dccRefCount -= 1;
    if (*dcc).dccRefCount <= 0 {
        MemoryContextDelete((*dcc).dccContext);
    }
}

/*
 * Context reset/delete callback for a DomainConstraintRef
 *
 * (Static in the C; registered as a MemoryContextCallbackFunction.)
 */
unsafe extern "C" fn dccref_deletion_callback(arg: *mut c_void) {
    let ref_: *mut DomainConstraintRef = arg as *mut DomainConstraintRef;
    let dcc: *mut DomainConstraintCache = (*ref_).dcc as *mut DomainConstraintCache;

    /* Paranoia --- be sure link is nulled before trying to release */
    if !dcc.is_null() {
        (*ref_).constraints = NIL;
        (*ref_).dcc = null_mut();
        decr_dcc_refcount(dcc);
    }
}

/*
 * prep_domain_constraints --- prepare domain constraints for execution
 *
 * The expression trees stored in the DomainConstraintCache's list are
 * converted to executable expression state trees stored in execctx.
 */
unsafe fn prep_domain_constraints(constraints: *mut List, execctx: MemoryContext) -> *mut List {
    let mut result: *mut List = NIL;
    let oldcxt: MemoryContext;
    let mut lc: *mut ListCell;

    oldcxt = MemoryContextSwitchTo(execctx);

    foreach!(lc, constraints, {
        let r: *mut DomainConstraintState = *lfirst(lc) as *mut DomainConstraintState;
        let newr: *mut DomainConstraintState;

        newr = makeNode::<DomainConstraintState>(T_DomainConstraintState);
        (*newr).constrainttype = (*r).constrainttype;
        (*newr).name = (*r).name;
        (*newr).check_expr = (*r).check_expr;
        (*newr).check_exprstate = ExecInitExpr((*r).check_expr, null_mut());

        result = lappend(result, newr as *mut c_void);
    });

    MemoryContextSwitchTo(oldcxt);

    result
}

/*
 * InitDomainConstraintRef --- initialize a DomainConstraintRef struct
 *
 * Caller must tell us the MemoryContext in which the DomainConstraintRef
 * lives.  The ref will be cleaned up when that context is reset/deleted.
 *
 * Caller must also tell us whether it wants check_exprstate fields to be
 * computed in the DomainConstraintState nodes attached to this ref.
 * If it doesn't, we need not make a copy of the DomainConstraintState list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitDomainConstraintRef(
    type_id: Oid,
    ref_: *mut DomainConstraintRef,
    refctx: MemoryContext,
    need_exprstate: bool,
) {
    /* Look up the typcache entry --- we assume it survives indefinitely */
    (*ref_).tcache = lookup_type_cache(type_id, TYPECACHE_DOMAIN_CONSTR_INFO);
    (*ref_).need_exprstate = need_exprstate;
    /* For safety, establish the callback before acquiring a refcount */
    (*ref_).refctx = refctx;
    (*ref_).dcc = null_mut();
    (*ref_).callback.func = Some(dccref_deletion_callback);
    (*ref_).callback.arg = ref_ as *mut c_void;
    MemoryContextRegisterResetCallback(refctx, &raw mut (*ref_).callback);
    /* Acquire refcount if there are constraints, and set up exported list */
    if !(*(*ref_).tcache).domainData.is_null() {
        (*ref_).dcc = (*(*ref_).tcache).domainData;
        (*((*ref_).dcc as *mut DomainConstraintCache)).dccRefCount += 1;
        if (*ref_).need_exprstate {
            (*ref_).constraints = prep_domain_constraints(
                (*((*ref_).dcc as *mut DomainConstraintCache)).constraints,
                (*ref_).refctx,
            );
        } else {
            (*ref_).constraints = (*((*ref_).dcc as *mut DomainConstraintCache)).constraints;
        }
    } else {
        (*ref_).constraints = NIL;
    }
}

/*
 * UpdateDomainConstraintRef --- recheck validity of domain constraint info
 *
 * If the domain's constraint set changed, ref->constraints is updated to
 * point at a new list of cached constraints.
 *
 * In the normal case where nothing happened to the domain, this is cheap
 * enough that it's reasonable (and expected) to check before *each* use
 * of the constraint info.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UpdateDomainConstraintRef(ref_: *mut DomainConstraintRef) {
    let typentry: *mut TypeCacheEntry = (*ref_).tcache;

    /* Make sure typcache entry's data is up to date */
    if ((*typentry).flags & TCFLAGS_CHECKED_DOMAIN_CONSTRAINTS) == 0
        && (*typentry).typtype == TYPTYPE_DOMAIN as c_char
    {
        load_domaintype_info(typentry);
    }

    /* Transfer to ref object if there's new info, adjusting refcounts */
    if (*ref_).dcc != (*typentry).domainData {
        /* Paranoia --- be sure link is nulled before trying to release */
        let mut dcc: *mut DomainConstraintCache = (*ref_).dcc as *mut DomainConstraintCache;

        if !dcc.is_null() {
            /*
             * Note: we just leak the previous list of executable domain
             * constraints.  Alternatively, we could keep those in a child
             * context of ref->refctx and free that context at this point.
             * However, in practice this code path will be taken so seldom
             * that the extra bookkeeping for a child context doesn't seem
             * worthwhile; we'll just allow a leak for the lifespan of refctx.
             */
            (*ref_).constraints = NIL;
            (*ref_).dcc = null_mut();
            decr_dcc_refcount(dcc);
        }
        dcc = (*typentry).domainData as *mut DomainConstraintCache;
        if !dcc.is_null() {
            (*ref_).dcc = dcc as *mut pg_sys::DomainConstraintCache;
            (*dcc).dccRefCount += 1;
            if (*ref_).need_exprstate {
                (*ref_).constraints = prep_domain_constraints((*dcc).constraints, (*ref_).refctx);
            } else {
                (*ref_).constraints = (*dcc).constraints;
            }
        }
    }
}

/*
 * DomainHasConstraints --- utility routine to check if a domain has constraints
 *
 * Returns true if the domain has any constraints at all.  If has_volatile
 * is not NULL, also checks whether any CHECK constraint contains a volatile
 * expression and sets *has_volatile accordingly.
 *
 * This is defined to return false, not fail, if type is not a domain.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DomainHasConstraints(type_id: Oid, has_volatile: *mut bool) -> bool {
    let typentry: *mut TypeCacheEntry;

    /*
     * Note: a side effect is to cause the typcache's domain data to become
     * valid.  This is fine since we'll likely need it soon if there is any.
     */
    typentry = lookup_type_cache(type_id, TYPECACHE_DOMAIN_CONSTR_INFO);

    if (*typentry).domainData.is_null() {
        return false;
    }

    if !has_volatile.is_null() {
        *has_volatile = false;

        foreach_node!(
            DomainConstraintState,
            T_DomainConstraintState,
            constrstate,
            constrstate__state,
            (*((*typentry).domainData as *mut DomainConstraintCache)).constraints,
            {
                if (*constrstate).constrainttype == DOM_CONSTRAINT_CHECK
                    && contain_volatile_functions((*constrstate).check_expr as *mut Node)
                {
                    *has_volatile = true;
                    break;
                }
            }
        );
    }

    true
}

/*
 * array_element_has_equality and friends are helper routines to check
 * whether we should believe that array_eq and related functions will work
 * on the given array type or composite type.
 *
 * The logic above may call these repeatedly on the same type entry, so we
 * make use of the typentry->flags field to cache the results once known.
 * Also, we assume that we'll probably want all these facts about the type
 * if we want any, so we cache them all using only one lookup of the
 * component datatype(s).
 */

unsafe fn array_element_has_equality(typentry: *mut TypeCacheEntry) -> bool {
    if ((*typentry).flags & TCFLAGS_CHECKED_ELEM_PROPERTIES) == 0 {
        cache_array_element_properties(typentry);
    }
    ((*typentry).flags & TCFLAGS_HAVE_ELEM_EQUALITY) != 0
}

unsafe fn array_element_has_compare(typentry: *mut TypeCacheEntry) -> bool {
    if ((*typentry).flags & TCFLAGS_CHECKED_ELEM_PROPERTIES) == 0 {
        cache_array_element_properties(typentry);
    }
    ((*typentry).flags & TCFLAGS_HAVE_ELEM_COMPARE) != 0
}

unsafe fn array_element_has_hashing(typentry: *mut TypeCacheEntry) -> bool {
    if ((*typentry).flags & TCFLAGS_CHECKED_ELEM_PROPERTIES) == 0 {
        cache_array_element_properties(typentry);
    }
    ((*typentry).flags & TCFLAGS_HAVE_ELEM_HASHING) != 0
}

unsafe fn array_element_has_extended_hashing(typentry: *mut TypeCacheEntry) -> bool {
    if ((*typentry).flags & TCFLAGS_CHECKED_ELEM_PROPERTIES) == 0 {
        cache_array_element_properties(typentry);
    }
    ((*typentry).flags & TCFLAGS_HAVE_ELEM_EXTENDED_HASHING) != 0
}

unsafe fn cache_array_element_properties(typentry: *mut TypeCacheEntry) {
    let elem_type: Oid = get_base_element_type((*typentry).type_id);

    if OidIsValid(elem_type) {
        let elementry: *mut TypeCacheEntry;

        elementry = lookup_type_cache(
            elem_type,
            TYPECACHE_EQ_OPR
                | TYPECACHE_CMP_PROC
                | TYPECACHE_HASH_PROC
                | TYPECACHE_HASH_EXTENDED_PROC,
        );
        if OidIsValid((*elementry).eq_opr) {
            (*typentry).flags |= TCFLAGS_HAVE_ELEM_EQUALITY;
        }
        if OidIsValid((*elementry).cmp_proc) {
            (*typentry).flags |= TCFLAGS_HAVE_ELEM_COMPARE;
        }
        if OidIsValid((*elementry).hash_proc) {
            (*typentry).flags |= TCFLAGS_HAVE_ELEM_HASHING;
        }
        if OidIsValid((*elementry).hash_extended_proc) {
            (*typentry).flags |= TCFLAGS_HAVE_ELEM_EXTENDED_HASHING;
        }
    }
    (*typentry).flags |= TCFLAGS_CHECKED_ELEM_PROPERTIES;
}

/*
 * Likewise, some helper functions for composite types.
 */

unsafe fn record_fields_have_equality(typentry: *mut TypeCacheEntry) -> bool {
    if ((*typentry).flags & TCFLAGS_CHECKED_FIELD_PROPERTIES) == 0 {
        cache_record_field_properties(typentry);
    }
    ((*typentry).flags & TCFLAGS_HAVE_FIELD_EQUALITY) != 0
}

unsafe fn record_fields_have_compare(typentry: *mut TypeCacheEntry) -> bool {
    if ((*typentry).flags & TCFLAGS_CHECKED_FIELD_PROPERTIES) == 0 {
        cache_record_field_properties(typentry);
    }
    ((*typentry).flags & TCFLAGS_HAVE_FIELD_COMPARE) != 0
}

unsafe fn record_fields_have_hashing(typentry: *mut TypeCacheEntry) -> bool {
    if ((*typentry).flags & TCFLAGS_CHECKED_FIELD_PROPERTIES) == 0 {
        cache_record_field_properties(typentry);
    }
    ((*typentry).flags & TCFLAGS_HAVE_FIELD_HASHING) != 0
}

unsafe fn record_fields_have_extended_hashing(typentry: *mut TypeCacheEntry) -> bool {
    if ((*typentry).flags & TCFLAGS_CHECKED_FIELD_PROPERTIES) == 0 {
        cache_record_field_properties(typentry);
    }
    ((*typentry).flags & TCFLAGS_HAVE_FIELD_EXTENDED_HASHING) != 0
}

unsafe fn cache_record_field_properties(typentry: *mut TypeCacheEntry) {
    /*
     * For type RECORD, we can't really tell what will work, since we don't
     * have access here to the specific anonymous type.  Just assume that
     * equality and comparison will (we may get a failure at runtime).  We
     * could also claim that hashing works, but then if code that has the
     * option between a comparison-based (sort-based) and a hash-based plan
     * chooses hashing, stuff could fail that would otherwise work if it chose
     * a comparison-based plan.  In practice more types support comparison
     * than hashing.
     */
    if (*typentry).type_id == RECORDOID as Oid {
        (*typentry).flags |= TCFLAGS_HAVE_FIELD_EQUALITY | TCFLAGS_HAVE_FIELD_COMPARE;
    } else if (*typentry).typtype == TYPTYPE_COMPOSITE as c_char {
        let tupdesc: TupleDesc;
        let mut newflags: c_int;
        let mut i: c_int;

        /* Fetch composite type's tupdesc if we don't have it already */
        if (*typentry).tupDesc.is_null() {
            load_typcache_tupdesc(typentry);
        }
        tupdesc = (*typentry).tupDesc;

        /* Must bump the refcount while we do additional catalog lookups */
        IncrTupleDescRefCount(tupdesc);

        /* Have each property if all non-dropped fields have the property */
        newflags = TCFLAGS_HAVE_FIELD_EQUALITY
            | TCFLAGS_HAVE_FIELD_COMPARE
            | TCFLAGS_HAVE_FIELD_HASHING
            | TCFLAGS_HAVE_FIELD_EXTENDED_HASHING;
        i = 0;
        while i < (*tupdesc).natts {
            let fieldentry: *mut TypeCacheEntry;
            let attr: Form_pg_attribute = TupleDescAttr(tupdesc, i);

            if (*attr).attisdropped {
                i += 1;
                continue;
            }

            fieldentry = lookup_type_cache(
                (*attr).atttypid,
                TYPECACHE_EQ_OPR
                    | TYPECACHE_CMP_PROC
                    | TYPECACHE_HASH_PROC
                    | TYPECACHE_HASH_EXTENDED_PROC,
            );
            if !OidIsValid((*fieldentry).eq_opr) {
                newflags &= !TCFLAGS_HAVE_FIELD_EQUALITY;
            }
            if !OidIsValid((*fieldentry).cmp_proc) {
                newflags &= !TCFLAGS_HAVE_FIELD_COMPARE;
            }
            if !OidIsValid((*fieldentry).hash_proc) {
                newflags &= !TCFLAGS_HAVE_FIELD_HASHING;
            }
            if !OidIsValid((*fieldentry).hash_extended_proc) {
                newflags &= !TCFLAGS_HAVE_FIELD_EXTENDED_HASHING;
            }

            /* We can drop out of the loop once we disprove all bits */
            if newflags == 0 {
                break;
            }
            i += 1;
        }
        (*typentry).flags |= newflags;

        DecrTupleDescRefCount(tupdesc);
    } else if (*typentry).typtype == TYPTYPE_DOMAIN as c_char {
        /* If it's domain over composite, copy base type's properties */
        let baseentry: *mut TypeCacheEntry;

        /* load up basetype info if we didn't already */
        if (*typentry).domainBaseType == InvalidOid {
            (*typentry).domainBaseTypmod = -1;
            (*typentry).domainBaseType =
                getBaseTypeAndTypmod((*typentry).type_id, &raw mut (*typentry).domainBaseTypmod);
        }
        baseentry = lookup_type_cache(
            (*typentry).domainBaseType,
            TYPECACHE_EQ_OPR
                | TYPECACHE_CMP_PROC
                | TYPECACHE_HASH_PROC
                | TYPECACHE_HASH_EXTENDED_PROC,
        );
        if (*baseentry).typtype == TYPTYPE_COMPOSITE as c_char {
            (*typentry).flags |= TCFLAGS_DOMAIN_BASE_IS_COMPOSITE;
            (*typentry).flags |= (*baseentry).flags
                & (TCFLAGS_HAVE_FIELD_EQUALITY
                    | TCFLAGS_HAVE_FIELD_COMPARE
                    | TCFLAGS_HAVE_FIELD_HASHING
                    | TCFLAGS_HAVE_FIELD_EXTENDED_HASHING);
        }
    }
    (*typentry).flags |= TCFLAGS_CHECKED_FIELD_PROPERTIES;
}

/*
 * Likewise, some helper functions for range and multirange types.
 *
 * We can borrow the flag bits for array element properties to use for range
 * element properties, since those flag bits otherwise have no use in a
 * range or multirange type's typcache entry.
 */

unsafe fn range_element_has_hashing(typentry: *mut TypeCacheEntry) -> bool {
    if ((*typentry).flags & TCFLAGS_CHECKED_ELEM_PROPERTIES) == 0 {
        cache_range_element_properties(typentry);
    }
    ((*typentry).flags & TCFLAGS_HAVE_ELEM_HASHING) != 0
}

unsafe fn range_element_has_extended_hashing(typentry: *mut TypeCacheEntry) -> bool {
    if ((*typentry).flags & TCFLAGS_CHECKED_ELEM_PROPERTIES) == 0 {
        cache_range_element_properties(typentry);
    }
    ((*typentry).flags & TCFLAGS_HAVE_ELEM_EXTENDED_HASHING) != 0
}

unsafe fn cache_range_element_properties(typentry: *mut TypeCacheEntry) {
    /* load up subtype link if we didn't already */
    if (*typentry).rngelemtype.is_null() && (*typentry).typtype == TYPTYPE_RANGE as c_char {
        load_rangetype_info(typentry);
    }

    if !(*typentry).rngelemtype.is_null() {
        let elementry: *mut TypeCacheEntry;

        /* might need to calculate subtype's hash function properties */
        elementry = lookup_type_cache(
            (*(*typentry).rngelemtype).type_id,
            TYPECACHE_HASH_PROC | TYPECACHE_HASH_EXTENDED_PROC,
        );
        if OidIsValid((*elementry).hash_proc) {
            (*typentry).flags |= TCFLAGS_HAVE_ELEM_HASHING;
        }
        if OidIsValid((*elementry).hash_extended_proc) {
            (*typentry).flags |= TCFLAGS_HAVE_ELEM_EXTENDED_HASHING;
        }
    }
    (*typentry).flags |= TCFLAGS_CHECKED_ELEM_PROPERTIES;
}

unsafe fn multirange_element_has_hashing(typentry: *mut TypeCacheEntry) -> bool {
    if ((*typentry).flags & TCFLAGS_CHECKED_ELEM_PROPERTIES) == 0 {
        cache_multirange_element_properties(typentry);
    }
    ((*typentry).flags & TCFLAGS_HAVE_ELEM_HASHING) != 0
}

unsafe fn multirange_element_has_extended_hashing(typentry: *mut TypeCacheEntry) -> bool {
    if ((*typentry).flags & TCFLAGS_CHECKED_ELEM_PROPERTIES) == 0 {
        cache_multirange_element_properties(typentry);
    }
    ((*typentry).flags & TCFLAGS_HAVE_ELEM_EXTENDED_HASHING) != 0
}

unsafe fn cache_multirange_element_properties(typentry: *mut TypeCacheEntry) {
    /* load up range link if we didn't already */
    if (*typentry).rngtype.is_null() && (*typentry).typtype == TYPTYPE_MULTIRANGE as c_char {
        load_multirangetype_info(typentry);
    }

    if !(*typentry).rngtype.is_null() && !(*(*typentry).rngtype).rngelemtype.is_null() {
        let elementry: *mut TypeCacheEntry;

        /* might need to calculate subtype's hash function properties */
        elementry = lookup_type_cache(
            (*(*(*typentry).rngtype).rngelemtype).type_id,
            TYPECACHE_HASH_PROC | TYPECACHE_HASH_EXTENDED_PROC,
        );
        if OidIsValid((*elementry).hash_proc) {
            (*typentry).flags |= TCFLAGS_HAVE_ELEM_HASHING;
        }
        if OidIsValid((*elementry).hash_extended_proc) {
            (*typentry).flags |= TCFLAGS_HAVE_ELEM_EXTENDED_HASHING;
        }
    }
    (*typentry).flags |= TCFLAGS_CHECKED_ELEM_PROPERTIES;
}

/*
 * Make sure that RecordCacheArray and RecordIdentifierArray are large enough
 * to store 'typmod'.
 */
unsafe fn ensure_record_cache_typmod_slot_exists(typmod: int32) {
    if RecordCacheArray.is_null() {
        RecordCacheArray =
            MemoryContextAllocZero(CacheMemoryContext, 64 * size_of::<RecordCacheArrayEntry>())
                as *mut RecordCacheArrayEntry;
        RecordCacheArrayLen = 64;
    }

    if typmod >= RecordCacheArrayLen {
        let newlen: int32 = pg_nextpower2_32(typmod.wrapping_add(1) as uint32) as int32;

        RecordCacheArray = repalloc0_array::<RecordCacheArrayEntry>(
            RecordCacheArray,
            RecordCacheArrayLen as Size,
            newlen as Size,
        );
        RecordCacheArrayLen = newlen;
    }
}

/*
 * lookup_rowtype_tupdesc_internal --- internal routine to lookup a rowtype
 *
 * Same API as lookup_rowtype_tupdesc_noerror, but the returned tupdesc
 * hasn't had its refcount bumped.
 */
unsafe fn lookup_rowtype_tupdesc_internal(type_id: Oid, typmod: int32, noError: bool) -> TupleDesc {
    pg_func!(lookup_rowtype_tupdesc_internal);
    if type_id != RECORDOID as Oid {
        /*
         * It's a named composite type, so use the regular typcache.
         */
        let typentry: *mut TypeCacheEntry;

        typentry = lookup_type_cache(type_id, TYPECACHE_TUPDESC);
        if (*typentry).tupDesc.is_null() && !noError {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("type %s is not composite", format_type_be(type_id))
            );
        }
        (*typentry).tupDesc
    } else {
        /*
         * It's a transient record type, so look in our record-type table.
         */
        if typmod >= 0 {
            /* It is already in our local cache? */
            if typmod < RecordCacheArrayLen
                && !(*RecordCacheArray.offset(typmod as isize))
                    .tupdesc
                    .is_null()
            {
                return (*RecordCacheArray.offset(typmod as isize)).tupdesc;
            }

            /* Are we attached to a shared record typmod registry? */
            if !(*CurrentSession).shared_typmod_registry.is_null() {
                let entry: *mut SharedTypmodTableEntry;

                /* Try to find it in the shared typmod index. */
                entry = dshash_find(
                    (*CurrentSession).shared_typmod_table,
                    (&raw const typmod) as *const c_void,
                    false,
                ) as *mut SharedTypmodTableEntry;
                if !entry.is_null() {
                    let tupdesc: TupleDesc;

                    tupdesc = dsa_get_address((*CurrentSession).area, (*entry).shared_tupdesc)
                        as TupleDesc;
                    Assert!(typmod == (*tupdesc).tdtypmod);

                    /* We may need to extend the local RecordCacheArray. */
                    ensure_record_cache_typmod_slot_exists(typmod);

                    /*
                     * Our local array can now point directly to the TupleDesc
                     * in shared memory, which is non-reference-counted.
                     */
                    (*RecordCacheArray.offset(typmod as isize)).tupdesc = tupdesc;
                    Assert!((*tupdesc).tdrefcount == -1);

                    /*
                     * We don't share tupdesc identifiers across processes, so
                     * assign one locally.
                     */
                    tupledesc_id_counter += 1;
                    (*RecordCacheArray.offset(typmod as isize)).id = tupledesc_id_counter;

                    dshash_release_lock(
                        (*CurrentSession).shared_typmod_table,
                        entry as *mut c_void,
                    );

                    return (*RecordCacheArray.offset(typmod as isize)).tupdesc;
                }
            }
        }

        if !noError {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("record type has not been registered")
            );
        }
        null_mut()
    }
}

/*
 * lookup_rowtype_tupdesc
 *
 * Given a typeid/typmod that should describe a known composite type,
 * return the tuple descriptor for the type.  Will ereport on failure.
 * (Use ereport because this is reachable with user-specified OIDs,
 * for example from record_in().)
 *
 * Note: on success, we increment the refcount of the returned TupleDesc,
 * and log the reference in CurrentResourceOwner.  Caller must call
 * ReleaseTupleDesc when done using the tupdesc.  (There are some
 * cases in which the returned tupdesc is not refcounted, in which
 * case PinTupleDesc/ReleaseTupleDesc are no-ops; but in these cases
 * the tupdesc is guaranteed to live till process exit.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lookup_rowtype_tupdesc(type_id: Oid, typmod: int32) -> TupleDesc {
    let tupDesc: TupleDesc;

    tupDesc = lookup_rowtype_tupdesc_internal(type_id, typmod, false);
    PinTupleDesc(tupDesc);
    tupDesc
}

/*
 * lookup_rowtype_tupdesc_noerror
 *
 * As above, but if the type is not a known composite type and noError
 * is true, returns NULL instead of ereport'ing.  (Note that if a bogus
 * type_id is passed, you'll get an ereport anyway.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lookup_rowtype_tupdesc_noerror(
    type_id: Oid,
    typmod: int32,
    noError: bool,
) -> TupleDesc {
    let tupDesc: TupleDesc;

    tupDesc = lookup_rowtype_tupdesc_internal(type_id, typmod, noError);
    if !tupDesc.is_null() {
        PinTupleDesc(tupDesc);
    }
    tupDesc
}

/*
 * lookup_rowtype_tupdesc_copy
 *
 * Like lookup_rowtype_tupdesc(), but the returned TupleDesc has been
 * copied into the CurrentMemoryContext and is not reference-counted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lookup_rowtype_tupdesc_copy(type_id: Oid, typmod: int32) -> TupleDesc {
    let tmp: TupleDesc;

    tmp = lookup_rowtype_tupdesc_internal(type_id, typmod, false);
    CreateTupleDescCopyConstr(tmp)
}

/*
 * lookup_rowtype_tupdesc_domain
 *
 * Same as lookup_rowtype_tupdesc_noerror(), except that the type can also be
 * a domain over a named composite type; so this is effectively equivalent to
 * lookup_rowtype_tupdesc_noerror(getBaseType(type_id), typmod, noError)
 * except for being a tad faster.
 *
 * Note: the reason we don't fold the look-through-domain behavior into plain
 * lookup_rowtype_tupdesc() is that we want callers to know they might be
 * dealing with a domain.  Otherwise they might construct a tuple that should
 * be of the domain type, but not apply domain constraints.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lookup_rowtype_tupdesc_domain(
    type_id: Oid,
    typmod: int32,
    noError: bool,
) -> TupleDesc {
    pg_func!(lookup_rowtype_tupdesc_domain);
    let tupDesc: TupleDesc;

    if type_id != RECORDOID as Oid {
        /*
         * Check for domain or named composite type.  We might as well load
         * whichever data is needed.
         */
        let typentry: *mut TypeCacheEntry;

        typentry = lookup_type_cache(type_id, TYPECACHE_TUPDESC | TYPECACHE_DOMAIN_BASE_INFO);
        if (*typentry).typtype == TYPTYPE_DOMAIN as c_char {
            return lookup_rowtype_tupdesc_noerror(
                (*typentry).domainBaseType,
                (*typentry).domainBaseTypmod,
                noError,
            );
        }
        if (*typentry).tupDesc.is_null() && !noError {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("type %s is not composite", format_type_be(type_id))
            );
        }
        tupDesc = (*typentry).tupDesc;
    } else {
        tupDesc = lookup_rowtype_tupdesc_internal(type_id, typmod, noError);
    }
    if !tupDesc.is_null() {
        PinTupleDesc(tupDesc);
    }
    tupDesc
}

/*
 * Hash function for the hash table of RecordCacheEntry.
 *
 * (Static in the C; given to dynahash as a function pointer.)
 */
#[allow(unused_variables)] /* size is unused, as in the C */
unsafe extern "C" fn record_type_typmod_hash(data: *const c_void, size: Size) -> uint32 {
    let entry: *const RecordCacheEntry = data as *const RecordCacheEntry;

    hashRowType((*entry).tupdesc)
}

/*
 * Match function for the hash table of RecordCacheEntry.
 */
#[allow(unused_variables)] /* size is unused, as in the C */
unsafe extern "C" fn record_type_typmod_compare(
    a: *const c_void,
    b: *const c_void,
    size: Size,
) -> c_int {
    let left: *const RecordCacheEntry = a as *const RecordCacheEntry;
    let right: *const RecordCacheEntry = b as *const RecordCacheEntry;

    if equalRowTypes((*left).tupdesc, (*right).tupdesc) {
        0
    } else {
        1
    }
}

/*
 * assign_record_type_typmod
 *
 * Given a tuple descriptor for a RECORD type, find or create a cache entry
 * for the type, and set the tupdesc's tdtypmod field to a value that will
 * identify this cache entry to lookup_rowtype_tupdesc.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_record_type_typmod(tupDesc: TupleDesc) {
    let mut recentry: *mut RecordCacheEntry;
    let mut entDesc: TupleDesc;
    let mut found: bool = false;
    let oldcxt: MemoryContext;

    Assert!((*tupDesc).tdtypeid == RECORDOID as Oid);

    if RecordCacheHash.is_null() {
        /* First time through: initialize the hash table */
        let mut ctl = MaybeUninit::<HASHCTL>::uninit();

        (*ctl.as_mut_ptr()).keysize = size_of::<TupleDesc>(); /* just the pointer */
        (*ctl.as_mut_ptr()).entrysize = size_of::<RecordCacheEntry>();
        (*ctl.as_mut_ptr()).hash = Some(record_type_typmod_hash);
        (*ctl.as_mut_ptr()).match_ = Some(record_type_typmod_compare);
        RecordCacheHash = hash_create(
            c"Record information cache".as_ptr(),
            64,
            ctl.as_ptr(),
            HASH_ELEM | HASH_FUNCTION | HASH_COMPARE,
        );

        /* Also make sure CacheMemoryContext exists */
        if CacheMemoryContext.is_null() {
            CreateCacheMemoryContext();
        }
    }

    /*
     * Find a hashtable entry for this tuple descriptor. We don't use
     * HASH_ENTER yet, because if it's missing, we need to make sure that all
     * the allocations succeed before we create the new entry.
     */
    recentry = hash_search(
        RecordCacheHash,
        (&raw const tupDesc) as *const c_void,
        HASH_FIND,
        &raw mut found,
    ) as *mut RecordCacheEntry;
    if found && !(*recentry).tupdesc.is_null() {
        (*tupDesc).tdtypmod = (*(*recentry).tupdesc).tdtypmod;
        return;
    }

    /* Not present, so need to manufacture an entry */
    oldcxt = MemoryContextSwitchTo(CacheMemoryContext);

    /* Look in the SharedRecordTypmodRegistry, if attached */
    entDesc = find_or_make_matching_shared_tupledesc(tupDesc);
    if entDesc.is_null() {
        /*
         * Make sure we have room before we CreateTupleDescCopy() or advance
         * NextRecordTypmod.
         */
        ensure_record_cache_typmod_slot_exists(NextRecordTypmod);

        /* Reference-counted local cache only. */
        entDesc = CreateTupleDescCopy(tupDesc);
        (*entDesc).tdrefcount = 1;
        (*entDesc).tdtypmod = NextRecordTypmod;
        NextRecordTypmod += 1;
    } else {
        ensure_record_cache_typmod_slot_exists((*entDesc).tdtypmod);
    }

    (*RecordCacheArray.offset((*entDesc).tdtypmod as isize)).tupdesc = entDesc;

    /* Assign a unique tupdesc identifier, too. */
    tupledesc_id_counter += 1;
    (*RecordCacheArray.offset((*entDesc).tdtypmod as isize)).id = tupledesc_id_counter;

    /* Fully initialized; create the hash table entry */
    recentry = hash_search(
        RecordCacheHash,
        (&raw const tupDesc) as *const c_void,
        HASH_ENTER,
        null_mut(),
    ) as *mut RecordCacheEntry;
    (*recentry).tupdesc = entDesc;

    /* Update the caller's tuple descriptor. */
    (*tupDesc).tdtypmod = (*entDesc).tdtypmod;

    MemoryContextSwitchTo(oldcxt);
}

/*
 * assign_record_type_identifier
 *
 * Get an identifier, which will be unique over the lifespan of this backend
 * process, for the current tuple descriptor of the specified composite type.
 * For named composite types, the value is guaranteed to change if the type's
 * definition does.  For registered RECORD types, the value will not change
 * once assigned, since the registered type won't either.  If an anonymous
 * RECORD type is specified, we return a new identifier on each call.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_record_type_identifier(type_id: Oid, typmod: int32) -> uint64 {
    pg_func!(assign_record_type_identifier);
    if type_id != RECORDOID as Oid {
        /*
         * It's a named composite type, so use the regular typcache.
         */
        let typentry: *mut TypeCacheEntry;

        typentry = lookup_type_cache(type_id, TYPECACHE_TUPDESC);
        if (*typentry).tupDesc.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("type %s is not composite", format_type_be(type_id))
            );
        }
        Assert!((*typentry).tupDesc_identifier != 0);
        (*typentry).tupDesc_identifier
    } else {
        /*
         * It's a transient record type, so look in our record-type table.
         */
        if typmod >= 0
            && typmod < RecordCacheArrayLen
            && !(*RecordCacheArray.offset(typmod as isize))
                .tupdesc
                .is_null()
        {
            Assert!((*RecordCacheArray.offset(typmod as isize)).id != 0);
            return (*RecordCacheArray.offset(typmod as isize)).id;
        }

        /* For anonymous or unrecognized record type, generate a new ID */
        tupledesc_id_counter += 1;
        tupledesc_id_counter
    }
}

/*
 * Return the amount of shmem required to hold a SharedRecordTypmodRegistry.
 * This exists only to avoid exposing private innards of
 * SharedRecordTypmodRegistry in a header.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SharedRecordTypmodRegistryEstimate() -> usize {
    size_of::<SharedRecordTypmodRegistry>()
}

/*
 * Initialize 'registry' in a pre-existing shared memory region, which must be
 * maximally aligned and have space for SharedRecordTypmodRegistryEstimate()
 * bytes.
 *
 * 'area' will be used to allocate shared memory space as required for the
 * typemod registration.  The current process, expected to be a leader process
 * in a parallel query, will be attached automatically and its current record
 * types will be loaded into *registry.  While attached, all calls to
 * assign_record_type_typmod will use the shared registry.  Worker backends
 * will need to attach explicitly.
 *
 * Note that this function takes 'area' and 'segment' as arguments rather than
 * accessing them via CurrentSession, because they aren't installed there
 * until after this function runs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SharedRecordTypmodRegistryInit(
    registry: *mut pg_sys::SharedRecordTypmodRegistry,
    segment: *mut dsm_segment,
    area: *mut dsa_area,
) {
    pg_func!(SharedRecordTypmodRegistryInit);
    let registry: *mut SharedRecordTypmodRegistry = registry as *mut SharedRecordTypmodRegistry;
    let old_context: MemoryContext;
    let record_table: *mut dshash_table;
    let typmod_table: *mut dshash_table;
    let mut typmod: int32;

    Assert!(!IsParallelWorker());

    /* We can't already be attached to a shared registry. */
    Assert!((*CurrentSession).shared_typmod_registry.is_null());
    Assert!((*CurrentSession).shared_record_table.is_null());
    Assert!((*CurrentSession).shared_typmod_table.is_null());

    old_context = MemoryContextSwitchTo(TopMemoryContext);

    /* Create the hash table of tuple descriptors indexed by themselves. */
    record_table = dshash_create(
        area,
        &raw const srtr_record_table_params,
        area as *mut c_void,
    );

    /* Create the hash table of tuple descriptors indexed by typmod. */
    typmod_table = dshash_create(area, &raw const srtr_typmod_table_params, null_mut());

    MemoryContextSwitchTo(old_context);

    /* Initialize the SharedRecordTypmodRegistry. */
    (*registry).record_table_handle = dshash_get_hash_table_handle(record_table);
    (*registry).typmod_table_handle = dshash_get_hash_table_handle(typmod_table);
    pg_atomic_init_u32(&raw mut (*registry).next_typmod, NextRecordTypmod as uint32);

    /*
     * Copy all entries from this backend's private registry into the shared
     * registry.
     */
    typmod = 0;
    while typmod < NextRecordTypmod {
        let typmod_table_entry: *mut SharedTypmodTableEntry;
        let record_table_entry: *mut SharedRecordTableEntry;
        /* uninitialized in the C */
        let mut record_table_key: SharedRecordTableKey = zeroed();
        let shared_dp: dsa_pointer;
        let tupdesc: TupleDesc;
        let mut found: bool = false;

        tupdesc = (*RecordCacheArray.offset(typmod as isize)).tupdesc;
        if tupdesc.is_null() {
            typmod += 1;
            continue;
        }

        /* Copy the TupleDesc into shared memory. */
        shared_dp = share_tupledesc(area, tupdesc, typmod as uint32);

        /* Insert into the typmod table. */
        typmod_table_entry = dshash_find_or_insert(
            typmod_table,
            (&raw const (*tupdesc).tdtypmod) as *const c_void,
            &raw mut found,
        ) as *mut SharedTypmodTableEntry;
        if found {
            elog!(ERROR, "cannot create duplicate shared record typmod");
        }
        (*typmod_table_entry).typmod = (*tupdesc).tdtypmod as uint32;
        (*typmod_table_entry).shared_tupdesc = shared_dp;
        dshash_release_lock(typmod_table, typmod_table_entry as *mut c_void);

        /* Insert into the record table. */
        record_table_key.shared = false;
        record_table_key.u.local_tupdesc = tupdesc;
        record_table_entry = dshash_find_or_insert(
            record_table,
            (&raw const record_table_key) as *const c_void,
            &raw mut found,
        ) as *mut SharedRecordTableEntry;
        if !found {
            (*record_table_entry).key.shared = true;
            (*record_table_entry).key.u.shared_tupdesc = shared_dp;
        }
        dshash_release_lock(record_table, record_table_entry as *mut c_void);

        typmod += 1;
    }

    /*
     * Set up the global state that will tell assign_record_type_typmod and
     * lookup_rowtype_tupdesc_internal about the shared registry.
     */
    (*CurrentSession).shared_record_table = record_table;
    (*CurrentSession).shared_typmod_table = typmod_table;
    (*CurrentSession).shared_typmod_registry = registry as *mut pg_sys::SharedRecordTypmodRegistry;

    /*
     * We install a detach hook in the leader, but only to handle cleanup on
     * failure during GetSessionDsmHandle().  Once GetSessionDsmHandle() pins
     * the memory, the leader process will use a shared registry until it
     * exits.
     */
    on_dsm_detach(
        segment,
        Some(shared_record_typmod_registry_detach),
        0 as Datum,
    );
}

/*
 * Attach to 'registry', which must have been initialized already by another
 * backend.  Future calls to assign_record_type_typmod and
 * lookup_rowtype_tupdesc_internal will use the shared registry until the
 * current session is detached.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SharedRecordTypmodRegistryAttach(
    registry: *mut pg_sys::SharedRecordTypmodRegistry,
) {
    let registry: *mut SharedRecordTypmodRegistry = registry as *mut SharedRecordTypmodRegistry;
    let old_context: MemoryContext;
    let record_table: *mut dshash_table;
    let typmod_table: *mut dshash_table;

    Assert!(IsParallelWorker());

    /* We can't already be attached to a shared registry. */
    Assert!(!CurrentSession.is_null());
    Assert!(!(*CurrentSession).segment.is_null());
    Assert!(!(*CurrentSession).area.is_null());
    Assert!((*CurrentSession).shared_typmod_registry.is_null());
    Assert!((*CurrentSession).shared_record_table.is_null());
    Assert!((*CurrentSession).shared_typmod_table.is_null());

    /*
     * We can't already have typmods in our local cache, because they'd clash
     * with those imported by SharedRecordTypmodRegistryInit.  This should be
     * a freshly started parallel worker.  If we ever support worker
     * recycling, a worker would need to zap its local cache in between
     * servicing different queries, in order to be able to call this and
     * synchronize typmods with a new leader; but that's problematic because
     * we can't be very sure that record-typmod-related state hasn't escaped
     * to anywhere else in the process.
     */
    Assert!(NextRecordTypmod == 0);

    old_context = MemoryContextSwitchTo(TopMemoryContext);

    /* Attach to the two hash tables. */
    record_table = dshash_attach(
        (*CurrentSession).area,
        &raw const srtr_record_table_params,
        (*registry).record_table_handle,
        (*CurrentSession).area as *mut c_void,
    );
    typmod_table = dshash_attach(
        (*CurrentSession).area,
        &raw const srtr_typmod_table_params,
        (*registry).typmod_table_handle,
        null_mut(),
    );

    MemoryContextSwitchTo(old_context);

    /*
     * Set up detach hook to run at worker exit.  Currently this is the same
     * as the leader's detach hook, but in future they might need to be
     * different.
     */
    on_dsm_detach(
        (*CurrentSession).segment,
        Some(shared_record_typmod_registry_detach),
        PointerGetDatum(registry),
    );

    /*
     * Set up the session state that will tell assign_record_type_typmod and
     * lookup_rowtype_tupdesc_internal about the shared registry.
     */
    (*CurrentSession).shared_typmod_registry = registry as *mut pg_sys::SharedRecordTypmodRegistry;
    (*CurrentSession).shared_record_table = record_table;
    (*CurrentSession).shared_typmod_table = typmod_table;
}

/*
 * InvalidateCompositeTypeCacheEntry
 *		Invalidate particular TypeCacheEntry on Relcache inval callback
 *
 * Delete the cached tuple descriptor (if any) for the given composite
 * type, and reset whatever info we have cached about the composite type's
 * comparability.
 */
unsafe fn InvalidateCompositeTypeCacheEntry(typentry: *mut TypeCacheEntry) {
    Assert!((*typentry).typtype == TYPTYPE_COMPOSITE as c_char && OidIsValid((*typentry).typrelid));

    /* Delete tupdesc if we have it */
    if !(*typentry).tupDesc.is_null() {
        /*
         * Release our refcount and free the tupdesc if none remain. We can't
         * use DecrTupleDescRefCount here because this reference is not logged
         * by the current resource owner.
         */
        Assert!((*(*typentry).tupDesc).tdrefcount > 0);
        (*(*typentry).tupDesc).tdrefcount -= 1;
        if (*(*typentry).tupDesc).tdrefcount == 0 {
            FreeTupleDesc((*typentry).tupDesc);
        }
        (*typentry).tupDesc = null_mut();

        /*
         * Also clear tupDesc_identifier, so that anyone watching it will
         * realize that the tupdesc has changed.
         */
        (*typentry).tupDesc_identifier = 0;
    }

    /* Reset equality/comparison/hashing validity information */
    (*typentry).flags &= !TCFLAGS_OPERATOR_FLAGS;

    /*
     * Do not delete from RelIdToTypeIdCacheHash here! We can't be certain
     * that the relation OID -> type OID mapping stored there is still valid
     * until the next time we look up the pg_type row, but if it is still
     * valid and if there is a call to lookup_type_cache() on the call stack
     * for this same type OID, then removing the hash table entry here would
     * lead to that call returning without a RelIdToTypeIdCacheHash entry in
     * place. That, in turn, could lead to a future invalidation event on the
     * relevant relation OID being ignored.
     *
     * But what about the reverse scenario, where the relation OID -> type OID
     * mapping stored in RelIdToTypeIdCacheHash is no longer valid? That can
     * happen if the type OID is reused, or if a manual update to pg_type is
     * performed. The leftover hash table entry isn't a problem, because we'll
     * just ignore it, but you might fear that failing to immediately create a
     * replacement mapping for the new relation OID could lead to missing an
     * invalidation message in some other scenario. For that to happen, we've
     * got to be processing invalidation messages here from the middle of a
     * lookup_type_cache() call for the same OID that is being invalidated;
     * otherwise, the next call to lookup_type_cache() will establish the
     * proper mapping before returning the TypeCacheEntry.
     *
     * In the first scenario, where a pg_type OID is reused, the old type has
     * to be dropped before a new one can be created, and so invalidation
     * processing for the old type will have to complete prior to the first
     * lookup of the new type. In the second scenario, things will also be
     * fine as long as the manual catalog updates are happening at the top
     * level. If the user somehow manages to put a catalog update someplace
     * where it executes in the middle of a lookup_type_cache() call, they
     * might miss an invalidation, but it's unclear that this is even
     * possible, and the superuser has easier ways to break the system.
     */
}

/*
 * TypeCacheRelCallback
 *		Relcache inval callback function
 *
 * Delete the cached tuple descriptor (if any) for the given rel's composite
 * type, or for all composite types if relid == InvalidOid.  Also reset
 * whatever info we have cached about the composite type's comparability.
 *
 * This is called when a relcache invalidation event occurs for the given
 * relid.  We can't use syscache to find a type corresponding to the given
 * relation because the code can be called outside of transaction. Thus, we
 * use the RelIdToTypeIdCacheHash map to locate appropriate typcache entry.
 *
 * (Static in the C; registered as a RelcacheCallbackFunction.)
 */
#[allow(unused_variables)] /* arg is unused, as in the C */
unsafe extern "C" fn TypeCacheRelCallback(arg: Datum, relid: Oid) {
    let mut typentry: *mut TypeCacheEntry;

    /*
     * RelIdToTypeIdCacheHash and TypeCacheHash should exist, otherwise this
     * callback wouldn't be registered
     */
    if OidIsValid(relid) {
        let relentry: *mut RelIdToTypeIdCacheEntry;

        /*
         * If this relation OID is for a composite type,
         * RelIdToTypeIdCacheHash will give us the type OID whose
         * TypeCacheEntry must be invalidated.
         */
        relentry = hash_search(
            RelIdToTypeIdCacheHash,
            (&raw const relid) as *const c_void,
            HASH_FIND,
            null_mut(),
        ) as *mut RelIdToTypeIdCacheEntry;

        if !relentry.is_null() {
            typentry = hash_search(
                TypeCacheHash,
                (&raw const (*relentry).composite_typid) as *const c_void,
                HASH_FIND,
                null_mut(),
            ) as *mut TypeCacheEntry;

            /*
             * If the RelIdToTypeIdCacheHash entry isn't stale, invalidate the
             * corresponding type. Don't try to clean up stale entries here;
             * see comments in InvalidateCompositeTypeCacheEntry.
             */
            if !typentry.is_null()
                && (*typentry).typtype == TYPTYPE_COMPOSITE as c_char
                && (*typentry).typrelid == relid
            {
                InvalidateCompositeTypeCacheEntry(typentry);
            }
        }

        /*
         * Visit all the domain types sequentially.  Typically, this shouldn't
         * affect performance since domain types are less tended to bloat.
         * Domain types are created manually, unlike composite types which are
         * automatically created for every temporary table.
         */
        typentry = firstDomainTypeEntry;
        while !typentry.is_null() {
            /*
             * If it's domain over composite, reset flags.  (We don't bother
             * trying to determine whether the specific base type needs a
             * reset.)  Note that if we haven't determined whether the base
             * type is composite, we don't need to reset anything.
             */
            if ((*typentry).flags & TCFLAGS_DOMAIN_BASE_IS_COMPOSITE) != 0 {
                (*typentry).flags &= !TCFLAGS_OPERATOR_FLAGS;
            }
            typentry = (*typentry).nextDomain;
        }
    } else {
        let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();

        /*
         * Relid is invalid. By convention, we need to reset all composite
         * types in cache. Also, we should reset flags for domain types, and
         * we loop over all entries in hash, so, do it in a single scan.
         */
        hash_seq_init(status.as_mut_ptr(), TypeCacheHash);
        loop {
            typentry = hash_seq_search(status.as_mut_ptr()) as *mut TypeCacheEntry;
            if typentry.is_null() {
                break;
            }
            if (*typentry).typtype == TYPTYPE_COMPOSITE as c_char {
                InvalidateCompositeTypeCacheEntry(typentry);
            } else if (*typentry).typtype == TYPTYPE_DOMAIN as c_char {
                /*
                 * If it's domain over composite, reset flags.  (We don't
                 * bother trying to determine whether the specific base type
                 * needs a reset.)  Note that if we haven't determined whether
                 * the base type is composite, we don't need to reset
                 * anything.
                 */
                if ((*typentry).flags & TCFLAGS_DOMAIN_BASE_IS_COMPOSITE) != 0 {
                    (*typentry).flags &= !TCFLAGS_OPERATOR_FLAGS;
                }
            }
        }
    }
}

/*
 * TypeCacheTypCallback
 *		Syscache inval callback function
 *
 * This is called when a syscache invalidation event occurs for any
 * pg_type row.  If we have information cached about that type, mark
 * it as needing to be reloaded.
 *
 * (Static in the C; registered as a SyscacheCallbackFunction.)
 */
#[allow(unused_variables)] /* arg and cacheid are unused, as in the C */
unsafe extern "C" fn TypeCacheTypCallback(
    arg: Datum,
    cacheid: SysCacheIdentifier,
    hashvalue: uint32,
) {
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut typentry: *mut TypeCacheEntry;

    /* TypeCacheHash must exist, else this callback wouldn't be registered */

    /*
     * By convention, zero hash value is passed to the callback as a sign that
     * it's time to invalidate the whole cache. See sinval.c, inval.c and
     * InvalidateSystemCachesExtended().
     */
    if hashvalue == 0 {
        hash_seq_init(status.as_mut_ptr(), TypeCacheHash);
    } else {
        hash_seq_init_with_hash_value(status.as_mut_ptr(), TypeCacheHash, hashvalue);
    }

    loop {
        typentry = hash_seq_search(status.as_mut_ptr()) as *mut TypeCacheEntry;
        if typentry.is_null() {
            break;
        }
        Assert!(hashvalue == 0 || (*typentry).type_id_hash == hashvalue);

        /*
         * Mark the data obtained directly from pg_type as invalid.  Also, if
         * it's a domain, typnotnull might've changed, so we'll need to
         * recalculate its constraints.
         */
        (*typentry).flags &= !(TCFLAGS_HAVE_PG_TYPE_DATA | TCFLAGS_CHECKED_DOMAIN_CONSTRAINTS);
    }
}

/*
 * TypeCacheOpcCallback
 *		Syscache inval callback function
 *
 * This is called when a syscache invalidation event occurs for any pg_opclass
 * row.  In principle we could probably just invalidate data dependent on the
 * particular opclass, but since updates on pg_opclass are rare in production
 * it doesn't seem worth a lot of complication: we just mark all cached data
 * invalid.
 *
 * Note that we don't bother watching for updates on pg_amop or pg_amproc.
 * This should be safe because ALTER OPERATOR FAMILY ADD/DROP OPERATOR/FUNCTION
 * is not allowed to be used to add/drop the primary operators and functions
 * of an opclass, only cross-type members of a family; and the latter sorts
 * of members are not going to get cached here.
 *
 * (Static in the C; registered as a SyscacheCallbackFunction.)
 */
#[allow(unused_variables)] /* arg, cacheid and hashvalue are unused, as in the C */
unsafe extern "C" fn TypeCacheOpcCallback(
    arg: Datum,
    cacheid: SysCacheIdentifier,
    hashvalue: uint32,
) {
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut typentry: *mut TypeCacheEntry;

    /* TypeCacheHash must exist, else this callback wouldn't be registered */
    hash_seq_init(status.as_mut_ptr(), TypeCacheHash);
    loop {
        typentry = hash_seq_search(status.as_mut_ptr()) as *mut TypeCacheEntry;
        if typentry.is_null() {
            break;
        }
        /* Reset equality/comparison/hashing validity information */
        (*typentry).flags &= !TCFLAGS_OPERATOR_FLAGS;
    }
}

/*
 * TypeCacheConstrCallback
 *		Syscache inval callback function
 *
 * This is called when a syscache invalidation event occurs for any
 * pg_constraint row.  We flush information about domain constraints
 * when this happens.
 *
 * It's slightly annoying that we can't tell whether the inval event was for
 * a domain constraint record or not; there's usually more update traffic
 * for table constraints than domain constraints, so we'll do a lot of
 * useless flushes.  Still, this is better than the old no-caching-at-all
 * approach to domain constraints.
 *
 * (Static in the C; registered as a SyscacheCallbackFunction.)
 */
#[allow(unused_variables)] /* arg, cacheid and hashvalue are unused, as in the C */
unsafe extern "C" fn TypeCacheConstrCallback(
    arg: Datum,
    cacheid: SysCacheIdentifier,
    hashvalue: uint32,
) {
    let mut typentry: *mut TypeCacheEntry;

    /*
     * Because this is called very frequently, and typically very few of the
     * typcache entries are for domains, we don't use hash_seq_search here.
     * Instead we thread all the domain-type entries together so that we can
     * visit them cheaply.
     */
    typentry = firstDomainTypeEntry;
    while !typentry.is_null() {
        /* Reset domain constraint validity information */
        (*typentry).flags &= !TCFLAGS_CHECKED_DOMAIN_CONSTRAINTS;
        typentry = (*typentry).nextDomain;
    }
}

/*
 * Check if given OID is part of the subset that's sortable by comparisons
 */
#[inline]
unsafe fn enum_known_sorted(enumdata: *mut TypeCacheEnumData, arg: Oid) -> bool {
    let offset: Oid;

    if arg < (*enumdata).bitmap_base {
        return false;
    }
    offset = arg.wrapping_sub((*enumdata).bitmap_base);
    if offset > INT_MAX as Oid {
        return false;
    }
    bms_is_member(offset as c_int, (*enumdata).sorted_values)
}

/*
 * compare_values_of_enum
 *		Compare two members of an enum type.
 *		Return <0, 0, or >0 according as arg1 <, =, or > arg2.
 *
 * Note: currently, the enumData cache is refreshed only if we are asked
 * to compare an enum value that is not already in the cache.  This is okay
 * because there is no support for re-ordering existing values, so comparisons
 * of previously cached values will return the right answer even if other
 * values have been added since we last loaded the cache.
 *
 * Note: the enum logic has a special-case rule about even-numbered versus
 * odd-numbered OIDs, but we take no account of that rule here; this
 * routine shouldn't even get called when that rule applies.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compare_values_of_enum(
    tcache: *mut TypeCacheEntry,
    arg1: Oid,
    arg2: Oid,
) -> c_int {
    pg_func!(compare_values_of_enum);
    let mut enumdata: *mut TypeCacheEnumData;
    let mut item1: *mut EnumItem;
    let mut item2: *mut EnumItem;

    /*
     * Equal OIDs are certainly equal --- this case was probably handled by
     * our caller, but we may as well check.
     */
    if arg1 == arg2 {
        return 0;
    }

    /* Load up the cache if first time through */
    if (*tcache).enumData.is_null() {
        load_enum_cache_data(tcache);
    }
    enumdata = (*tcache).enumData as *mut TypeCacheEnumData;

    /*
     * If both OIDs are known-sorted, we can just compare them directly.
     */
    if enum_known_sorted(enumdata, arg1) && enum_known_sorted(enumdata, arg2) {
        if arg1 < arg2 {
            return -1;
        } else {
            return 1;
        }
    }

    /*
     * Slow path: we have to identify their actual sort-order positions.
     */
    item1 = find_enumitem(enumdata, arg1);
    item2 = find_enumitem(enumdata, arg2);

    if item1.is_null() || item2.is_null() {
        /*
         * We couldn't find one or both values.  That means the enum has
         * changed under us, so re-initialize the cache and try again. We
         * don't bother retrying the known-sorted case in this path.
         */
        load_enum_cache_data(tcache);
        enumdata = (*tcache).enumData as *mut TypeCacheEnumData;

        item1 = find_enumitem(enumdata, arg1);
        item2 = find_enumitem(enumdata, arg2);

        /*
         * If we still can't find the values, complain: we must have corrupt
         * data.
         */
        if item1.is_null() {
            elog!(
                ERROR,
                "enum value %u not found in cache for enum %s",
                arg1,
                format_type_be((*tcache).type_id)
            );
        }
        if item2.is_null() {
            elog!(
                ERROR,
                "enum value %u not found in cache for enum %s",
                arg2,
                format_type_be((*tcache).type_id)
            );
        }
    }

    if (*item1).sort_order < (*item2).sort_order {
        -1
    } else if (*item1).sort_order > (*item2).sort_order {
        1
    } else {
        0
    }
}

/*
 * Load (or re-load) the enumData member of the typcache entry.
 */
unsafe fn load_enum_cache_data(tcache: *mut TypeCacheEntry) {
    pg_func!(load_enum_cache_data);
    let enumdata: *mut TypeCacheEnumData;
    let enum_rel: Relation;
    let enum_scan: SysScanDesc;
    let mut enum_tuple: HeapTuple;
    let mut skey = MaybeUninit::<ScanKeyData>::uninit();
    let mut items: *mut EnumItem;
    let mut numitems: c_int;
    let mut maxitems: c_int;
    let mut bitmap_base: Oid;
    let mut bitmap: *mut Bitmapset;
    let oldcxt: MemoryContext;
    let mut bm_size: c_int;
    let mut start_pos: c_int;

    /* Check that this is actually an enum */
    if (*tcache).typtype != TYPTYPE_ENUM as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("%s is not an enum", format_type_be((*tcache).type_id))
        );
    }

    /*
     * Read all the information for members of the enum type.  We collect the
     * info in working memory in the caller's context, and then transfer it to
     * permanent memory in CacheMemoryContext.  This minimizes the risk of
     * leaking memory from CacheMemoryContext in the event of an error partway
     * through.
     */
    maxitems = 64;
    items = palloc_array::<EnumItem>(maxitems as Size);
    numitems = 0;

    /* Scan pg_enum for the members of the target enum type. */
    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_enum_enumtypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*tcache).type_id),
    );

    enum_rel = table_open(EnumRelationId as Oid, AccessShareLock);
    enum_scan = systable_beginscan(
        enum_rel,
        EnumTypIdLabelIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );

    loop {
        enum_tuple = systable_getnext(enum_scan);
        if !HeapTupleIsValid(enum_tuple) {
            break;
        }
        let en: Form_pg_enum = GETSTRUCT(enum_tuple) as Form_pg_enum;

        if numitems >= maxitems {
            maxitems = maxitems.wrapping_mul(2);
            items = repalloc(
                items as *mut c_void,
                size_of::<EnumItem>().wrapping_mul(maxitems as Size),
            ) as *mut EnumItem;
        }
        (*items.offset(numitems as isize)).enum_oid = (*en).oid;
        (*items.offset(numitems as isize)).sort_order = (*en).enumsortorder;
        numitems += 1;
    }

    systable_endscan(enum_scan);
    table_close(enum_rel, AccessShareLock);

    /* Sort the items into OID order */
    qsort(
        items,
        numitems as usize,
        size_of::<EnumItem>(),
        enum_oid_cmp,
    );

    /*
     * Here, we create a bitmap listing a subset of the enum's OIDs that are
     * known to be in order and can thus be compared with just OID comparison.
     *
     * The point of this is that the enum's initial OIDs were certainly in
     * order, so there is some subset that can be compared via OID comparison;
     * and we'd rather not do binary searches unnecessarily.
     *
     * This is somewhat heuristic, and might identify a subset of OIDs that
     * isn't exactly what the type started with.  That's okay as long as the
     * subset is correctly sorted.
     */
    bitmap_base = InvalidOid;
    bitmap = null_mut();
    bm_size = 1; /* only save sets of at least 2 OIDs */

    start_pos = 0;
    while start_pos < numitems - 1 {
        /*
         * Identify longest sorted subsequence starting at start_pos
         */
        let mut this_bitmap: *mut Bitmapset = bms_make_singleton(0);
        let mut this_bm_size: c_int = 1;
        let start_oid: Oid = (*items.offset(start_pos as isize)).enum_oid;
        let mut prev_order: float4 = (*items.offset(start_pos as isize)).sort_order;
        let mut i: c_int;

        i = start_pos + 1;
        while i < numitems {
            let offset: Oid;

            offset = (*items.offset(i as isize)).enum_oid.wrapping_sub(start_oid);
            /* quit if bitmap would be too large; cutoff is arbitrary */
            if offset >= 8192 {
                break;
            }
            /* include the item if it's in-order */
            if (*items.offset(i as isize)).sort_order > prev_order {
                prev_order = (*items.offset(i as isize)).sort_order;
                this_bitmap = bms_add_member(this_bitmap, offset as c_int);
                this_bm_size += 1;
            }
            i += 1;
        }

        /* Remember it if larger than previous best */
        if this_bm_size > bm_size {
            bms_free(bitmap);
            bitmap_base = start_oid;
            bitmap = this_bitmap;
            bm_size = this_bm_size;
        } else {
            bms_free(this_bitmap);
        }

        /*
         * Done if it's not possible to find a longer sequence in the rest of
         * the list.  In typical cases this will happen on the first
         * iteration, which is why we create the bitmaps on the fly instead of
         * doing a second pass over the list.
         */
        if bm_size >= (numitems - start_pos - 1) {
            break;
        }
        start_pos += 1;
    }

    /* OK, copy the data into CacheMemoryContext */
    oldcxt = MemoryContextSwitchTo(CacheMemoryContext);
    enumdata = palloc(
        offset_of!(TypeCacheEnumData, enum_values)
            .wrapping_add((numitems as Size).wrapping_mul(size_of::<EnumItem>())),
    ) as *mut TypeCacheEnumData;
    (*enumdata).bitmap_base = bitmap_base;
    (*enumdata).sorted_values = bms_copy(bitmap);
    (*enumdata).num_values = numitems;
    memcpy(
        (&raw mut (*enumdata).enum_values) as *mut c_void,
        items as *const c_void,
        (numitems as Size).wrapping_mul(size_of::<EnumItem>()),
    );
    MemoryContextSwitchTo(oldcxt);

    pfree(items as *mut c_void);
    bms_free(bitmap);

    /* And link the finished cache struct into the typcache */
    if !(*tcache).enumData.is_null() {
        pfree((*tcache).enumData as *mut c_void);
    }
    (*tcache).enumData = enumdata as *mut pg_sys::TypeCacheEnumData;
}

/*
 * Locate the EnumItem with the given OID, if present
 */
unsafe fn find_enumitem(enumdata: *mut TypeCacheEnumData, arg: Oid) -> *mut EnumItem {
    let mut srch = MaybeUninit::<EnumItem>::uninit();

    /* On some versions of Solaris, bsearch of zero items dumps core */
    if (*enumdata).num_values <= 0 {
        return null_mut();
    }

    (*srch.as_mut_ptr()).enum_oid = arg;
    bsearch(
        srch.as_ptr() as *const c_void,
        (&raw const (*enumdata).enum_values) as *const c_void,
        (*enumdata).num_values as usize,
        size_of::<EnumItem>(),
        Some(enum_oid_cmp),
    ) as *mut EnumItem
}

/*
 * qsort comparison function for OID-ordered EnumItems
 *
 * (Static in the C; passed to qsort and bsearch as a function pointer.)
 */
unsafe extern "C" fn enum_oid_cmp(left: *const c_void, right: *const c_void) -> c_int {
    let l: *const EnumItem = left as *const EnumItem;
    let r: *const EnumItem = right as *const EnumItem;

    pg_cmp_u32((*l).enum_oid, (*r).enum_oid)
}

/*
 * Copy 'tupdesc' into newly allocated shared memory in 'area', set its typmod
 * to the given value and return a dsa_pointer.
 */
unsafe fn share_tupledesc(area: *mut dsa_area, tupdesc: TupleDesc, typmod: uint32) -> dsa_pointer {
    let size: Size = TupleDescCopySize(tupdesc);
    let shared_dp: dsa_pointer;
    let shared: TupleDesc;

    shared_dp = dsa_allocate(area, size);
    shared = dsa_get_address(area, shared_dp) as TupleDesc;
    TupleDescCopySized(shared, size, tupdesc);
    (*shared).tdtypmod = typmod as int32;

    shared_dp
}

/*
 * If we are attached to a SharedRecordTypmodRegistry, use it to find or
 * create a shared TupleDesc that matches 'tupdesc'.  Otherwise return NULL.
 * Tuple descriptors returned by this function are not reference counted, and
 * will exist at least as long as the current backend remained attached to the
 * current session.
 */
unsafe fn find_or_make_matching_shared_tupledesc(tupdesc: TupleDesc) -> TupleDesc {
    pg_func!(find_or_make_matching_shared_tupledesc);
    let result: TupleDesc;
    /* uninitialized in the C */
    let mut key: SharedRecordTableKey = zeroed();
    let mut record_table_entry: *mut SharedRecordTableEntry;
    /*
     * Assigned in the PG_TRY body and read after it; zero-initialized
     * (RULES.md, section 7).
     */
    let mut typmod_table_entry: *mut SharedTypmodTableEntry = null_mut();
    let shared_dp: dsa_pointer;
    let mut found: bool = false;
    let typmod: uint32;

    /* If not even attached, nothing to do. */
    if (*CurrentSession).shared_typmod_registry.is_null() {
        return null_mut();
    }

    /* Try to find a matching tuple descriptor in the record table. */
    key.shared = false;
    key.u.local_tupdesc = tupdesc;
    record_table_entry = dshash_find(
        (*CurrentSession).shared_record_table,
        (&raw const key) as *const c_void,
        false,
    ) as *mut SharedRecordTableEntry;
    if !record_table_entry.is_null() {
        Assert!((*record_table_entry).key.shared);
        dshash_release_lock(
            (*CurrentSession).shared_record_table,
            record_table_entry as *mut c_void,
        );
        result = dsa_get_address(
            (*CurrentSession).area,
            (*record_table_entry).key.u.shared_tupdesc,
        ) as TupleDesc;
        Assert!((*result).tdrefcount == -1);

        return result;
    }

    /* Allocate a new typmod number.  This will be wasted if we error out. */
    typmod = pg_atomic_fetch_add_u32(
        &raw mut (*((*CurrentSession).shared_typmod_registry as *mut SharedRecordTypmodRegistry))
            .next_typmod,
        1,
    ) as c_int as uint32;

    /* Copy the TupleDesc into shared memory. */
    shared_dp = share_tupledesc((*CurrentSession).area, tupdesc, typmod);

    /*
     * Create an entry in the typmod table so that others will understand this
     * typmod number.
     */
    let mut pg_try = PG_TRY(|| {
        typmod_table_entry = dshash_find_or_insert(
            (*CurrentSession).shared_typmod_table,
            (&raw const typmod) as *const c_void,
            &raw mut found,
        ) as *mut SharedTypmodTableEntry;
        if found {
            elog!(ERROR, "cannot create duplicate shared record typmod");
        }
    });
    if PG_CATCH(&mut pg_try) {
        dsa_free((*CurrentSession).area, shared_dp);
        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);
    (*typmod_table_entry).typmod = typmod;
    (*typmod_table_entry).shared_tupdesc = shared_dp;

    /*
     * Finally create an entry in the record table so others with matching
     * tuple descriptors can reuse the typmod.
     *
     * Note that we're still holding the lock on typmod_table_entry.  Any code
     * that needs both locks must acquire them in this order.
     */
    record_table_entry = dshash_find_or_insert(
        (*CurrentSession).shared_record_table,
        (&raw const key) as *const c_void,
        &raw mut found,
    ) as *mut SharedRecordTableEntry;
    if found {
        /*
         * Someone concurrently inserted a matching tuple descriptor since the
         * first time we checked.  Use that one instead.
         */
        dshash_release_lock(
            (*CurrentSession).shared_record_table,
            record_table_entry as *mut c_void,
        );

        /*
         * In general, it's unsafe to delete a TupleDesc once it's referenced
         * from either hash table, because other backends might already be
         * accessing it.  However, since we haven't released the lock on
         * typmod_table_entry, no one can have seen it yet, and thus no one
         * can have a pointer to shared_dp.
         */
        dshash_delete_entry(
            (*CurrentSession).shared_typmod_table,
            typmod_table_entry as *mut c_void,
        );
        dsa_free((*CurrentSession).area, shared_dp);

        /* Return the one we found. */
        Assert!((*record_table_entry).key.shared);
        result = dsa_get_address(
            (*CurrentSession).area,
            (*record_table_entry).key.u.shared_tupdesc,
        ) as TupleDesc;
        Assert!((*result).tdrefcount == -1);

        return result;
    }

    /* Store it and return it. */
    (*record_table_entry).key.shared = true;
    (*record_table_entry).key.u.shared_tupdesc = shared_dp;
    dshash_release_lock(
        (*CurrentSession).shared_record_table,
        record_table_entry as *mut c_void,
    );
    dshash_release_lock(
        (*CurrentSession).shared_typmod_table,
        typmod_table_entry as *mut c_void,
    );
    result = dsa_get_address((*CurrentSession).area, shared_dp) as TupleDesc;
    Assert!((*result).tdrefcount == -1);

    result
}

/*
 * On-DSM-detach hook to forget about the current shared record typmod
 * infrastructure.  This is currently used by both leader and workers.
 *
 * (Static in the C; registered with on_dsm_detach as a function pointer.)
 */
#[allow(unused_variables)] /* segment and datum are unused, as in the C */
unsafe extern "C" fn shared_record_typmod_registry_detach(segment: *mut dsm_segment, datum: Datum) {
    /* Be cautious here: maybe we didn't finish initializing. */
    if !(*CurrentSession).shared_record_table.is_null() {
        dshash_detach((*CurrentSession).shared_record_table);
        (*CurrentSession).shared_record_table = null_mut();
    }
    if !(*CurrentSession).shared_typmod_table.is_null() {
        dshash_detach((*CurrentSession).shared_typmod_table);
        (*CurrentSession).shared_typmod_table = null_mut();
    }
    (*CurrentSession).shared_typmod_registry = null_mut();
}

/*
 * Insert RelIdToTypeIdCacheHash entry if needed.
 */
unsafe fn insert_rel_type_cache_if_needed(typentry: *mut TypeCacheEntry) {
    let relentry: *mut RelIdToTypeIdCacheEntry;
    let mut found: bool = false;

    /* Immediately quit for non-composite types */
    if (*typentry).typtype != TYPTYPE_COMPOSITE as c_char {
        return;
    }

    /* typrelid should be given for composite types */
    Assert!(OidIsValid((*typentry).typrelid));

    INJECTION_POINT(
        c"typecache-before-rel-type-cache-insert".as_ptr(),
        null_mut(),
    );

    relentry = hash_search(
        RelIdToTypeIdCacheHash,
        (&raw const (*typentry).typrelid) as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut RelIdToTypeIdCacheEntry;
    (*relentry).relid = (*typentry).typrelid;
    (*relentry).composite_typid = (*typentry).type_id;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_TypeCache() {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOSubXact_TypeCache() {}

/*-------------------------------------------------------------------------
 *
 * relfilenumbermap.rs
 *	  relfilenumber to oid mapping cache.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/cache/relfilenumbermap.rs
 *
 * Ported from relfilenumbermap.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(RelidByRelfilenumber(_, _));

/* Hash table for information about each relfilenumber <-> oid pair */
static mut RelfilenumberMapHash: *mut HTAB = null_mut();

/* built first time through in InitializeRelfilenumberMap */
static mut relfilenumber_skey: [ScanKeyData; 2] = unsafe { zeroed() };

#[repr(C)]
struct RelfilenumberMapKey {
    reltablespace: Oid,
    relfilenumber: RelFileNumber,
}

#[repr(C)]
struct RelfilenumberMapEntry {
    key: RelfilenumberMapKey, /* lookup key - must be first */
    relid: Oid,               /* pg_class.oid */
}

/* The C's layouts: sizeof and offsetof from the C compiler. */
const _: () = assert!(size_of::<RelfilenumberMapKey>() == 8);
const _: () = assert!(offset_of!(RelfilenumberMapKey, reltablespace) == 0);
const _: () = assert!(offset_of!(RelfilenumberMapKey, relfilenumber) == 4);
const _: () = assert!(size_of::<RelfilenumberMapEntry>() == 12);
const _: () = assert!(offset_of!(RelfilenumberMapEntry, key) == 0);
const _: () = assert!(offset_of!(RelfilenumberMapEntry, relid) == 8);

/*
 * RelfilenumberMapInvalidateCallback
 *		Flush mapping entries when pg_class is updated in a relevant fashion.
 *
 * A static function, but registered with CacheRegisterRelcacheCallback() as
 * a C function pointer, so it has the C ABI.
 */
#[allow(unused_variables)] /* arg is unused, as in the C */
unsafe extern "C" fn RelfilenumberMapInvalidateCallback(arg: Datum, relid: Oid) {
    pg_func!(RelfilenumberMapInvalidateCallback);
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut entry: *mut RelfilenumberMapEntry;

    /* callback only gets registered after creating the hash */
    Assert!(!RelfilenumberMapHash.is_null());

    hash_seq_init(status.as_mut_ptr(), RelfilenumberMapHash);
    loop {
        entry = hash_seq_search(status.as_mut_ptr()) as *mut RelfilenumberMapEntry;
        if entry.is_null() {
            break;
        }

        /*
         * If relid is InvalidOid, signaling a complete reset, we must remove
         * all entries, otherwise just remove the specific relation's entry.
         * Always remove negative cache entries.
         */
        if relid == InvalidOid /* complete reset */
            || (*entry).relid == InvalidOid /* negative cache entry */
            || (*entry).relid == relid
        /* individual flushed relation */
        {
            if hash_search(
                RelfilenumberMapHash,
                &raw const (*entry).key as *const c_void,
                HASH_REMOVE,
                null_mut(),
            )
            .is_null()
            {
                elog!(ERROR, "hash table corrupted");
            }
        }
    }
}

/*
 * InitializeRelfilenumberMap
 *		Initialize cache, either on first use or after a reset.
 */
unsafe fn InitializeRelfilenumberMap() {
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();
    let mut i: c_int;

    /* Make sure we've initialized CacheMemoryContext. */
    if CacheMemoryContext.is_null() {
        CreateCacheMemoryContext();
    }

    /* build skey */
    MemSet(
        &raw mut relfilenumber_skey,
        0,
        size_of::<[ScanKeyData; 2]>(),
    );

    i = 0;
    while i < 2 {
        fmgr_info_cxt(
            F_OIDEQ as Oid,
            &raw mut relfilenumber_skey[i as usize].sk_func,
            CacheMemoryContext,
        );
        relfilenumber_skey[i as usize].sk_strategy = BTEqualStrategyNumber as StrategyNumber;
        relfilenumber_skey[i as usize].sk_subtype = InvalidOid;
        relfilenumber_skey[i as usize].sk_collation = InvalidOid;
        i += 1;
    }

    relfilenumber_skey[0].sk_attno = Anum_pg_class_reltablespace as AttrNumber;
    relfilenumber_skey[1].sk_attno = Anum_pg_class_relfilenode as AttrNumber;

    /*
     * Only create the RelfilenumberMapHash now, so we don't end up partially
     * initialized when fmgr_info_cxt() above ERRORs out with an out of memory
     * error.
     */
    (*ctl.as_mut_ptr()).keysize = size_of::<RelfilenumberMapKey>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<RelfilenumberMapEntry>();
    (*ctl.as_mut_ptr()).hcxt = CacheMemoryContext;

    RelfilenumberMapHash = hash_create(
        c"RelfilenumberMap cache".as_ptr(),
        64,
        ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );

    /* Watch for invalidation events. */
    CacheRegisterRelcacheCallback(Some(RelfilenumberMapInvalidateCallback), 0 as Datum);
}

/*
 * Map a relation's (tablespace, relfilenumber) to a relation's oid and cache
 * the result.
 *
 * A temporary relation may share its relfilenumber with a permanent relation
 * or temporary relations created in other backends.  Being able to uniquely
 * identify a temporary relation would require a backend's proc number, which
 * we do not know about.  Hence, this function ignores this case.
 *
 * Returns InvalidOid if no relation matching the criteria could be found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelidByRelfilenumber(
    mut reltablespace: Oid,
    relfilenumber: RelFileNumber,
) -> Oid {
    pg_func!(RelidByRelfilenumber);
    let mut key = MaybeUninit::<RelfilenumberMapKey>::uninit();
    let mut entry: *mut RelfilenumberMapEntry;
    let mut found: bool = false;
    let scandesc: SysScanDesc;
    let relation: Relation;
    let mut ntp: HeapTuple;
    let mut relid: Oid;

    if RelfilenumberMapHash.is_null() {
        InitializeRelfilenumberMap();
    }

    /* pg_class will show 0 when the value is actually MyDatabaseTableSpace */
    if reltablespace == MyDatabaseTableSpace {
        reltablespace = 0;
    }

    MemSet(key.as_mut_ptr(), 0, size_of::<RelfilenumberMapKey>());
    (*key.as_mut_ptr()).reltablespace = reltablespace;
    (*key.as_mut_ptr()).relfilenumber = relfilenumber;

    /*
     * Check cache and return entry if one is found. Even if no target
     * relation can be found later on we store the negative match and return a
     * InvalidOid from cache. That's not really necessary for performance
     * since querying invalid values isn't supposed to be a frequent thing,
     * but it's basically free.
     */
    entry = hash_search(
        RelfilenumberMapHash,
        key.as_ptr() as *const c_void,
        HASH_FIND,
        &raw mut found,
    ) as *mut RelfilenumberMapEntry;

    if found {
        return (*entry).relid;
    }

    /* ok, no previous cache entry, do it the hard way */

    /* initialize empty/negative cache entry before doing the actual lookups */
    relid = InvalidOid;

    if reltablespace == GLOBALTABLESPACE_OID as Oid {
        /*
         * Ok, shared table, check relmapper.
         */
        relid = RelationMapFilenumberToOid(relfilenumber, true);
    } else {
        let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();

        /*
         * Not a shared table, could either be a plain relation or a
         * non-shared, nailed one, like e.g. pg_class.
         */

        /* check for plain relations by looking in pg_class */
        relation = table_open(RelationRelationId as Oid, AccessShareLock as LOCKMODE);

        /* copy scankey to local copy and set scan arguments */
        memcpy(
            skey.as_mut_ptr() as *mut c_void,
            (&raw const relfilenumber_skey) as *const c_void,
            size_of::<[ScanKeyData; 2]>(),
        );
        (*skey.as_mut_ptr())[0].sk_argument = ObjectIdGetDatum(reltablespace);
        (*skey.as_mut_ptr())[1].sk_argument = ObjectIdGetDatum(relfilenumber);

        scandesc = systable_beginscan(
            relation,
            ClassTblspcRelfilenodeIndexId as Oid,
            true,
            null_mut(),
            2,
            skey.as_mut_ptr() as *mut ScanKeyData,
        );

        found = false;

        loop {
            ntp = systable_getnext(scandesc);
            if !HeapTupleIsValid(ntp) {
                break;
            }
            let classform: Form_pg_class = GETSTRUCT(ntp) as Form_pg_class;

            if (*classform).relpersistence == RELPERSISTENCE_TEMP as c_char {
                continue;
            }

            if found {
                elog!(
                    ERROR,
                    "unexpected duplicate for tablespace %u, relfilenumber %u",
                    reltablespace,
                    relfilenumber
                );
            }
            found = true;

            Assert!((*classform).reltablespace == reltablespace);
            Assert!((*classform).relfilenode == relfilenumber);
            relid = (*classform).oid;
        }

        systable_endscan(scandesc);
        table_close(relation, AccessShareLock as LOCKMODE);

        /* check for tables that are mapped but not shared */
        if !found {
            relid = RelationMapFilenumberToOid(relfilenumber, false);
        }
    }

    /*
     * Only enter entry into cache now, our opening of pg_class could have
     * caused cache invalidations to be executed which would have deleted a
     * new entry if we had entered it above.
     */
    entry = hash_search(
        RelfilenumberMapHash,
        key.as_ptr() as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut RelfilenumberMapEntry;
    if found {
        elog!(ERROR, "corrupted hashtable");
    }
    (*entry).relid = relid;

    relid
}

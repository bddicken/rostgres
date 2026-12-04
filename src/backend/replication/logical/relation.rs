/*-------------------------------------------------------------------------
 * relation.rs
 *	   PostgreSQL logical replication relation mapping cache
 *
 * Copyright (c) 2016-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/replication/logical/relation.rs
 *
 * NOTES
 *	  Routines in this file mainly have to do with mapping the properties
 *	  of local replication target relations to the properties of their
 *	  remote counterpart.
 *
 *
 * Ported from relation.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_ulong};
use core::mem::{MaybeUninit, align_of, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset, strcmp};
use pg_sys::*;

pg_check_decl!(logicalrep_relmap_update(_));
pg_check_decl!(logicalrep_rel_open(_, _));
pg_check_decl!(logicalrep_rel_close(_, _));
pg_check_decl!(logicalrep_partmap_reset_relmap(_));
pg_check_decl!(logicalrep_partition_open(_, _, _));
pg_check_decl!(IsIndexUsableForReplicaIdentityFull(_, _));
pg_check_decl!(GetRelationIdentityOrPK(_));

static mut LogicalRepRelMapContext: MemoryContext = null_mut();

static mut LogicalRepRelMap: *mut HTAB = null_mut();

/*
 * Partition map (LogicalRepPartMap)
 *
 * When a partitioned table is used as replication target, replicated
 * operations are actually performed on its leaf partitions, which requires
 * the partitions to also be mapped to the remote relation.  Parent's entry
 * (LogicalRepRelMapEntry) cannot be used as-is for all partitions, because
 * individual partitions may have different attribute numbers, which means
 * attribute mappings to remote relation's attributes must be maintained
 * separately for each partition.
 */
static mut LogicalRepPartMapContext: MemoryContext = null_mut();
static mut LogicalRepPartMap: *mut HTAB = null_mut();
#[repr(C)]
struct LogicalRepPartMapEntry {
    partoid: Oid, /* LogicalRepPartMap's key */
    relmapentry: LogicalRepRelMapEntry,
}

/* the layout of the C's struct (sizeof/offsetof from the C compiler) */
const _: () = assert!(size_of::<LogicalRepPartMapEntry>() == 120);
const _: () = assert!(align_of::<LogicalRepPartMapEntry>() == 8);
const _: () = assert!(offset_of!(LogicalRepPartMapEntry, partoid) == 0);
const _: () = assert!(offset_of!(LogicalRepPartMapEntry, relmapentry) == 8);

/*
 * static Oid	FindLogicalRepLocalIndex(Relation localrel, LogicalRepRelation *remoterel,
 *									 AttrMap *attrMap, bool *idxisreplident);
 */

/*
 * Relcache invalidation callback for our relation map cache.
 *
 * A static function, but registered with CacheRegisterRelcacheCallback() as
 * a C function pointer, so it has the C ABI.
 */
#[allow(unused_variables)] /* arg is unused, as in the C */
unsafe extern "C" fn logicalrep_relmap_invalidate_cb(arg: Datum, reloid: Oid) {
    let mut entry: *mut LogicalRepRelMapEntry;

    /* Just to be sure. */
    if LogicalRepRelMap.is_null() {
        return;
    }

    if reloid != InvalidOid {
        let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();

        hash_seq_init(status.as_mut_ptr(), LogicalRepRelMap);

        /* TODO, use inverse lookup hashtable? */
        loop {
            entry = hash_seq_search(status.as_mut_ptr()) as *mut LogicalRepRelMapEntry;
            if entry.is_null() {
                break;
            }
            if (*entry).localreloid == reloid {
                (*entry).localrelvalid = false;
                hash_seq_term(status.as_mut_ptr());
                break;
            }
        }
    } else {
        /* invalidate all cache entries */
        let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();

        hash_seq_init(status.as_mut_ptr(), LogicalRepRelMap);

        loop {
            entry = hash_seq_search(status.as_mut_ptr()) as *mut LogicalRepRelMapEntry;
            if entry.is_null() {
                break;
            }
            (*entry).localrelvalid = false;
        }
    }
}

/*
 * Initialize the relation map cache.
 */
unsafe fn logicalrep_relmap_init() {
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();

    if LogicalRepRelMapContext.is_null() {
        LogicalRepRelMapContext = AllocSetContextCreate(
            CacheMemoryContext,
            c"LogicalRepRelMapContext",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    }

    /* Initialize the relation hash table. */
    (*ctl.as_mut_ptr()).keysize = size_of::<LogicalRepRelId>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<LogicalRepRelMapEntry>();
    (*ctl.as_mut_ptr()).hcxt = LogicalRepRelMapContext;

    LogicalRepRelMap = hash_create(
        c"logicalrep relation map cache".as_ptr(),
        128,
        ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );

    /* Watch for invalidation events. */
    CacheRegisterRelcacheCallback(Some(logicalrep_relmap_invalidate_cb), 0 as Datum);
}

/*
 * Free the entry of a relation map cache.
 */
unsafe fn logicalrep_relmap_free_entry(entry: *mut LogicalRepRelMapEntry) {
    let remoterel: *mut LogicalRepRelation;

    remoterel = &raw mut (*entry).remoterel;

    pfree((*remoterel).nspname.cast());
    pfree((*remoterel).relname.cast());

    if (*remoterel).natts > 0 {
        let mut i: c_int;

        i = 0;
        while i < (*remoterel).natts {
            pfree((*(*remoterel).attnames.offset(i as isize)).cast());
            i += 1;
        }

        pfree((*remoterel).attnames.cast());
        pfree((*remoterel).atttyps.cast());
    }
    bms_free((*remoterel).attkeys);

    if !(*entry).attrmap.is_null() {
        free_attrmap((*entry).attrmap);
    }
}

/*
 * Add new entry or update existing entry in the relation map cache.
 *
 * Called when new relation mapping is sent by the publisher to update
 * our expected view of incoming data from said publisher.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_relmap_update(remoterel: *mut LogicalRepRelation) {
    let oldctx: MemoryContext;
    let entry: *mut LogicalRepRelMapEntry;
    let mut found: bool = false;
    let mut i: c_int;

    if LogicalRepRelMap.is_null() {
        logicalrep_relmap_init();
    }

    /*
     * HASH_ENTER returns the existing entry if present or creates a new one.
     */
    entry = hash_search(
        LogicalRepRelMap,
        (&raw const (*remoterel).remoteid).cast(),
        HASH_ENTER,
        &raw mut found,
    ) as *mut LogicalRepRelMapEntry;

    if found {
        logicalrep_relmap_free_entry(entry);
    }

    memset(entry.cast(), 0, size_of::<LogicalRepRelMapEntry>());

    /* Make cached copy of the data */
    oldctx = MemoryContextSwitchTo(LogicalRepRelMapContext);
    (*entry).remoterel.remoteid = (*remoterel).remoteid;
    (*entry).remoterel.nspname = pstrdup((*remoterel).nspname);
    (*entry).remoterel.relname = pstrdup((*remoterel).relname);
    (*entry).remoterel.natts = (*remoterel).natts;
    /* (the int count is converted to size_t) */
    (*entry).remoterel.attnames = palloc_array::<*mut c_char>((*remoterel).natts as Size);
    (*entry).remoterel.atttyps = palloc_array::<Oid>((*remoterel).natts as Size);
    i = 0;
    while i < (*remoterel).natts {
        *(*entry).remoterel.attnames.offset(i as isize) =
            pstrdup(*(*remoterel).attnames.offset(i as isize));
        *(*entry).remoterel.atttyps.offset(i as isize) = *(*remoterel).atttyps.offset(i as isize);
        i += 1;
    }
    (*entry).remoterel.replident = (*remoterel).replident;

    /*
     * XXX The walsender currently does not transmit the relkind of the remote
     * relation when replicating changes. Since we support replicating only
     * table changes at present, we default to initializing relkind as
     * RELKIND_RELATION. This is needed in CheckSubscriptionTargetRel() to
     * check if the publisher and subscriber relation kinds are compatible.
     */
    (*entry).remoterel.relkind = if (*remoterel).relkind == 0 {
        RELKIND_RELATION as c_char
    } else {
        (*remoterel).relkind
    };

    (*entry).remoterel.attkeys = bms_copy((*remoterel).attkeys);
    MemoryContextSwitchTo(oldctx);
}

/*
 * Find attribute index in TupleDesc struct by attribute name.
 *
 * Returns -1 if not found.
 */
unsafe fn logicalrep_rel_att_by_name(
    remoterel: *mut LogicalRepRelation,
    attname: *const c_char,
) -> c_int {
    let mut i: c_int;

    i = 0;
    while i < (*remoterel).natts {
        if strcmp(*(*remoterel).attnames.offset(i as isize), attname) == 0 {
            return i;
        }
        i += 1;
    }

    -1
}

/*
 * Returns a comma-separated string of attribute names based on the provided
 * relation and bitmap indicating which attributes to include.
 */
unsafe fn logicalrep_get_attrs_str(
    remoterel: *mut LogicalRepRelation,
    atts: *mut Bitmapset,
) -> *mut c_char {
    pg_func!(logicalrep_get_attrs_str);
    let mut attsbuf = MaybeUninit::<StringInfoData>::uninit();
    let mut first: bool = true;
    let mut i: c_int = -1;

    Assert!(!bms_is_empty(atts));

    initStringInfo(attsbuf.as_mut_ptr());

    loop {
        i = bms_next_member(atts, i);
        if i < 0 {
            break;
        }
        if first {
            appendStringInfo!(
                attsbuf.as_mut_ptr(),
                _("\"%s\""),
                *(*remoterel).attnames.offset(i as isize)
            );
        } else {
            appendStringInfo!(
                attsbuf.as_mut_ptr(),
                _(", \"%s\""),
                *(*remoterel).attnames.offset(i as isize)
            );
        }
        first = false;
    }

    (*attsbuf.as_mut_ptr()).data
}

/*
 * If attempting to replicate missing or generated columns, report an error.
 * Prioritize 'missing' errors if both occur though the prioritization is
 * arbitrary.
 */
unsafe fn logicalrep_report_missing_or_gen_attrs(
    remoterel: *mut LogicalRepRelation,
    missingatts: *mut Bitmapset,
    generatedatts: *mut Bitmapset,
) {
    pg_func!(logicalrep_report_missing_or_gen_attrs);
    if !bms_is_empty(missingatts) {
        /* (the int count is converted to unsigned long) */
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg_plural!(
                "logical replication target relation \"%s.%s\" is missing replicated column: %s",
                "logical replication target relation \"%s.%s\" is missing replicated columns: %s",
                bms_num_members(missingatts) as c_ulong,
                (*remoterel).nspname,
                (*remoterel).relname,
                logicalrep_get_attrs_str(remoterel, missingatts)
            )
        );
    }

    if !bms_is_empty(generatedatts) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg_plural!(
                "logical replication target relation \"%s.%s\" has incompatible generated column: %s",
                "logical replication target relation \"%s.%s\" has incompatible generated columns: %s",
                bms_num_members(generatedatts) as c_ulong,
                (*remoterel).nspname,
                (*remoterel).relname,
                logicalrep_get_attrs_str(remoterel, generatedatts)
            )
        );
    }
}

/*
 * Check if replica identity matches and mark the updatable flag.
 *
 * We allow for stricter replica identity (fewer columns) on subscriber as
 * that will not stop us from finding unique tuple. IE, if publisher has
 * identity (id,timestamp) and subscriber just (id) this will not be a
 * problem, but in the opposite scenario it will.
 *
 * We just mark the relation entry as not updatable here if the local
 * replica identity is found to be insufficient for applying
 * updates/deletes (inserts don't care!) and leave it to
 * check_relation_updatable() to throw the actual error if needed.
 */
unsafe fn logicalrep_rel_mark_updatable(entry: *mut LogicalRepRelMapEntry) {
    pg_func!(logicalrep_rel_mark_updatable);
    let mut idkey: *mut Bitmapset;
    let remoterel: *mut LogicalRepRelation = &raw mut (*entry).remoterel;
    let mut i: c_int;

    (*entry).updatable = true;

    idkey = RelationGetIndexAttrBitmap((*entry).localrel, INDEX_ATTR_BITMAP_IDENTITY_KEY);
    /* fallback to PK if no replica identity */
    if idkey.is_null() {
        idkey = RelationGetIndexAttrBitmap((*entry).localrel, INDEX_ATTR_BITMAP_PRIMARY_KEY);

        /*
         * If no replica identity index and no PK, the published table must
         * have replica identity FULL.
         */
        if idkey.is_null() && (*remoterel).replident != REPLICA_IDENTITY_FULL as c_char {
            (*entry).updatable = false;
        }
    }

    i = -1;
    loop {
        i = bms_next_member(idkey, i);
        if i < 0 {
            break;
        }
        let mut attnum: c_int = i.wrapping_add(FirstLowInvalidHeapAttributeNumber);

        /* AttrNumberIsForUserDefinedAttr(attnum): ((bool) ((attnum) > 0)), on the int */
        if !(attnum > 0) {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "logical replication target relation \"%s.%s\" uses system columns in REPLICA IDENTITY index",
                    (*remoterel).nspname,
                    (*remoterel).relname
                )
            );
        }

        /*
         * AttrNumberGetAttrOffset(attnum):
         * (AssertMacro(AttrNumberIsForUserDefinedAttr(attNum)), ((attNum) - 1)),
         * on the int
         */
        attnum = {
            Assert!(attnum > 0);
            attnum.wrapping_sub(1)
        };

        /* (the AttrNumber is promoted to int) */
        if *(*(*entry).attrmap).attnums.offset(attnum as isize) < 0
            || !bms_is_member(
                *(*(*entry).attrmap).attnums.offset(attnum as isize) as c_int,
                (*remoterel).attkeys,
            )
        {
            (*entry).updatable = false;
            break;
        }
    }
}

/*
 * Open the local relation associated with the remote one.
 *
 * Rebuilds the Relcache mapping if it was invalidated by local DDL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_rel_open(
    remoteid: LogicalRepRelId,
    lockmode: LOCKMODE,
) -> *mut LogicalRepRelMapEntry {
    pg_func!(logicalrep_rel_open);
    let entry: *mut LogicalRepRelMapEntry;
    let mut found: bool = false;
    let remoterel: *mut LogicalRepRelation;

    if LogicalRepRelMap.is_null() {
        logicalrep_relmap_init();
    }

    /* Search for existing entry. */
    entry = hash_search(
        LogicalRepRelMap,
        (&raw const remoteid).cast(),
        HASH_FIND,
        &raw mut found,
    ) as *mut LogicalRepRelMapEntry;

    if !found {
        elog!(
            ERROR,
            "no relation map entry for remote relation ID %u",
            remoteid
        );
    }

    remoterel = &raw mut (*entry).remoterel;

    /* Ensure we don't leak a relcache refcount. */
    if !(*entry).localrel.is_null() {
        elog!(ERROR, "remote relation ID %u is already open", remoteid);
    }

    /*
     * When opening and locking a relation, pending invalidation messages are
     * processed which can invalidate the relation.  Hence, if the entry is
     * currently considered valid, try to open the local relation by OID and
     * see if invalidation ensues.
     */
    if (*entry).localrelvalid {
        (*entry).localrel = try_table_open((*entry).localreloid, lockmode);
        if (*entry).localrel.is_null() {
            /* Table was renamed or dropped. */
            (*entry).localrelvalid = false;
        } else if !(*entry).localrelvalid {
            /* Note we release the no-longer-useful lock here. */
            table_close((*entry).localrel, lockmode);
            (*entry).localrel = null_mut();
        }
    }

    /*
     * If the entry has been marked invalid since we last had lock on it,
     * re-open the local relation by name and rebuild all derived data.
     */
    if !(*entry).localrelvalid {
        let relid: Oid;
        let desc: TupleDesc;
        let oldctx: MemoryContext;
        let mut i: c_int;
        let mut missingatts: *mut Bitmapset;
        let mut generatedattrs: *mut Bitmapset = null_mut();

        /* Release the no-longer-useful attrmap, if any. */
        if !(*entry).attrmap.is_null() {
            free_attrmap((*entry).attrmap);
            (*entry).attrmap = null_mut();
        }

        /* Try to find and lock the relation by name. */
        relid = RangeVarGetRelid(
            makeRangeVar((*remoterel).nspname, (*remoterel).relname, -1),
            lockmode,
            true,
        );
        if !OidIsValid(relid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "logical replication target relation \"%s.%s\" does not exist",
                    (*remoterel).nspname,
                    (*remoterel).relname
                )
            );
        }
        (*entry).localrel = table_open(relid, NoLock as LOCKMODE);
        (*entry).localreloid = relid;

        /* Check that the relation can be replicated into. */
        CheckSubscriptionTargetRel(
            (*entry).localreloid,
            (*remoterel).relkind,
            (*remoterel).nspname,
            (*remoterel).relname,
        );

        /*
         * Build the mapping of local attribute numbers to remote attribute
         * numbers and validate that we don't miss any replicated columns as
         * that would result in potentially unwanted data loss.
         */
        desc = RelationGetDescr((*entry).localrel);
        oldctx = MemoryContextSwitchTo(LogicalRepRelMapContext);
        (*entry).attrmap = make_attrmap((*desc).natts);
        MemoryContextSwitchTo(oldctx);

        /* check and report missing attrs, if any */
        missingatts = bms_add_range(null_mut(), 0, (*remoterel).natts.wrapping_sub(1));
        i = 0;
        while i < (*desc).natts {
            let attnum: c_int;
            let attr: Form_pg_attribute = TupleDescAttr(desc, i);

            if (*attr).attisdropped {
                *(*(*entry).attrmap).attnums.offset(i as isize) = -1;
                i += 1;
                continue;
            }

            attnum = logicalrep_rel_att_by_name(remoterel, NameStr(&raw mut (*attr).attname));

            /* (the int is converted to the AttrNumber) */
            *(*(*entry).attrmap).attnums.offset(i as isize) = attnum as AttrNumber;
            if attnum >= 0 {
                /* Remember which subscriber columns are generated. */
                if (*attr).attgenerated != 0 {
                    generatedattrs = bms_add_member(generatedattrs, attnum);
                }

                missingatts = bms_del_member(missingatts, attnum);
            }
            i += 1;
        }

        logicalrep_report_missing_or_gen_attrs(remoterel, missingatts, generatedattrs);

        /* be tidy */
        bms_free(generatedattrs);
        bms_free(missingatts);

        /*
         * Set if the table's replica identity is enough to apply
         * update/delete.
         */
        logicalrep_rel_mark_updatable(entry);

        /*
         * Finding a usable index is an infrequent task. It occurs when an
         * operation is first performed on the relation, or after invalidation
         * of the relation cache entry (such as ANALYZE or CREATE/DROP index
         * on the relation).
         */
        (*entry).localindexoid = FindLogicalRepLocalIndex(
            (*entry).localrel,
            remoterel,
            (*entry).attrmap,
            &raw mut (*entry).idxisreplident,
        );

        (*entry).localrelvalid = true;
    }

    if (*entry).state != SUBREL_STATE_READY as c_char {
        (*entry).state = GetSubscriptionRelState(
            (*MySubscription).oid,
            (*entry).localreloid,
            &raw mut (*entry).statelsn,
        );
    }

    entry
}

/*
 * Close the previously opened logical relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_rel_close(rel: *mut LogicalRepRelMapEntry, lockmode: LOCKMODE) {
    table_close((*rel).localrel, lockmode);
    (*rel).localrel = null_mut();
}

/*
 * Partition cache: look up partition LogicalRepRelMapEntry's
 *
 * Unlike relation map cache, this is keyed by partition OID, not remote
 * relation OID, because we only have to use this cache in the case where
 * partitions are not directly mapped to any remote relation, such as when
 * replication is occurring with one of their ancestors as target.
 */

/*
 * Relcache invalidation callback
 *
 * A static function, but registered with CacheRegisterRelcacheCallback() as
 * a C function pointer, so it has the C ABI.
 */
#[allow(unused_variables)] /* arg is unused, as in the C */
unsafe extern "C" fn logicalrep_partmap_invalidate_cb(arg: Datum, reloid: Oid) {
    let mut entry: *mut LogicalRepPartMapEntry;

    /* Just to be sure. */
    if LogicalRepPartMap.is_null() {
        return;
    }

    if reloid != InvalidOid {
        let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();

        hash_seq_init(status.as_mut_ptr(), LogicalRepPartMap);

        /* TODO, use inverse lookup hashtable? */
        loop {
            entry = hash_seq_search(status.as_mut_ptr()) as *mut LogicalRepPartMapEntry;
            if entry.is_null() {
                break;
            }
            if (*entry).relmapentry.localreloid == reloid {
                (*entry).relmapentry.localrelvalid = false;
                hash_seq_term(status.as_mut_ptr());
                break;
            }
        }
    } else {
        /* invalidate all cache entries */
        let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();

        hash_seq_init(status.as_mut_ptr(), LogicalRepPartMap);

        loop {
            entry = hash_seq_search(status.as_mut_ptr()) as *mut LogicalRepPartMapEntry;
            if entry.is_null() {
                break;
            }
            (*entry).relmapentry.localrelvalid = false;
        }
    }
}

/*
 * Reset the entries in the partition map that refer to remoterel.
 *
 * Called when new relation mapping is sent by the publisher to update our
 * expected view of incoming data from said publisher.
 *
 * Note that we don't update the remoterel information in the entry here,
 * we will update the information in logicalrep_partition_open to avoid
 * unnecessary work.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_partmap_reset_relmap(remoterel: *mut LogicalRepRelation) {
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut part_entry: *mut LogicalRepPartMapEntry;
    let mut entry: *mut LogicalRepRelMapEntry;

    if LogicalRepPartMap.is_null() {
        return;
    }

    hash_seq_init(status.as_mut_ptr(), LogicalRepPartMap);
    loop {
        part_entry = hash_seq_search(status.as_mut_ptr()) as *mut LogicalRepPartMapEntry;
        if part_entry.is_null() {
            break;
        }
        entry = &raw mut (*part_entry).relmapentry;

        if (*entry).remoterel.remoteid != (*remoterel).remoteid {
            continue;
        }

        logicalrep_relmap_free_entry(entry);

        memset(entry.cast(), 0, size_of::<LogicalRepRelMapEntry>());
    }
}

/*
 * Initialize the partition map cache.
 */
unsafe fn logicalrep_partmap_init() {
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();

    if LogicalRepPartMapContext.is_null() {
        LogicalRepPartMapContext = AllocSetContextCreate(
            CacheMemoryContext,
            c"LogicalRepPartMapContext",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    }

    /* Initialize the relation hash table. */
    (*ctl.as_mut_ptr()).keysize = size_of::<Oid>(); /* partition OID */
    (*ctl.as_mut_ptr()).entrysize = size_of::<LogicalRepPartMapEntry>();
    (*ctl.as_mut_ptr()).hcxt = LogicalRepPartMapContext;

    LogicalRepPartMap = hash_create(
        c"logicalrep partition map cache".as_ptr(),
        64,
        ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );

    /* Watch for invalidation events. */
    CacheRegisterRelcacheCallback(Some(logicalrep_partmap_invalidate_cb), 0 as Datum);
}

/*
 * logicalrep_partition_open
 *
 * Returned entry reuses most of the values of the root table's entry, save
 * the attribute map, which can be different for the partition.  However,
 * we must physically copy all the data, in case the root table's entry
 * gets freed/rebuilt.
 *
 * Note there's no logicalrep_partition_close, because the caller closes the
 * component relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_partition_open(
    root: *mut LogicalRepRelMapEntry,
    partrel: Relation,
    map: *mut AttrMap,
) -> *mut LogicalRepRelMapEntry {
    let entry: *mut LogicalRepRelMapEntry;
    let part_entry: *mut LogicalRepPartMapEntry;
    let remoterel: *mut LogicalRepRelation = &raw mut (*root).remoterel;
    let partOid: Oid = RelationGetRelid(partrel);
    let attrmap: *mut AttrMap = (*root).attrmap;
    let mut found: bool = false;
    let oldctx: MemoryContext;

    if LogicalRepPartMap.is_null() {
        logicalrep_partmap_init();
    }

    /* Search for existing entry. */
    part_entry = hash_search(
        LogicalRepPartMap,
        (&raw const partOid).cast(),
        HASH_ENTER,
        &raw mut found,
    ) as *mut LogicalRepPartMapEntry;

    entry = &raw mut (*part_entry).relmapentry;

    /*
     * We must always overwrite entry->localrel with the latest partition
     * Relation pointer, because the Relation pointed to by the old value may
     * have been cleared after the caller would have closed the partition
     * relation after the last use of this entry.  Note that localrelvalid is
     * only updated by the relcache invalidation callback, so it may still be
     * true irrespective of whether the Relation pointed to by localrel has
     * been cleared or not.
     */
    if found && (*entry).localrelvalid {
        (*entry).localrel = partrel;
        return entry;
    }

    /* Switch to longer-lived context. */
    oldctx = MemoryContextSwitchTo(LogicalRepPartMapContext);

    if !found {
        memset(part_entry.cast(), 0, size_of::<LogicalRepPartMapEntry>());
        (*part_entry).partoid = partOid;
    }

    /* Release the no-longer-useful attrmap, if any. */
    if !(*entry).attrmap.is_null() {
        free_attrmap((*entry).attrmap);
        (*entry).attrmap = null_mut();
    }

    if (*entry).remoterel.remoteid == 0 {
        let mut i: c_int;

        /* Remote relation is copied as-is from the root entry. */
        (*entry).remoterel.remoteid = (*remoterel).remoteid;
        (*entry).remoterel.nspname = pstrdup((*remoterel).nspname);
        (*entry).remoterel.relname = pstrdup((*remoterel).relname);
        (*entry).remoterel.natts = (*remoterel).natts;
        /* (the int count is converted to size_t) */
        (*entry).remoterel.attnames = palloc_array::<*mut c_char>((*remoterel).natts as Size);
        (*entry).remoterel.atttyps = palloc_array::<Oid>((*remoterel).natts as Size);
        i = 0;
        while i < (*remoterel).natts {
            *(*entry).remoterel.attnames.offset(i as isize) =
                pstrdup(*(*remoterel).attnames.offset(i as isize));
            *(*entry).remoterel.atttyps.offset(i as isize) =
                *(*remoterel).atttyps.offset(i as isize);
            i += 1;
        }
        (*entry).remoterel.replident = (*remoterel).replident;
        (*entry).remoterel.attkeys = bms_copy((*remoterel).attkeys);
    }

    (*entry).localrel = partrel;
    (*entry).localreloid = partOid;

    /*
     * If the partition's attributes don't match the root relation's, we'll
     * need to make a new attrmap which maps partition attribute numbers to
     * remoterel's, instead of the original which maps root relation's
     * attribute numbers to remoterel's.
     *
     * Note that 'map' which comes from the tuple routing data structure
     * contains 1-based attribute numbers (of the parent relation).  However,
     * the map in 'entry', a logical replication data structure, contains
     * 0-based attribute numbers (of the remote relation).
     */
    if !map.is_null() {
        let mut attno: AttrNumber;

        (*entry).attrmap = make_attrmap((*map).maplen);
        attno = 0;
        /* (the AttrNumber is promoted to int for the comparison) */
        while (attno as c_int) < (*(*entry).attrmap).maplen {
            let root_attno: AttrNumber = *(*map).attnums.offset(attno as isize);

            /* 0 means it's a dropped attribute.  See comments atop AttrMap. */
            if root_attno == 0 {
                *(*(*entry).attrmap).attnums.offset(attno as isize) = -1;
            } else {
                /* (root_attno - 1 is computed in int) */
                *(*(*entry).attrmap).attnums.offset(attno as isize) = *(*attrmap)
                    .attnums
                    .offset((root_attno as c_int).wrapping_sub(1) as isize);
            }
            attno += 1;
        }
    } else {
        /* Lacking copy_attmap, do this the hard way. */
        (*entry).attrmap = make_attrmap((*attrmap).maplen);
        /* (the int is converted to size_t for the multiplication) */
        memcpy(
            (*(*entry).attrmap).attnums.cast(),
            (*attrmap).attnums.cast_const().cast(),
            ((*attrmap).maplen as usize).wrapping_mul(size_of::<AttrNumber>()),
        );
    }

    /* Set if the table's replica identity is enough to apply update/delete. */
    logicalrep_rel_mark_updatable(entry);

    /* state and statelsn are left set to 0. */
    MemoryContextSwitchTo(oldctx);

    /*
     * Finding a usable index is an infrequent task. It occurs when an
     * operation is first performed on the relation, or after invalidation of
     * the relation cache entry (such as ANALYZE or CREATE/DROP index on the
     * relation).
     *
     * We also prefer to run this code on the oldctx so that we do not leak
     * anything in the LogicalRepPartMapContext (hence CacheMemoryContext).
     */
    (*entry).localindexoid = FindLogicalRepLocalIndex(
        partrel,
        remoterel,
        (*entry).attrmap,
        &raw mut (*entry).idxisreplident,
    );

    (*entry).localrelvalid = true;

    entry
}

/*
 * Returns the oid of an index that can be used by the apply worker to scan
 * the relation.
 *
 * We expect to call this function when REPLICA IDENTITY FULL is defined for
 * the remote relation.
 *
 * If no suitable index is found, returns InvalidOid.
 */
unsafe fn FindUsableIndexForReplicaIdentityFull(localrel: Relation, attrmap: *mut AttrMap) -> Oid {
    let idxlist: *mut List = RelationGetIndexList(localrel);

    foreach_oid!(idxoid, idxoid__state, idxlist, {
        let isUsableIdx: bool;
        let idxRel: Relation;

        idxRel = index_open(idxoid, AccessShareLock as LOCKMODE);

        /*
         * indisvalid is checked here, not in
         * IsIndexUsableForReplicaIdentityFull(), since that function's other
         * caller (an assertion) must tolerate an index made transiently
         * invalid by a concurrent DROP INDEX CONCURRENTLY, whereas a
         * permanently invalid leftover of a failed CREATE INDEX CONCURRENTLY
         * must never be chosen here.
         */
        isUsableIdx = (*(*idxRel).rd_index).indisvalid
            && IsIndexUsableForReplicaIdentityFull(idxRel, attrmap);
        index_close(idxRel, AccessShareLock as LOCKMODE);

        /* Return the first eligible index found */
        if isUsableIdx {
            return idxoid;
        }
    });

    InvalidOid
}

/*
 * Returns true if the index is usable for replica identity full.
 *
 * The index must have an equal strategy for each key column, be non-partial,
 * and the leftmost field must be a column (not an expression) that references
 * the remote relation column. These limitations help to keep the index scan
 * similar to PK/RI index scans.
 *
 * attrmap is a map of local attributes to remote ones. We can consult this
 * map to check whether the local index attribute has a corresponding remote
 * attribute.
 *
 * Note that this function does not check indisvalid. Callers that are
 * selecting an index to use for future lookups must check indisvalid
 * themselves and reject invalid indexes.
 *
 * Note that the limitations of index scans for replica identity full only
 * adheres to a subset of the limitations of PK/RI. For example, we support
 * columns that are marked as [NULL] or we are not interested in the [NOT
 * DEFERRABLE] aspect of constraints here. It works for us because we always
 * compare the tuples for non-PK/RI index scans. See
 * RelationFindReplTupleByIndex().
 *
 * XXX: To support partial indexes, the required changes are likely to be larger.
 * If none of the tuples satisfy the expression for the index scan, we fall-back
 * to sequential execution, which might not be a good idea in some cases.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IsIndexUsableForReplicaIdentityFull(
    idxrel: Relation,
    attrmap: *mut AttrMap,
) -> bool {
    pg_func!(IsIndexUsableForReplicaIdentityFull);
    let keycol: AttrNumber;
    let indclass: *mut oidvector;

    /* The index must not be a partial index */
    if !heap_attisnull(
        (*idxrel).rd_indextuple,
        Anum_pg_index_indpred as c_int,
        null_mut(),
    ) {
        return false;
    }

    Assert!((*(*idxrel).rd_index).indnatts >= 1);

    indclass = DatumGetPointer(SysCacheGetAttrNotNull(
        INDEXRELID,
        (*idxrel).rd_indextuple,
        Anum_pg_index_indclass as AttrNumber,
    )) as *mut oidvector;

    /* Ensure that the index has a valid equal strategy for each key column */
    {
        let mut i: c_int = 0;
        /* (the int16 is promoted to int for the comparison) */
        while i < (*(*idxrel).rd_index).indnkeyatts as c_int {
            let opfamily: Oid;

            opfamily = get_opclass_family(*(*indclass).values.as_ptr().offset(i as isize));
            if IndexAmTranslateCompareType(COMPARE_EQ, (*(*idxrel).rd_rel).relam, opfamily, true)
                == InvalidStrategy
            {
                return false;
            }
            i += 1;
        }
    }

    /*
     * For indexes other than PK and REPLICA IDENTITY, we need to match the
     * local and remote tuples.  The equality routine tuples_equal() cannot
     * accept a data type where the type cache cannot provide an equality
     * operator.
     */
    {
        let mut i: c_int = 0;
        while i < (*(*idxrel).rd_att).natts {
            let typentry: *mut TypeCacheEntry;

            typentry = lookup_type_cache(
                (*TupleDescAttr((*idxrel).rd_att, i)).atttypid,
                TYPECACHE_EQ_OPR_FINFO as c_int,
            );
            if !OidIsValid((*typentry).eq_opr_finfo.fn_oid) {
                return false;
            }
            i += 1;
        }
    }

    /* The leftmost index field must not be an expression */
    keycol = *(*(*idxrel).rd_index).indkey.values.as_ptr();
    if !AttributeNumberIsValid(keycol) {
        return false;
    }

    /*
     * And the leftmost index field must reference the remote relation column.
     * This is because if it doesn't, the sequential scan is favorable over
     * index scan in most cases.
     */
    if (*attrmap).maplen <= AttrNumberGetAttrOffset(keycol)
        || *(*attrmap)
            .attnums
            .offset(AttrNumberGetAttrOffset(keycol) as isize)
            < 0
    {
        return false;
    }

    /*
     * The given index access method must implement "amgettuple", which will
     * be used later to fetch the tuples.  See RelationFindReplTupleByIndex().
     */
    if (*GetIndexAmRoutineByAmId((*(*idxrel).rd_rel).relam, false))
        .amgettuple
        .is_none()
    {
        return false;
    }

    true
}

/*
 * Return the OID of the replica identity index if one is defined;
 * the OID of the PK if one exists and is not deferrable;
 * otherwise, InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetRelationIdentityOrPK(rel: Relation) -> Oid {
    let mut idxoid: Oid;

    idxoid = RelationGetReplicaIndex(rel);

    if !OidIsValid(idxoid) {
        idxoid = RelationGetPrimaryKeyIndex(rel, false);
    }

    idxoid
}

/*
 * Returns the index oid if we can use an index for subscriber. Otherwise,
 * returns InvalidOid.
 *
 * '*idxisreplident' is true if the returned index is the relation's replica
 * identity or primary key, and false otherwise.
 */
unsafe fn FindLogicalRepLocalIndex(
    localrel: Relation,
    remoterel: *mut LogicalRepRelation,
    attrMap: *mut AttrMap,
    idxisreplident: *mut bool,
) -> Oid {
    let idxoid: Oid;

    *idxisreplident = false;

    /*
     * We never need index oid for partitioned tables, always rely on leaf
     * partition's index.
     */
    if (*(*localrel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        return InvalidOid;
    }

    /*
     * Simple case, we already have a primary key or a replica identity index.
     */
    idxoid = GetRelationIdentityOrPK(localrel);
    if OidIsValid(idxoid) {
        *idxisreplident = true;
        return idxoid;
    }

    if (*remoterel).replident == REPLICA_IDENTITY_FULL as c_char {
        /*
         * We are looking for one more opportunity for using an index. If
         * there are any indexes defined on the local relation, try to pick a
         * suitable index.
         *
         * The index selection safely assumes that all the columns are going
         * to be available for the index scan given that remote relation has
         * replica identity full.
         *
         * Note that we are not using the planner to find the cheapest method
         * to scan the relation as that would require us to either use lower
         * level planner functions which would be a maintenance burden in the
         * long run or use the full-fledged planner which could cause
         * overhead.
         */
        return FindUsableIndexForReplicaIdentityFull(localrel, attrMap);
    }

    InvalidOid
}

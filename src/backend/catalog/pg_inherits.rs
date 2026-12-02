/*-------------------------------------------------------------------------
 *
 * pg_inherits.rs
 *	  routines to support manipulation of the pg_inherits relation
 *
 * Note: currently, this module mostly contains inquiry functions; actual
 * creation and deletion of pg_inherits entries is mostly done in tablecmds.c.
 * Perhaps someday that code should be moved here, but it'd have to be
 * disentangled from other stuff such as pg_depend updates.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_inherits.rs
 *
 * Ported from pg_inherits.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(find_inheritance_children(_, _));
pg_check_decl!(find_inheritance_children_extended(_, _, _, _, _));
pg_check_decl!(find_all_inheritors(_, _, _));
pg_check_decl!(has_subclass(_));
pg_check_decl!(has_superclass(_));
pg_check_decl!(typeInheritsFrom(_, _));
pg_check_decl!(StoreSingleInheritance(_, _, _));
pg_check_decl!(DeleteInheritsTuple(_, _, _, _));
pg_check_decl!(PartitionHasPendingDetach(_));

/*
 * Entry of a hash table used in find_all_inheritors. See below.
 */
#[repr(C)]
struct SeenRelsEntry {
    rel_id: Oid,       /* relation oid */
    list_index: c_int, /* its position in output list(s) */
}

/* sizeof and offsetof from the C (a test program against the oracle's headers) */
const _: () = {
    assert!(size_of::<SeenRelsEntry>() == 8);
    assert!(core::mem::offset_of!(SeenRelsEntry, rel_id) == 0);
    assert!(core::mem::offset_of!(SeenRelsEntry, list_index) == 4);
};

/*
 * find_inheritance_children
 *
 * Returns a list containing the OIDs of all relations which
 * inherit *directly* from the relation with OID 'parentrelId'.
 *
 * The specified lock type is acquired on each child relation (but not on the
 * given rel; caller should already have locked it).  If lockmode is NoLock
 * then no locks are acquired, but caller must beware of race conditions
 * against possible DROPs of child relations.
 *
 * Partitions marked as being detached are omitted; see
 * find_inheritance_children_extended for details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_inheritance_children(
    parentrelId: Oid,
    lockmode: LOCKMODE,
) -> *mut List {
    find_inheritance_children_extended(parentrelId, true, lockmode, null_mut(), null_mut())
}

/*
 * find_inheritance_children_extended
 *
 * As find_inheritance_children, with more options regarding detached
 * partitions.
 *
 * If a partition's pg_inherits row is marked "detach pending",
 * *detached_exist (if not null) is set true.
 *
 * If omit_detached is true and there is an active snapshot (not the same as
 * the catalog snapshot used to scan pg_inherits!) and a pg_inherits tuple
 * marked "detach pending" is visible to that snapshot, then that partition is
 * omitted from the output list.  This makes partitions invisible depending on
 * whether the transaction that marked those partitions as detached appears
 * committed to the active snapshot.  In addition, *detached_xmin (if not null)
 * is set to the xmin of the row of the detached partition.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_inheritance_children_extended(
    parentrelId: Oid,
    omit_detached: bool,
    lockmode: LOCKMODE,
    detached_exist: *mut bool,
    detached_xmin: *mut TransactionId,
) -> *mut List {
    pg_func!(find_inheritance_children_extended);
    let mut list: *mut List = NIL;
    let relation: Relation;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let mut inheritsTuple: HeapTuple;
    let mut inhrelid: Oid;
    let mut oidarr: *mut Oid;
    let mut maxoids: c_int;
    let mut numoids: c_int;
    let mut i: c_int;

    /*
     * Can skip the scan if pg_class shows the relation has never had a
     * subclass.
     */
    if !has_subclass(parentrelId) {
        return NIL;
    }

    /*
     * Scan pg_inherits and build a working array of subclass OIDs.
     */
    maxoids = 32;
    oidarr = palloc((maxoids as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    numoids = 0;

    relation = table_open(InheritsRelationId as Oid, AccessShareLock as LOCKMODE);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_inherits_inhparent as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(parentrelId),
    );

    scan = systable_beginscan(
        relation,
        InheritsParentIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        inheritsTuple = systable_getnext(scan);
        if inheritsTuple.is_null() {
            break;
        }

        /*
         * Cope with partitions concurrently being detached.  When we see a
         * partition marked "detach pending", we omit it from the returned set
         * of visible partitions if caller requested that and the tuple's xmin
         * does not appear in progress to the active snapshot.  (If there's no
         * active snapshot set, that means we're not running a user query, so
         * it's OK to always include detached partitions in that case; if the
         * xmin is still running to the active snapshot, then the partition
         * has not been detached yet and so we include it.)
         *
         * The reason for this hack is that we want to avoid seeing the
         * partition as alive in RI queries during REPEATABLE READ or
         * SERIALIZABLE transactions: such queries use a different snapshot
         * than the one used by regular (user) queries.
         */
        if (*(GETSTRUCT(inheritsTuple) as Form_pg_inherits)).inhdetachpending {
            if !detached_exist.is_null() {
                *detached_exist = true;
            }

            if omit_detached && ActiveSnapshotSet() {
                let xmin: TransactionId;
                let snap: Snapshot;

                xmin = HeapTupleHeaderGetXmin((*inheritsTuple).t_data);
                snap = GetActiveSnapshot();

                if !XidInMVCCSnapshot(xmin, snap) {
                    if !detached_xmin.is_null() {
                        /*
                         * Two detached partitions should not occur (see
                         * checks in MarkInheritDetached), but if they do,
                         * track the newer of the two.  Make sure to warn the
                         * user, so that they can clean up.  Since this is
                         * just a cross-check against potentially corrupt
                         * catalogs, we don't make it a full-fledged error
                         * message.
                         */
                        if *detached_xmin != InvalidTransactionId {
                            elog!(
                                WARNING,
                                "more than one partition pending detach found for table with OID %u",
                                parentrelId
                            );
                            if TransactionIdFollows(xmin, *detached_xmin) {
                                *detached_xmin = xmin;
                            }
                        } else {
                            *detached_xmin = xmin;
                        }
                    }

                    /* Don't add the partition to the output list */
                    continue;
                }
            }
        }

        inhrelid = (*(GETSTRUCT(inheritsTuple) as Form_pg_inherits)).inhrelid;
        if numoids >= maxoids {
            maxoids = maxoids.wrapping_mul(2);
            oidarr = repalloc(
                oidarr as *mut c_void,
                (maxoids as Size).wrapping_mul(size_of::<Oid>()),
            ) as *mut Oid;
        }
        *oidarr.offset(numoids as isize) = inhrelid;
        numoids += 1;
    }

    systable_endscan(scan);

    table_close(relation, AccessShareLock as LOCKMODE);

    /*
     * If we found more than one child, sort them by OID.  This ensures
     * reasonably consistent behavior regardless of the vagaries of an
     * indexscan.  This is important since we need to be sure all backends
     * lock children in the same order to avoid needless deadlocks.
     */
    if numoids > 1 {
        qsort(oidarr, numoids as usize, size_of::<Oid>(), oid_cmp);
    }

    /*
     * Acquire locks and build the result list.
     */
    i = 0;
    while i < numoids {
        inhrelid = *oidarr.offset(i as isize);

        if lockmode != NoLock as LOCKMODE {
            /* Get the lock to synchronize against concurrent drop */
            LockRelationOid(inhrelid, lockmode);

            /*
             * Now that we have the lock, double-check to see if the relation
             * really exists or not.  If not, assume it was dropped while we
             * waited to acquire lock, and ignore it.
             */
            if !SearchSysCacheExists1(RELOID, ObjectIdGetDatum(inhrelid)) {
                /* Release useless lock */
                UnlockRelationOid(inhrelid, lockmode);
                /* And ignore this relation */
                i += 1;
                continue;
            }
        }

        list = lappend_oid(list, inhrelid);
        i += 1;
    }

    pfree(oidarr as *mut c_void);

    list
}

/*
 * find_all_inheritors -
 *		Returns a list of relation OIDs including the given rel plus
 *		all relations that inherit from it, directly or indirectly.
 *		Optionally, it also returns the number of parents found for
 *		each such relation within the inheritance tree rooted at the
 *		given rel.
 *
 * The specified lock type is acquired on all child relations (but not on the
 * given rel; caller should already have locked it).  If lockmode is NoLock
 * then no locks are acquired, but caller must beware of race conditions
 * against possible DROPs of child relations.
 *
 * NB - No current callers of this routine are interested in children being
 * concurrently detached, so there's no provision to include them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_all_inheritors(
    parentrelId: Oid,
    lockmode: LOCKMODE,
    numparents: *mut *mut List,
) -> *mut List {
    /* hash table for O(1) rel_oid -> rel_numparents cell lookup */
    let seen_rels: *mut HTAB;
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();
    let mut rels_list: *mut List;
    let mut rel_numparents: *mut List;
    let mut l: *mut ListCell;

    (*ctl.as_mut_ptr()).keysize = size_of::<Oid>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<SeenRelsEntry>();
    (*ctl.as_mut_ptr()).hcxt = CurrentMemoryContext;

    seen_rels = hash_create(
        c"find_all_inheritors temporary table".as_ptr(),
        32, /* start small and extend */
        ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );

    /*
     * We build a list starting with the given rel and adding all direct and
     * indirect children.  We can use a single list as both the record of
     * already-found rels and the agenda of rels yet to be scanned for more
     * children.  This is a bit tricky but works because the foreach() macro
     * doesn't fetch the next list element until the bottom of the loop.  Note
     * that we can't keep pointers into the output lists; but an index is
     * sufficient.
     */
    rels_list = list_make1_oid(parentrelId);
    rel_numparents = list_make1_int(0);

    foreach!(l, rels_list, {
        let currentrel: Oid = lfirst_oid(l);
        let currentchildren: *mut List;
        let mut lc: *mut ListCell;

        /* Get the direct children of this rel */
        currentchildren = find_inheritance_children(currentrel, lockmode);

        /*
         * Add to the queue only those children not already seen. This avoids
         * making duplicate entries in case of multiple inheritance paths from
         * the same parent.  (It'll also keep us from getting into an infinite
         * loop, though theoretically there can't be any cycles in the
         * inheritance graph anyway.)
         */
        foreach!(lc, currentchildren, {
            let child_oid: Oid = lfirst_oid(lc);
            let mut found: bool = false;
            let hash_entry: *mut SeenRelsEntry;

            hash_entry = hash_search(
                seen_rels,
                (&raw const child_oid).cast::<c_void>(),
                HASH_ENTER,
                &raw mut found,
            ) as *mut SeenRelsEntry;
            if found {
                /* if the rel is already there, bump number-of-parents counter */
                let numparents_cell: *mut ListCell;

                numparents_cell = list_nth_cell(rel_numparents, (*hash_entry).list_index);
                *lfirst_int(numparents_cell) += 1;
            } else {
                /* if it's not there, add it. expect 1 parent, initially. */
                (*hash_entry).list_index = list_length(rels_list);
                rels_list = lappend_oid(rels_list, child_oid);
                rel_numparents = lappend_int(rel_numparents, 1);
            }
        });
    });

    if !numparents.is_null() {
        *numparents = rel_numparents;
    } else {
        list_free(rel_numparents);
    }

    hash_destroy(seen_rels);

    rels_list
}

/*
 * has_subclass - does this relation have any children?
 *
 * In the current implementation, has_subclass returns whether a
 * particular class *might* have a subclass. It will not return the
 * correct result if a class had a subclass which was later dropped.
 * This is because relhassubclass in pg_class is not updated immediately
 * when a subclass is dropped, primarily because of concurrency concerns.
 *
 * Currently has_subclass is only used as an efficiency hack to skip
 * unnecessary inheritance searches, so this is OK.  Note that ANALYZE
 * on a childless table will clean up the obsolete relhassubclass flag.
 *
 * Although this doesn't actually touch pg_inherits, it seems reasonable
 * to keep it here since it's normally used with the other routines here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_subclass(relationId: Oid) -> bool {
    pg_func!(has_subclass);
    let tuple: HeapTuple;
    let result: bool;

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(relationId));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for relation %u", relationId);
    }

    result = (*(GETSTRUCT(tuple) as Form_pg_class)).relhassubclass;
    ReleaseSysCache(tuple);
    result
}

/*
 * has_superclass - does this relation inherit from another?
 *
 * Unlike has_subclass, this can be relied on to give an accurate answer.
 * However, the caller must hold a lock on the given relation so that it
 * can't be concurrently added to or removed from an inheritance hierarchy.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_superclass(relationId: Oid) -> bool {
    let catalog: Relation;
    let scan: SysScanDesc;
    let mut skey = MaybeUninit::<ScanKeyData>::uninit();
    let result: bool;

    catalog = table_open(InheritsRelationId as Oid, AccessShareLock as LOCKMODE);
    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_inherits_inhrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relationId),
    );
    scan = systable_beginscan(
        catalog,
        InheritsRelidSeqnoIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );
    result = HeapTupleIsValid(systable_getnext(scan));
    systable_endscan(scan);
    table_close(catalog, AccessShareLock as LOCKMODE);

    result
}

/*
 * Given two type OIDs, determine whether the first is a complex type
 * (class type) that inherits from the second.
 *
 * This essentially asks whether the first type is guaranteed to be coercible
 * to the second.  Therefore, we allow the first type to be a domain over a
 * complex type that inherits from the second; that creates no difficulties.
 * But the second type cannot be a domain.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typeInheritsFrom(subclassTypeId: Oid, superclassTypeId: Oid) -> bool {
    let mut result: bool = false;
    let subclassRelid: Oid;
    let superclassRelid: Oid;
    let inhrel: Relation;
    let mut visited: *mut List;
    let mut queue: *mut List;
    let mut queue_item: *mut ListCell;

    /* We need to work with the associated relation OIDs */
    subclassRelid = typeOrDomainTypeRelid(subclassTypeId);
    if subclassRelid == InvalidOid {
        return false; /* not a complex type or domain over one */
    }
    superclassRelid = typeidTypeRelid(superclassTypeId);
    if superclassRelid == InvalidOid {
        return false; /* not a complex type */
    }

    /* No point in searching if the superclass has no subclasses */
    if !has_subclass(superclassRelid) {
        return false;
    }

    /*
     * Begin the search at the relation itself, so add its relid to the queue.
     */
    queue = list_make1_oid(subclassRelid);
    visited = NIL;

    inhrel = table_open(InheritsRelationId as Oid, AccessShareLock as LOCKMODE);

    /*
     * Use queue to do a breadth-first traversal of the inheritance graph from
     * the relid supplied up to the root.  Notice that we append to the queue
     * inside the loop --- this is okay because the foreach() macro doesn't
     * advance queue_item until the next loop iteration begins.
     */
    foreach!(queue_item, queue, {
        let this_relid: Oid = lfirst_oid(queue_item);
        let mut skey = MaybeUninit::<ScanKeyData>::uninit();
        let inhscan: SysScanDesc;
        let mut inhtup: HeapTuple;

        /*
         * If we've seen this relid already, skip it.  This avoids extra work
         * in multiple-inheritance scenarios, and also protects us from an
         * infinite loop in case there is a cycle in pg_inherits (though
         * theoretically that shouldn't happen).
         */
        if list_member_oid(visited, this_relid) {
            continue;
        }

        /*
         * Okay, this is a not-yet-seen relid. Add it to the list of
         * already-visited OIDs, then find all the types this relid inherits
         * from and add them to the queue.
         */
        visited = lappend_oid(visited, this_relid);

        ScanKeyInit(
            skey.as_mut_ptr(),
            Anum_pg_inherits_inhrelid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(this_relid),
        );

        inhscan = systable_beginscan(
            inhrel,
            InheritsRelidSeqnoIndexId as Oid,
            true,
            null_mut(),
            1,
            skey.as_mut_ptr(),
        );

        loop {
            inhtup = systable_getnext(inhscan);
            if inhtup.is_null() {
                break;
            }
            let inh: Form_pg_inherits = GETSTRUCT(inhtup) as Form_pg_inherits;
            let inhparent: Oid = (*inh).inhparent;

            /* If this is the target superclass, we're done */
            if inhparent == superclassRelid {
                result = true;
                break;
            }

            /* Else add to queue */
            queue = lappend_oid(queue, inhparent);
        }

        systable_endscan(inhscan);

        if result {
            break;
        }
    });

    /* clean up ... */
    table_close(inhrel, AccessShareLock as LOCKMODE);

    list_free(visited);
    list_free(queue);

    result
}

/*
 * Create a single pg_inherits row with the given data
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StoreSingleInheritance(relationId: Oid, parentOid: Oid, seqNumber: int32) {
    /* uninitialized in the C; every element is assigned below */
    let mut values: [Datum; Natts_pg_inherits as usize] = [0; Natts_pg_inherits as usize];
    /* uninitialized in the C; the memset below sets it */
    let mut nulls: [bool; Natts_pg_inherits as usize] = [false; Natts_pg_inherits as usize];
    let tuple: HeapTuple;
    let inhRelation: Relation;

    inhRelation = table_open(InheritsRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /*
     * Make the pg_inherits entry
     */
    values[(Anum_pg_inherits_inhrelid - 1) as usize] = ObjectIdGetDatum(relationId);
    values[(Anum_pg_inherits_inhparent - 1) as usize] = ObjectIdGetDatum(parentOid);
    values[(Anum_pg_inherits_inhseqno - 1) as usize] = Int32GetDatum(seqNumber);
    values[(Anum_pg_inherits_inhdetachpending - 1) as usize] = BoolGetDatum(false);

    memset(nulls.as_mut_ptr() as *mut c_void, 0, size_of_val(&nulls));

    tuple = heap_form_tuple(
        RelationGetDescr(inhRelation),
        values.as_ptr(),
        nulls.as_ptr(),
    );

    CatalogTupleInsert(inhRelation, tuple);

    heap_freetuple(tuple);

    table_close(inhRelation, RowExclusiveLock as LOCKMODE);
}

/*
 * DeleteInheritsTuple
 *
 * Delete pg_inherits tuples with the given inhrelid.  inhparent may be given
 * as InvalidOid, in which case all tuples matching inhrelid are deleted;
 * otherwise only delete tuples with the specified inhparent.
 *
 * expect_detach_pending is the expected state of the inhdetachpending flag.
 * If the catalog row does not match that state, an error is raised.
 *
 * childname is the partition name, if a table; pass NULL for regular
 * inheritance or when working with other relation kinds.
 *
 * Returns whether at least one row was deleted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DeleteInheritsTuple(
    inhrelid: Oid,
    inhparent: Oid,
    expect_detach_pending: bool,
    childname: *const c_char,
) -> bool {
    pg_func!(DeleteInheritsTuple);
    let mut found: bool = false;
    let catalogRelation: Relation;
    let mut key = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let mut inheritsTuple: HeapTuple;

    /*
     * Find pg_inherits entries by inhrelid.
     */
    catalogRelation = table_open(InheritsRelationId as Oid, RowExclusiveLock as LOCKMODE);
    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_inherits_inhrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(inhrelid),
    );
    scan = systable_beginscan(
        catalogRelation,
        InheritsRelidSeqnoIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );

    loop {
        inheritsTuple = systable_getnext(scan);
        if !HeapTupleIsValid(inheritsTuple) {
            break;
        }
        let parent: Oid;

        /* Compare inhparent if it was given, and do the actual deletion. */
        parent = (*(GETSTRUCT(inheritsTuple) as Form_pg_inherits)).inhparent;
        if !OidIsValid(inhparent) || parent == inhparent {
            let detach_pending: bool;

            detach_pending = (*(GETSTRUCT(inheritsTuple) as Form_pg_inherits)).inhdetachpending;

            /*
             * Raise error depending on state.  This should only happen for
             * partitions, but we have no way to cross-check.
             */
            if detach_pending && !expect_detach_pending {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "cannot detach partition \"%s\"",
                        if !childname.is_null() {
                            childname
                        } else {
                            c"unknown relation".as_ptr()
                        }
                    ),
                    errdetail!(
                        "The partition is being detached concurrently or has an unfinished detach."
                    ),
                    errhint!(
                        "Use ALTER TABLE ... DETACH PARTITION ... FINALIZE to complete the pending detach operation."
                    )
                );
            }
            if !detach_pending && expect_detach_pending {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "cannot complete detaching partition \"%s\"",
                        if !childname.is_null() {
                            childname
                        } else {
                            c"unknown relation".as_ptr()
                        }
                    ),
                    errdetail!("There's no pending concurrent detach.")
                );
            }

            CatalogTupleDelete(catalogRelation, &raw mut (*inheritsTuple).t_self);
            found = true;
        }
    }

    /* Done */
    systable_endscan(scan);
    table_close(catalogRelation, RowExclusiveLock as LOCKMODE);

    found
}

/*
 * Return whether the pg_inherits tuple for a partition has the "detach
 * pending" flag set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PartitionHasPendingDetach(partoid: Oid) -> bool {
    pg_func!(PartitionHasPendingDetach);
    let catalogRelation: Relation;
    let mut key = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let inheritsTuple: HeapTuple;

    /* We don't have a good way to verify it is in fact a partition */

    /*
     * Find the pg_inherits entry by inhrelid.  (There should only be one.)
     */
    catalogRelation = table_open(InheritsRelationId as Oid, RowExclusiveLock as LOCKMODE);
    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_inherits_inhrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(partoid),
    );
    scan = systable_beginscan(
        catalogRelation,
        InheritsRelidSeqnoIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );

    /* while (...): the body always returns, so this runs at most once */
    inheritsTuple = systable_getnext(scan);
    if HeapTupleIsValid(inheritsTuple) {
        let detached: bool;

        detached = (*(GETSTRUCT(inheritsTuple) as Form_pg_inherits)).inhdetachpending;

        /* Done */
        systable_endscan(scan);
        table_close(catalogRelation, RowExclusiveLock as LOCKMODE);

        return detached;
    }

    elog!(ERROR, "relation %u is not a partition", partoid);
}

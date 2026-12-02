/*-------------------------------------------------------------------------
 *
 * partdesc.rs
 *		Support routines for manipulating partition descriptors
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *		  src/backend/partitioning/partdesc.rs
 *
 * Ported from partdesc.c.
 *
 * Port notes.
 *
 * partdefs.h declares PartitionDirectoryData as an incomplete type, which
 * the bindings carry as the opaque pg_sys::PartitionDirectoryData.  The
 * definition here is a type of its own that shadows it in this file; the
 * exported functions take and return pg_sys::PartitionDirectory, as their
 * declarations say, and convert the pointer on the way in or out.
 *
 * The "goto retry" of RelationBuildPartitionDesc() is a labelled loop: the
 * jump is a `continue 'retry`, and the body ends with a `break`.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(RelationGetPartitionDesc(_, _));
pg_check_decl!(CreatePartitionDirectory(_, _));
pg_check_decl!(PartitionDirectoryLookup(_, _));
pg_check_decl!(DestroyPartitionDirectory(_));
pg_check_decl!(get_default_oid_from_partdesc(_));

#[repr(C)]
struct PartitionDirectoryData {
    pdir_mcxt: MemoryContext,
    pdir_hash: *mut HTAB,
    omit_detached: bool,
}

type PartitionDirectory = *mut PartitionDirectoryData;

#[repr(C)]
struct PartitionDirectoryEntry {
    reloid: Oid,
    rel: Relation,
    pd: PartitionDesc,
}

/* sizes and offsets of the private structs, as the C compiler lays them out */
const _: () = {
    assert!(size_of::<PartitionDirectoryData>() == 24);
    assert!(offset_of!(PartitionDirectoryData, pdir_mcxt) == 0);
    assert!(offset_of!(PartitionDirectoryData, pdir_hash) == 8);
    assert!(offset_of!(PartitionDirectoryData, omit_detached) == 16);
    assert!(size_of::<PartitionDirectoryEntry>() == 24);
    assert!(offset_of!(PartitionDirectoryEntry, reloid) == 0);
    assert!(offset_of!(PartitionDirectoryEntry, rel) == 8);
    assert!(offset_of!(PartitionDirectoryEntry, pd) == 16);
};

/*
 * RelationGetPartitionDesc -- get partition descriptor, if relation is partitioned
 *
 * We keep two partdescs in relcache: rd_partdesc includes all partitions
 * (even those being concurrently marked detached), while rd_partdesc_nodetached
 * omits (some of) those.  We store the pg_inherits.xmin value for the latter,
 * to determine whether it can be validly reused in each case, since that
 * depends on the active snapshot.
 *
 * Note: we arrange for partition descriptors to not get freed until the
 * relcache entry's refcount goes to zero (see hacks in RelationClose,
 * RelationClearRelation, and RelationBuildPartitionDesc).  Therefore, even
 * though we hand back a direct pointer into the relcache entry, it's safe
 * for callers to continue to use that pointer as long as (a) they hold the
 * relation open, and (b) they hold a relation lock strong enough to ensure
 * that the data doesn't become stale.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationGetPartitionDesc(
    rel: Relation,
    omit_detached: bool,
) -> PartitionDesc {
    Assert!((*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char);

    /*
     * If relcache has a partition descriptor, use that.  However, we can only
     * do so when we are asked to include all partitions including detached;
     * and also when we know that there are no detached partitions.
     *
     * If there is no active snapshot, detached partitions aren't omitted
     * either, so we can use the cached descriptor too in that case.
     */
    if likely(
        !(*rel).rd_partdesc.is_null()
            && (!(*(*rel).rd_partdesc).detached_exist || !omit_detached || !ActiveSnapshotSet()),
    ) {
        return (*rel).rd_partdesc;
    }

    /*
     * If we're asked to omit detached partitions, we may be able to use a
     * cached descriptor too.  We determine that based on the pg_inherits.xmin
     * that was saved alongside that descriptor: if the xmin that was not in
     * progress for that active snapshot is also not in progress for the
     * current active snapshot, then we can use it.  Otherwise build one from
     * scratch.
     */
    if omit_detached && !(*rel).rd_partdesc_nodetached.is_null() && ActiveSnapshotSet() {
        let activesnap: Snapshot;

        Assert!(TransactionIdIsValid((*rel).rd_partdesc_nodetached_xmin));
        activesnap = GetActiveSnapshot();

        if !XidInMVCCSnapshot((*rel).rd_partdesc_nodetached_xmin, activesnap) {
            return (*rel).rd_partdesc_nodetached;
        }
    }

    RelationBuildPartitionDesc(rel, omit_detached)
}

/*
 * RelationBuildPartitionDesc
 *		Form rel's partition descriptor, and store in relcache entry
 *
 * Partition descriptor is a complex structure; to avoid complicated logic to
 * free individual elements whenever the relcache entry is flushed, we give it
 * its own memory context, a child of CacheMemoryContext, which can easily be
 * deleted on its own.  To avoid leaking memory in that context in case of an
 * error partway through this function, the context is initially created as a
 * child of CurTransactionContext and only re-parented to CacheMemoryContext
 * at the end, when no further errors are possible.  Also, we don't make this
 * context the current context except in very brief code sections, out of fear
 * that some of our callees allocate memory on their own which would be leaked
 * permanently.
 *
 * As a special case, partition descriptors that are requested to omit
 * partitions being detached (and which contain such partitions) are transient
 * and are not associated with the relcache entry.  Such descriptors only last
 * through the requesting Portal, so we use the corresponding memory context
 * for them.
 */
unsafe fn RelationBuildPartitionDesc(rel: Relation, omit_detached: bool) -> PartitionDesc {
    pg_func!(RelationBuildPartitionDesc);

    let partdesc: PartitionDesc;
    let mut boundinfo: PartitionBoundInfo = null_mut();
    let mut inhoids: *mut List;
    let mut boundspecs: *mut *mut PartitionBoundSpec = null_mut();
    let mut oids: *mut Oid = null_mut();
    let mut is_leaf: *mut bool = null_mut();
    let mut detached_exist: bool;
    let is_omit: bool;
    let mut detached_xmin: TransactionId;
    let mut cell: *mut ListCell;
    let mut i: c_int;
    let mut nparts: c_int;
    let mut retried: bool = false;
    let key: PartitionKey = RelationGetPartitionKey(rel);
    let new_pdcxt: MemoryContext;
    let oldcxt: MemoryContext;
    let mut mapping: *mut c_int = null_mut(); /* uninitialized in the C */

    'retry: loop {
        /*
         * Get partition oids from pg_inherits.  This uses a single snapshot to
         * fetch the list of children, so while more children may be getting added
         * or removed concurrently, whatever this function returns will be
         * accurate as of some well-defined point in time.
         */
        detached_exist = false;
        detached_xmin = InvalidTransactionId;
        inhoids = find_inheritance_children_extended(
            RelationGetRelid(rel),
            omit_detached,
            NoLock,
            &raw mut detached_exist,
            &raw mut detached_xmin,
        );

        nparts = list_length(inhoids);

        /* Allocate working arrays for OIDs, leaf flags, and boundspecs. */
        if nparts > 0 {
            oids = palloc((nparts as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
            is_leaf = palloc((nparts as Size).wrapping_mul(size_of::<bool>())) as *mut bool;
            boundspecs = palloc((nparts as Size).wrapping_mul(size_of::<*mut PartitionBoundSpec>()))
                as *mut *mut PartitionBoundSpec;
        }

        /* Collect bound spec nodes for each partition. */
        i = 0;
        foreach!(cell, inhoids, {
            let inhrelid: Oid = lfirst_oid(cell);
            let mut tuple: HeapTuple;
            let mut boundspec: *mut PartitionBoundSpec = null_mut();

            /* Try fetching the tuple from the catcache, for speed. */
            tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(inhrelid));
            if HeapTupleIsValid(tuple) {
                let datum: Datum;
                let mut isnull: bool = false;

                datum = SysCacheGetAttr(
                    RELOID,
                    tuple,
                    Anum_pg_class_relpartbound as AttrNumber,
                    &raw mut isnull,
                );
                if !isnull {
                    boundspec = stringToNode(TextDatumGetCString(datum)) as *mut PartitionBoundSpec;
                }
                ReleaseSysCache(tuple);
            }

            /*
             * Two problems are possible here.  First, a concurrent ATTACH
             * PARTITION might be in the process of adding a new partition, but
             * the syscache doesn't have it, or its copy of it does not yet have
             * its relpartbound set.  We cannot just AcceptInvalidationMessages(),
             * because the other process might have already removed itself from
             * the ProcArray but not yet added its invalidation messages to the
             * shared queue.  We solve this problem by reading pg_class directly
             * for the desired tuple.
             *
             * If the partition recently detached is also dropped, we get no tuple
             * from the scan.  In that case, we also retry, and next time through
             * here, we don't see that partition anymore.
             *
             * The other problem is that DETACH CONCURRENTLY is in the process of
             * removing a partition, which happens in two steps: first it marks it
             * as "detach pending", commits, then unsets relpartbound.  If
             * find_inheritance_children_extended included that partition but we
             * below we see that DETACH CONCURRENTLY has reset relpartbound for
             * it, we'd see an inconsistent view.  (The inconsistency is seen
             * because table_open below reads invalidation messages.)  We protect
             * against this by retrying find_inheritance_children_extended().
             */
            if boundspec.is_null() {
                let pg_class: Relation;
                let scan: SysScanDesc;
                let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();

                pg_class = table_open(RelationRelationId as Oid, AccessShareLock);
                ScanKeyInit(
                    key.as_mut_ptr().cast::<ScanKeyData>(),
                    Anum_pg_class_oid as AttrNumber,
                    BTEqualStrategyNumber as StrategyNumber,
                    F_OIDEQ as RegProcedure,
                    ObjectIdGetDatum(inhrelid),
                );
                scan = systable_beginscan(
                    pg_class,
                    ClassOidIndexId as Oid,
                    true,
                    null_mut(),
                    1,
                    key.as_mut_ptr().cast::<ScanKeyData>(),
                );

                /*
                 * We could get one tuple from the scan (the normal case), or zero
                 * tuples if the table has been dropped meanwhile.
                 */
                tuple = systable_getnext(scan);
                if HeapTupleIsValid(tuple) {
                    let datum: Datum;
                    let mut isnull: bool = false;

                    datum = heap_getattr(
                        tuple,
                        Anum_pg_class_relpartbound as c_int,
                        RelationGetDescr(pg_class),
                        &raw mut isnull,
                    );
                    if !isnull {
                        boundspec =
                            stringToNode(TextDatumGetCString(datum)) as *mut PartitionBoundSpec;
                    }
                }
                systable_endscan(scan);
                table_close(pg_class, AccessShareLock);

                /*
                 * If we still don't get a relpartbound value (either because
                 * boundspec is null or because there was no tuple), then it must
                 * be because of DETACH CONCURRENTLY.  Restart from the top, as
                 * explained above.  We only do this once, for two reasons: first,
                 * only one DETACH CONCURRENTLY session could affect us at a time,
                 * since each of them would have to wait for the snapshot under
                 * which this is running; and second, to avoid possible infinite
                 * loops in case of catalog corruption.
                 *
                 * Note that the current memory context is short-lived enough, so
                 * we needn't worry about memory leaks here.
                 */
                if boundspec.is_null() && !retried {
                    AcceptInvalidationMessages();
                    retried = true;
                    continue 'retry;
                }
            }

            /* Sanity checks. */
            if boundspec.is_null() {
                elog!(ERROR, "missing relpartbound for relation %u", inhrelid);
            }
            if !IsA(boundspec, T_PartitionBoundSpec) {
                elog!(ERROR, "invalid relpartbound for relation %u", inhrelid);
            }

            /*
             * If the PartitionBoundSpec says this is the default partition, its
             * OID should match pg_partitioned_table.partdefid; if not, the
             * catalog is corrupt.
             */
            if (*boundspec).is_default {
                let partdefid: Oid;

                partdefid = get_default_partition_oid(RelationGetRelid(rel));
                if partdefid != inhrelid {
                    elog!(
                        ERROR,
                        "expected partdefid %u, but got %u",
                        inhrelid,
                        partdefid
                    );
                }
            }

            /* Save results. */
            *oids.offset(i as isize) = inhrelid;
            *is_leaf.offset(i as isize) =
                get_rel_relkind(inhrelid) != RELKIND_PARTITIONED_TABLE as c_char;
            *boundspecs.offset(i as isize) = boundspec;
            i += 1;
        });

        break;
    }

    /*
     * Create PartitionBoundInfo and mapping, working in the caller's context.
     * This could fail, but we haven't done any damage if so.
     */
    if nparts > 0 {
        boundinfo = partition_bounds_create(boundspecs, nparts, key, &raw mut mapping);
    }

    /*
     * Now build the actual relcache partition descriptor, copying all the
     * data into a new, small context.  As per above comment, we don't make
     * this a long-lived context until it's finished.
     */
    new_pdcxt = AllocSetContextCreate(
        CurTransactionContext,
        c"partition descriptor",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    MemoryContextCopyAndSetIdentifier(new_pdcxt, RelationGetRelationName(rel));

    partdesc =
        MemoryContextAllocZero(new_pdcxt, size_of::<PartitionDescData>()) as *mut PartitionDescData;
    (*partdesc).nparts = nparts;
    (*partdesc).detached_exist = detached_exist;
    /* If there are no partitions, the rest of the partdesc can stay zero */
    if nparts > 0 {
        oldcxt = MemoryContextSwitchTo(new_pdcxt);
        (*partdesc).boundinfo = partition_bounds_copy(boundinfo, key);

        /* Initialize caching fields for speeding up ExecFindPartition */
        (*partdesc).last_found_datum_index = -1;
        (*partdesc).last_found_part_index = -1;
        (*partdesc).last_found_count = 0;

        (*partdesc).oids = palloc((nparts as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
        (*partdesc).is_leaf = palloc((nparts as Size).wrapping_mul(size_of::<bool>())) as *mut bool;

        /*
         * Assign OIDs from the original array into mapped indexes of the
         * result array.  The order of OIDs in the former is defined by the
         * catalog scan that retrieved them, whereas that in the latter is
         * defined by canonicalized representation of the partition bounds.
         * Also save leaf-ness of each partition.
         */
        i = 0;
        while i < nparts {
            let index: c_int = *mapping.offset(i as isize);

            *(*partdesc).oids.offset(index as isize) = *oids.offset(i as isize);
            *(*partdesc).is_leaf.offset(index as isize) = *is_leaf.offset(i as isize);
            i += 1;
        }
        MemoryContextSwitchTo(oldcxt);
    }

    /*
     * Are we working with the partdesc that omits the detached partition, or
     * the one that includes it?
     *
     * Note that if a partition was found by the catalog's scan to have been
     * detached, but the pg_inherit tuple saying so was not visible to the
     * active snapshot (find_inheritance_children_extended will not have set
     * detached_xmin in that case), we consider there to be no "omittable"
     * detached partitions.
     */
    is_omit = omit_detached
        && detached_exist
        && ActiveSnapshotSet()
        && TransactionIdIsValid(detached_xmin);

    /*
     * We have a fully valid partdesc.  Reparent it so that it has the right
     * lifespan.
     */
    MemoryContextSetParent(new_pdcxt, CacheMemoryContext);

    /*
     * Store it into relcache.
     *
     * But first, a kluge: if there's an old context for this type of
     * descriptor, it contains an old partition descriptor that may still be
     * referenced somewhere.  Preserve it, while not leaking it, by
     * reattaching it as a child context of the new one.  Eventually it will
     * get dropped by either RelationClose or RelationClearRelation. (We keep
     * the regular partdesc in rd_pdcxt, and the partdesc-excluding-
     * detached-partitions in rd_pddcxt.)
     */
    if is_omit {
        if !(*rel).rd_pddcxt.is_null() {
            MemoryContextSetParent((*rel).rd_pddcxt, new_pdcxt);
        }
        (*rel).rd_pddcxt = new_pdcxt;
        (*rel).rd_partdesc_nodetached = partdesc;

        /*
         * For partdescs built excluding detached partitions, which we save
         * separately, we also record the pg_inherits.xmin of the detached
         * partition that was omitted; this informs a future potential user of
         * such a cached partdesc to only use it after cross-checking that the
         * xmin is indeed visible to the snapshot it is going to be working
         * with.
         */
        Assert!(TransactionIdIsValid(detached_xmin));
        (*rel).rd_partdesc_nodetached_xmin = detached_xmin;
    } else {
        if !(*rel).rd_pdcxt.is_null() {
            MemoryContextSetParent((*rel).rd_pdcxt, new_pdcxt);
        }
        (*rel).rd_pdcxt = new_pdcxt;
        (*rel).rd_partdesc = partdesc;
    }

    partdesc
}

/*
 * CreatePartitionDirectory
 *		Create a new partition directory object.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreatePartitionDirectory(
    mcxt: MemoryContext,
    omit_detached: bool,
) -> pg_sys::PartitionDirectory {
    let oldcontext: MemoryContext = MemoryContextSwitchTo(mcxt);
    let pdir: PartitionDirectory;
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();

    pdir = palloc_object::<PartitionDirectoryData>();
    (*pdir).pdir_mcxt = mcxt;

    (*ctl.as_mut_ptr()).keysize = size_of::<Oid>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<PartitionDirectoryEntry>();
    (*ctl.as_mut_ptr()).hcxt = mcxt;

    (*pdir).pdir_hash = hash_create(
        c"partition directory".as_ptr(),
        256,
        ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );
    (*pdir).omit_detached = omit_detached;

    MemoryContextSwitchTo(oldcontext);
    pdir as pg_sys::PartitionDirectory
}

/*
 * PartitionDirectoryLookup
 *		Look up the partition descriptor for a relation in the directory.
 *
 * The purpose of this function is to ensure that we get the same
 * PartitionDesc for each relation every time we look it up.  In the
 * face of concurrent DDL, different PartitionDescs may be constructed with
 * different views of the catalog state, but any single particular OID
 * will always get the same PartitionDesc for as long as the same
 * PartitionDirectory is used.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PartitionDirectoryLookup(
    pdir: pg_sys::PartitionDirectory,
    rel: Relation,
) -> PartitionDesc {
    let pdir: PartitionDirectory = pdir as PartitionDirectory;
    let pde: *mut PartitionDirectoryEntry;
    let relid: Oid = RelationGetRelid(rel);
    let mut found: bool = false;

    pde = hash_search(
        (*pdir).pdir_hash,
        &raw const relid as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut PartitionDirectoryEntry;
    if !found {
        /*
         * We must keep a reference count on the relation so that the
         * PartitionDesc to which we are pointing can't get destroyed.
         */
        RelationIncrementReferenceCount(rel);
        (*pde).rel = rel;
        (*pde).pd = RelationGetPartitionDesc(rel, (*pdir).omit_detached);
        Assert!(!(*pde).pd.is_null());
    }
    (*pde).pd
}

/*
 * DestroyPartitionDirectory
 *		Destroy a partition directory.
 *
 * Release the reference counts we're holding.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DestroyPartitionDirectory(pdir: pg_sys::PartitionDirectory) {
    let pdir: PartitionDirectory = pdir as PartitionDirectory;
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut pde: *mut PartitionDirectoryEntry;

    hash_seq_init(status.as_mut_ptr(), (*pdir).pdir_hash);
    loop {
        pde = hash_seq_search(status.as_mut_ptr()) as *mut PartitionDirectoryEntry;
        if pde.is_null() {
            break;
        }
        RelationDecrementReferenceCount((*pde).rel);
    }
}

/*
 * get_default_oid_from_partdesc
 *
 * Given a partition descriptor, return the OID of the default partition, if
 * one exists; else, return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_default_oid_from_partdesc(partdesc: PartitionDesc) -> Oid {
    if !partdesc.is_null()
        && !(*partdesc).boundinfo.is_null()
        && partition_bound_has_default((*partdesc).boundinfo)
    {
        return *(*partdesc)
            .oids
            .offset((*(*partdesc).boundinfo).default_index as isize);
    }

    InvalidOid
}

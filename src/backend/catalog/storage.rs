/*-------------------------------------------------------------------------
 *
 * storage.rs
 *	  code to create and destroy physical storage for relations
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/storage.rs
 *
 * Ported from storage.c.
 *
 * NOTES
 *	  Some of this code used to be in storage/smgr/smgr.c, and the
 *	  function names still reflect that.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(RelationCreateStorage(_, _, _));
pg_check_decl!(log_smgrcreate(_, _));
pg_check_decl!(RelationDropStorage(_));
pg_check_decl!(RelationPreserveStorage(_, _));
pg_check_decl!(RelationTruncate(_, _));
pg_check_decl!(RelationPreTruncate(_));
pg_check_decl!(RelationCopyStorage(_, _, _, _));
pg_check_decl!(RelFileLocatorSkippingWAL(_));
pg_check_decl!(EstimatePendingSyncsSpace());
pg_check_decl!(SerializePendingSyncs(_, _));
pg_check_decl!(RestorePendingSyncs(_));
pg_check_decl!(smgrDoPendingDeletes(_));
pg_check_decl!(smgrDoPendingSyncs(_, _));
pg_check_decl!(smgrGetPendingDeletes(_, _));
pg_check_decl!(PostPrepare_smgr());
pg_check_decl!(AtSubCommit_smgr());
pg_check_decl!(AtSubAbort_smgr());
pg_check_decl!(smgr_redo(_));

/* GUC variables */
#[unsafe(no_mangle)]
pub static mut wal_skip_threshold: c_int = 2048; /* in kilobytes */

/* the variable has the type catalog/storage.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::wal_skip_threshold,
            &raw mut wal_skip_threshold,
        ];
    }
};

/*
 * We keep a list of all relations (represented as RelFileLocator values)
 * that have been created or deleted in the current transaction.  When
 * a relation is created, we create the physical file immediately, but
 * remember it so that we can delete the file again if the current
 * transaction is aborted.  Conversely, a deletion request is NOT
 * executed immediately, but is just entered in the list.  When and if
 * the transaction commits, we can delete the physical file.
 *
 * To handle subtransactions, every entry is marked with its transaction
 * nesting level.  At subtransaction commit, we reassign the subtransaction's
 * entries to the parent nesting level.  At subtransaction abort, we can
 * immediately execute the abort-time actions for all entries of the current
 * nesting level.
 *
 * NOTE: the list is kept in TopMemoryContext to be sure it won't disappear
 * unbetimes.  It'd probably be OK to keep it in TopTransactionContext,
 * but I'm being paranoid.
 */

#[repr(C)]
struct PendingRelDelete {
    rlocator: RelFileLocator,    /* relation that may need to be deleted */
    procNumber: ProcNumber,      /* INVALID_PROC_NUMBER if not a temp rel */
    atCommit: bool,              /* T=delete at commit; F=delete at abort */
    nestLevel: c_int,            /* xact nesting level of request */
    next: *mut PendingRelDelete, /* linked-list link */
}

#[repr(C)]
struct PendingRelSync {
    rlocator: RelFileLocator,
    is_truncated: bool, /* Has the file experienced truncation? */
}

/* The C's layouts, from sizeof and offsetof on the C structs (arm64). */
const _: () = assert!(size_of::<PendingRelDelete>() == 32);
const _: () = assert!(offset_of!(PendingRelDelete, procNumber) == 12);
const _: () = assert!(offset_of!(PendingRelDelete, atCommit) == 16);
const _: () = assert!(offset_of!(PendingRelDelete, nestLevel) == 20);
const _: () = assert!(offset_of!(PendingRelDelete, next) == 24);
const _: () = assert!(size_of::<PendingRelSync>() == 16);
const _: () = assert!(offset_of!(PendingRelSync, is_truncated) == 12);

static mut pendingDeletes: *mut PendingRelDelete = null_mut(); /* head of linked list */
static mut pendingSyncHash: *mut HTAB = null_mut();

/*
 * AddPendingSync
 *		Queue an at-commit fsync.
 */
unsafe fn AddPendingSync(rlocator: *const RelFileLocator) {
    let pending: *mut PendingRelSync;
    let mut found: bool = false;

    /* create the hash if not yet */
    if pendingSyncHash.is_null() {
        let mut ctl: HASHCTL = core::mem::zeroed(); /* uninitialized in the C */

        ctl.keysize = size_of::<RelFileLocator>();
        ctl.entrysize = size_of::<PendingRelSync>();
        ctl.hcxt = TopTransactionContext;
        pendingSyncHash = hash_create(
            c"pending sync hash".as_ptr(),
            16,
            &raw const ctl,
            HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
        );
    }

    pending = hash_search(
        pendingSyncHash,
        rlocator as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut PendingRelSync;
    Assert!(!found);
    (*pending).is_truncated = false;
}

/*
 * RelationCreateStorage
 *		Create physical storage for a relation.
 *
 * Create the underlying disk file storage for the relation. This only
 * creates the main fork; additional forks are created lazily by the
 * modules that need them.
 *
 * This function is transactional. The creation is WAL-logged, and if the
 * transaction aborts later on, the storage will be destroyed.  A caller
 * that does not want the storage to be destroyed in case of an abort may
 * pass register_delete = false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationCreateStorage(
    rlocator: RelFileLocator,
    relpersistence: c_char,
    register_delete: bool,
) -> SMgrRelation {
    pg_func!(RelationCreateStorage);
    let srel: SMgrRelation;
    let procNumber: ProcNumber;
    let needs_wal: bool;

    Assert!(!IsInParallelMode()); /* couldn't update pendingSyncHash */

    match relpersistence as u8 {
        RELPERSISTENCE_TEMP => {
            procNumber = ProcNumberForTempRelations();
            needs_wal = false;
        }
        RELPERSISTENCE_UNLOGGED => {
            procNumber = INVALID_PROC_NUMBER;
            needs_wal = false;
        }
        RELPERSISTENCE_PERMANENT => {
            procNumber = INVALID_PROC_NUMBER;
            needs_wal = true;
        }
        _ => {
            elog!(ERROR, "invalid relpersistence: %c", relpersistence as c_int);
            /* return NULL; placate compiler */
        }
    }

    srel = smgropen(rlocator, procNumber);
    smgrcreate(srel, MAIN_FORKNUM, false);

    if needs_wal {
        log_smgrcreate(&raw const (*srel).smgr_rlocator.locator, MAIN_FORKNUM);
    }

    /*
     * Add the relation to the list of stuff to delete at abort, if we are
     * asked to do so.
     */
    if register_delete {
        let pending: *mut PendingRelDelete;

        pending = MemoryContextAlloc(TopMemoryContext, size_of::<PendingRelDelete>())
            as *mut PendingRelDelete;
        (*pending).rlocator = rlocator;
        (*pending).procNumber = procNumber;
        (*pending).atCommit = false; /* delete if abort */
        (*pending).nestLevel = GetCurrentTransactionNestLevel();
        (*pending).next = pendingDeletes;
        pendingDeletes = pending;
    }

    if relpersistence == RELPERSISTENCE_PERMANENT as c_char && !XLogIsNeeded() {
        Assert!(procNumber == INVALID_PROC_NUMBER);
        AddPendingSync(&raw const rlocator);
    }

    srel
}

/*
 * Perform XLogInsert of an XLOG_SMGR_CREATE record to WAL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn log_smgrcreate(rlocator: *const RelFileLocator, forkNum: ForkNumber) {
    let mut xlrec = MaybeUninit::<xl_smgr_create>::uninit();

    /*
     * Make an XLOG entry reporting the file creation.
     */
    (*xlrec.as_mut_ptr()).rlocator = *rlocator;
    (*xlrec.as_mut_ptr()).forkNum = forkNum;

    XLogBeginInsert();
    XLogRegisterData(
        xlrec.as_ptr() as *const c_void,
        size_of::<xl_smgr_create>() as uint32,
    );
    XLogInsert(
        RM_SMGR_ID as RmgrId,
        (XLOG_SMGR_CREATE | XLR_SPECIAL_REL_UPDATE) as uint8,
    );
}

/*
 * RelationDropStorage
 *		Schedule unlinking of physical storage at transaction commit.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationDropStorage(rel: Relation) {
    let pending: *mut PendingRelDelete;

    /* Add the relation to the list of stuff to delete at commit */
    pending = MemoryContextAlloc(TopMemoryContext, size_of::<PendingRelDelete>())
        as *mut PendingRelDelete;
    (*pending).rlocator = (*rel).rd_locator;
    (*pending).procNumber = (*rel).rd_backend;
    (*pending).atCommit = true; /* delete if commit */
    (*pending).nestLevel = GetCurrentTransactionNestLevel();
    (*pending).next = pendingDeletes;
    pendingDeletes = pending;

    /*
     * NOTE: if the relation was created in this transaction, it will now be
     * present in the pending-delete list twice, once with atCommit true and
     * once with atCommit false.  Hence, it will be physically deleted at end
     * of xact in either case (and the other entry will be ignored by
     * smgrDoPendingDeletes, so no error will occur).  We could instead remove
     * the existing list entry and delete the physical file immediately, but
     * for now I'll keep the logic simple.
     */

    RelationCloseSmgr(rel);
}

/*
 * RelationPreserveStorage
 *		Mark a relation as not to be deleted after all.
 *
 * We need this function because relation mapping changes are committed
 * separately from commit of the whole transaction, so it's still possible
 * for the transaction to abort after the mapping update is done.
 * When a new physical relation is installed in the map, it would be
 * scheduled for delete-on-abort, so we'd delete it, and be in trouble.
 * The relation mapper fixes this by telling us to not delete such relations
 * after all as part of its commit.
 *
 * We also use this to reuse an old build of an index during ALTER TABLE, this
 * time removing the delete-at-commit entry.
 *
 * No-op if the relation is not among those scheduled for deletion.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationPreserveStorage(rlocator: RelFileLocator, atCommit: bool) {
    let mut pending: *mut PendingRelDelete;
    let mut prev: *mut PendingRelDelete;
    let mut next: *mut PendingRelDelete;

    prev = null_mut();
    pending = pendingDeletes;
    while !pending.is_null() {
        next = (*pending).next;
        if RelFileLocatorEquals(rlocator, (*pending).rlocator) && (*pending).atCommit == atCommit {
            /* unlink and delete list entry */
            if !prev.is_null() {
                (*prev).next = next;
            } else {
                pendingDeletes = next;
            }
            pfree(pending as *mut c_void);
            /* prev does not change */
        } else {
            /* unrelated entry, don't touch it */
            prev = pending;
        }
        pending = next;
    }
}

/*
 * RelationTruncate
 *		Physically truncate a relation to the specified number of blocks.
 *
 * This includes getting rid of any buffers for the blocks that are to be
 * dropped.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationTruncate(rel: Relation, nblocks: BlockNumber) {
    let fsm: bool;
    let vm: bool;
    let mut need_fsm_vacuum: bool = false;
    let mut forks: [ForkNumber; MAX_FORKNUM as usize] = [0; MAX_FORKNUM as usize];
    let mut old_blocks: [BlockNumber; MAX_FORKNUM as usize] = [0; MAX_FORKNUM as usize];
    let mut blocks: [BlockNumber; MAX_FORKNUM as usize] = [0; MAX_FORKNUM as usize];
    let mut nforks: c_int = 0;
    let reln: SMgrRelation;

    /*
     * Make sure smgr_targblock etc aren't pointing somewhere past new end.
     * (Note: don't rely on this reln pointer below this loop.)
     */
    reln = RelationGetSmgr(rel);
    (*reln).smgr_targblock = InvalidBlockNumber;
    let mut i: c_int = 0;
    while i <= MAX_FORKNUM {
        (*reln).smgr_cached_nblocks[i as usize] = InvalidBlockNumber;
        i += 1;
    }

    /* Prepare for truncation of MAIN fork of the relation */
    forks[nforks as usize] = MAIN_FORKNUM;
    old_blocks[nforks as usize] = smgrnblocks(reln, MAIN_FORKNUM);
    blocks[nforks as usize] = nblocks;
    nforks += 1;

    /* Prepare for truncation of the FSM if it exists */
    fsm = smgrexists(RelationGetSmgr(rel), FSM_FORKNUM);
    if fsm {
        blocks[nforks as usize] = FreeSpaceMapPrepareTruncateRel(rel, nblocks);
        if BlockNumberIsValid(blocks[nforks as usize]) {
            forks[nforks as usize] = FSM_FORKNUM;
            old_blocks[nforks as usize] = smgrnblocks(reln, FSM_FORKNUM);
            nforks += 1;
            need_fsm_vacuum = true;
        }
    }

    /* Prepare for truncation of the visibility map too if it exists */
    vm = smgrexists(RelationGetSmgr(rel), VISIBILITYMAP_FORKNUM);
    if vm {
        blocks[nforks as usize] = visibilitymap_prepare_truncate(rel, nblocks);
        if BlockNumberIsValid(blocks[nforks as usize]) {
            forks[nforks as usize] = VISIBILITYMAP_FORKNUM;
            old_blocks[nforks as usize] = smgrnblocks(reln, VISIBILITYMAP_FORKNUM);
            nforks += 1;
        }
    }

    RelationPreTruncate(rel);

    /*
     * The code which follows can interact with concurrent checkpoints in two
     * separate ways.
     *
     * First, the truncation operation might drop buffers that the checkpoint
     * otherwise would have flushed. If it does, then it's essential that the
     * files actually get truncated on disk before the checkpoint record is
     * written. Otherwise, if reply begins from that checkpoint, the
     * to-be-truncated blocks might still exist on disk but have older
     * contents than expected, which can cause replay to fail. It's OK for the
     * blocks to not exist on disk at all, but not for them to have the wrong
     * contents. For this reason, we need to set DELAY_CHKPT_COMPLETE while
     * this code executes.
     *
     * Second, the call to smgrtruncate() below will in turn call
     * RegisterSyncRequest(). We need the sync request created by that call to
     * be processed before the checkpoint completes. CheckPointGuts() will
     * call ProcessSyncRequests(), but if we register our sync request after
     * that happens, then the WAL record for the truncation could end up
     * preceding the checkpoint record, while the actual sync doesn't happen
     * until the next checkpoint. To prevent that, we need to set
     * DELAY_CHKPT_START here. That way, if the XLOG_SMGR_TRUNCATE precedes
     * the redo pointer of a concurrent checkpoint, we're guaranteed that the
     * corresponding sync request will be processed before the checkpoint
     * completes.
     */
    Assert!(((*MyProc).delayChkptFlags & (DELAY_CHKPT_START | DELAY_CHKPT_COMPLETE)) == 0);
    (*MyProc).delayChkptFlags |= DELAY_CHKPT_START | DELAY_CHKPT_COMPLETE;

    /*
     * We WAL-log the truncation first and then truncate in a critical
     * section. Truncation drops buffers, even if dirty, and then truncates
     * disk files. All of that work needs to complete before the lock is
     * released, or else old versions of pages on disk that are missing recent
     * changes would become accessible again.  We'll try the whole operation
     * again in crash recovery if we panic, but even then we can't give up
     * because we don't want standbys' relation sizes to diverge and break
     * replay or visibility invariants downstream.  The critical section also
     * suppresses interrupts.
     *
     * (See also visibilitymap.c if changing this code.)
     */
    START_CRIT_SECTION();

    if RelationNeedsWAL(rel) {
        /*
         * Make an XLOG entry reporting the file truncation.
         */
        let lsn: XLogRecPtr;
        let mut xlrec = MaybeUninit::<xl_smgr_truncate>::uninit();

        (*xlrec.as_mut_ptr()).blkno = nblocks;
        (*xlrec.as_mut_ptr()).rlocator = (*rel).rd_locator;
        (*xlrec.as_mut_ptr()).flags = SMGR_TRUNCATE_ALL;

        XLogBeginInsert();
        XLogRegisterData(
            xlrec.as_ptr() as *const c_void,
            size_of::<xl_smgr_truncate>() as uint32,
        );

        lsn = XLogInsert(
            RM_SMGR_ID as RmgrId,
            (XLOG_SMGR_TRUNCATE | XLR_SPECIAL_REL_UPDATE) as uint8,
        );

        /*
         * Flush, because otherwise the truncation of the main relation might
         * hit the disk before the WAL record, and the truncation of the FSM
         * or visibility map. If we crashed during that window, we'd be left
         * with a truncated heap, but the FSM or visibility map would still
         * contain entries for the non-existent heap pages, and standbys would
         * also never replay the truncation.
         */
        XLogFlush(lsn);
    }

    /*
     * This will first remove any buffers from the buffer pool that should no
     * longer exist after truncation is complete, and then truncate the
     * corresponding files on disk.
     */
    smgrtruncate(
        RelationGetSmgr(rel),
        forks.as_mut_ptr(),
        nforks,
        old_blocks.as_mut_ptr(),
        blocks.as_mut_ptr(),
    );

    END_CRIT_SECTION();

    /* We've done all the critical work, so checkpoints are OK now. */
    (*MyProc).delayChkptFlags &= !(DELAY_CHKPT_START | DELAY_CHKPT_COMPLETE);

    /*
     * Update upper-level FSM pages to account for the truncation. This is
     * important because the just-truncated pages were likely marked as
     * all-free, and would be preferentially selected.
     *
     * NB: There's no point in delaying checkpoints until this is done.
     * Because the FSM is not WAL-logged, we have to be prepared for the
     * possibility of corruption after a crash anyway.
     */
    if need_fsm_vacuum {
        FreeSpaceMapVacuumRange(rel, nblocks, InvalidBlockNumber);
    }
}

/*
 * RelationPreTruncate
 *		Perform AM-independent work before a physical truncation.
 *
 * If an access method's relation_nontransactional_truncate does not call
 * RelationTruncate(), it must call this before decreasing the table size.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationPreTruncate(rel: Relation) {
    let pending: *mut PendingRelSync;

    if pendingSyncHash.is_null() {
        return;
    }

    pending = hash_search(
        pendingSyncHash,
        &raw const (*RelationGetSmgr(rel)).smgr_rlocator.locator as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as *mut PendingRelSync;
    if !pending.is_null() {
        (*pending).is_truncated = true;
    }
}

/*
 * Copy a fork's data, block by block.
 *
 * Note that this requires that there is no dirty data in shared buffers. If
 * it's possible that there are, callers need to flush those using
 * e.g. FlushRelationBuffers(rel).
 *
 * Also note that this is frequently called via locutions such as
 *		RelationCopyStorage(RelationGetSmgr(rel), ...);
 * That's safe only because we perform only smgr and WAL operations here.
 * If we invoked anything else, a relcache flush could cause our SMgrRelation
 * argument to become a dangling pointer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationCopyStorage(
    src: SMgrRelation,
    dst: SMgrRelation,
    forkNum: ForkNumber,
    relpersistence: c_char,
) {
    pg_func!(RelationCopyStorage);
    let use_wal: bool;
    let copying_initfork: bool;
    let nblocks: BlockNumber;
    let mut blkno: BlockNumber;
    let bulkstate: *mut BulkWriteState;

    /*
     * The init fork for an unlogged relation in many respects has to be
     * treated the same as normal relation, changes need to be WAL logged and
     * it needs to be synced to disk.
     */
    copying_initfork =
        relpersistence == RELPERSISTENCE_UNLOGGED as c_char && forkNum == INIT_FORKNUM;

    /*
     * We need to log the copied data in WAL iff WAL archiving/streaming is
     * enabled AND it's a permanent relation.  This gives the same answer as
     * "RelationNeedsWAL(rel) || copying_initfork", because we know the
     * current operation created new relation storage.
     */
    use_wal = XLogIsNeeded()
        && (relpersistence == RELPERSISTENCE_PERMANENT as c_char || copying_initfork);

    bulkstate = smgr_bulk_start_smgr(dst, forkNum, use_wal);

    nblocks = smgrnblocks(src, forkNum);

    blkno = 0;
    while blkno < nblocks {
        let buf: BulkWriteBuffer;
        let mut piv_flags: c_int;
        let mut checksum_failure: bool = false;
        let verified: bool;

        /* If we got a cancel signal during the copy of the data, quit */
        CHECK_FOR_INTERRUPTS();

        buf = smgr_bulk_get_buf(bulkstate);
        smgrread(src, forkNum, blkno, buf as Page as *mut c_void);

        piv_flags = PIV_LOG_WARNING;
        if ignore_checksum_failure {
            piv_flags |= PIV_IGNORE_CHECKSUM_FAILURE;
        }
        verified = PageIsVerified(buf as Page, blkno, piv_flags, &raw mut checksum_failure);
        if checksum_failure {
            let rloc: RelFileLocatorBackend = (*src).smgr_rlocator;

            pgstat_prepare_report_checksum_failure(rloc.locator.dbOid);
            pgstat_report_checksum_failures_in_db(rloc.locator.dbOid, 1);
        }

        if !verified {
            /*
             * For paranoia's sake, capture the file path before invoking the
             * ereport machinery.  This guards against the possibility of a
             * relcache flush caused by, e.g., an errcontext callback.
             * (errcontext callbacks shouldn't be risking any such thing, but
             * people have been known to forget that rule.)
             */
            let relpath: RelPathStr = relpathbackend(
                (*src).smgr_rlocator.locator,
                (*src).smgr_rlocator.backend,
                forkNum,
            );

            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!(
                    "invalid page in block %u of relation \"%s\"",
                    blkno,
                    relpath.str_.as_ptr()
                )
            );
        }

        /*
         * Queue the page for WAL-logging and writing out.  Unfortunately we
         * don't know what kind of a page this is, so we have to log the full
         * page including any unused space.
         */
        smgr_bulk_write(bulkstate, blkno, buf, false);
        blkno += 1;
    }
    smgr_bulk_finish(bulkstate);
}

/*
 * RelFileLocatorSkippingWAL
 *		Check if a BM_PERMANENT relfilelocator is using WAL.
 *
 * Changes to certain relations must not write WAL; see "Skipping WAL for
 * New RelFileLocator" in src/backend/access/transam/README.  Though it is
 * known from Relation efficiently, this function is intended for the code
 * paths not having access to Relation.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* as the C has it */
pub unsafe extern "C" fn RelFileLocatorSkippingWAL(rlocator: RelFileLocator) -> bool {
    if pendingSyncHash.is_null()
        || hash_search(
            pendingSyncHash,
            &raw const rlocator as *const c_void,
            HASH_FIND,
            null_mut(),
        )
        .is_null()
    {
        return false;
    }

    true
}

/*
 * EstimatePendingSyncsSpace
 *		Estimate space needed to pass syncs to parallel workers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EstimatePendingSyncsSpace() -> Size {
    let entries: int64;

    entries = if !pendingSyncHash.is_null() {
        hash_get_num_entries(pendingSyncHash)
    } else {
        0
    };
    /* 1 + entries is computed in int64 and converted to Size by the call */
    mul_size(
        (1 as int64).wrapping_add(entries) as Size,
        size_of::<RelFileLocator>(),
    )
}

/*
 * SerializePendingSyncs
 *		Serialize syncs for parallel workers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SerializePendingSyncs(maxSize: Size, startAddress: *mut c_char) {
    let tmphash: *mut HTAB;
    let mut ctl: HASHCTL = core::mem::zeroed(); /* uninitialized in the C */
    let mut scan = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut sync: *mut PendingRelSync;
    let mut delete: *mut PendingRelDelete;
    let mut src: *mut RelFileLocator;
    let mut dest: *mut RelFileLocator = startAddress as *mut RelFileLocator;

    let _ = maxSize;

    /* if (!pendingSyncHash) goto terminate; */
    if !pendingSyncHash.is_null() {
        /* Create temporary hash to collect active relfilelocators */
        ctl.keysize = size_of::<RelFileLocator>();
        ctl.entrysize = size_of::<RelFileLocator>();
        ctl.hcxt = CurrentMemoryContext;
        tmphash = hash_create(
            c"tmp relfilelocators".as_ptr(),
            hash_get_num_entries(pendingSyncHash),
            &raw const ctl,
            HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
        );

        /* collect all rlocator from pending syncs */
        hash_seq_init(scan.as_mut_ptr(), pendingSyncHash);
        loop {
            sync = hash_seq_search(scan.as_mut_ptr()) as *mut PendingRelSync;
            if sync.is_null() {
                break;
            }
            let _ = hash_search(
                tmphash,
                &raw const (*sync).rlocator as *const c_void,
                HASH_ENTER,
                null_mut(),
            );
        }

        /* remove deleted rnodes */
        delete = pendingDeletes;
        while !delete.is_null() {
            if (*delete).atCommit {
                let _ = hash_search(
                    tmphash,
                    &raw const (*delete).rlocator as *const c_void,
                    HASH_REMOVE,
                    null_mut(),
                );
            }
            delete = (*delete).next;
        }

        hash_seq_init(scan.as_mut_ptr(), tmphash);
        loop {
            src = hash_seq_search(scan.as_mut_ptr()) as *mut RelFileLocator;
            if src.is_null() {
                break;
            }
            *dest = *src;
            dest = dest.add(1);
        }

        hash_destroy(tmphash);
    }

    /* terminate: */
    MemSet(dest, 0, size_of::<RelFileLocator>());
}

/*
 * RestorePendingSyncs
 *		Restore syncs within a parallel worker.
 *
 * RelationNeedsWAL() and RelFileLocatorSkippingWAL() must offer the correct
 * answer to parallel workers.  Only smgrDoPendingSyncs() reads the
 * is_truncated field, at end of transaction.  Hence, don't restore it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RestorePendingSyncs(startAddress: *mut c_char) {
    let mut rlocator: *mut RelFileLocator;

    Assert!(pendingSyncHash.is_null());
    rlocator = startAddress as *mut RelFileLocator;
    while (*rlocator).relNumber != 0 {
        AddPendingSync(rlocator);
        rlocator = rlocator.add(1);
    }
}

/*
 *	smgrDoPendingDeletes() -- Take care of relation deletes at end of xact.
 *
 * This also runs when aborting a subxact; we want to clean up a failed
 * subxact immediately.
 *
 * Note: It's possible that we're being asked to remove a relation that has
 * no physical storage in any fork. In particular, it's possible that we're
 * cleaning up an old temporary relation for which RemovePgTempFiles has
 * already recovered the physical storage.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrDoPendingDeletes(isCommit: bool) {
    let nestLevel: c_int = GetCurrentTransactionNestLevel();
    let mut pending: *mut PendingRelDelete;
    let mut prev: *mut PendingRelDelete;
    let mut next: *mut PendingRelDelete;
    let mut nrels: c_int = 0;
    let mut maxrels: c_int = 0;
    let mut srels: *mut SMgrRelation = null_mut();

    prev = null_mut();
    pending = pendingDeletes;
    while !pending.is_null() {
        next = (*pending).next;
        if (*pending).nestLevel < nestLevel {
            /* outer-level entries should not be processed yet */
            prev = pending;
        } else {
            /* unlink list entry first, so we don't retry on failure */
            if !prev.is_null() {
                (*prev).next = next;
            } else {
                pendingDeletes = next;
            }
            /* do deletion if called for */
            if (*pending).atCommit == isCommit {
                let srel: SMgrRelation;

                srel = smgropen((*pending).rlocator, (*pending).procNumber);

                /* allocate the initial array, or extend it, if needed */
                if maxrels == 0 {
                    maxrels = 8;
                    srels = palloc_array::<SMgrRelation>(maxrels as Size);
                } else if maxrels <= nrels {
                    maxrels = maxrels.wrapping_mul(2);
                    srels = repalloc_array::<SMgrRelation>(srels, maxrels as Size);
                }

                *srels.add(nrels as usize) = srel;
                nrels += 1;
            }
            /* must explicitly free the list entry */
            pfree(pending as *mut c_void);
            /* prev does not change */
        }
        pending = next;
    }

    if nrels > 0 {
        smgrdounlinkall(srels, nrels, false);

        let mut i: c_int = 0;
        while i < nrels {
            smgrclose(*srels.add(i as usize));
            i += 1;
        }

        pfree(srels as *mut c_void);
    }
}

/*
 *	smgrDoPendingSyncs() -- Take care of relation syncs at end of xact.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrDoPendingSyncs(isCommit: bool, isParallelWorker: bool) {
    let mut pending: *mut PendingRelDelete;
    let mut nrels: c_int = 0;
    let mut maxrels: c_int = 0;
    let mut srels: *mut SMgrRelation = null_mut();
    let mut scan = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut pendingsync: *mut PendingRelSync;

    Assert!(GetCurrentTransactionNestLevel() == 1);

    if pendingSyncHash.is_null() {
        return; /* no relation needs sync */
    }

    /* Abort -- just throw away all pending syncs */
    if !isCommit {
        pendingSyncHash = null_mut();
        return;
    }

    AssertPendingSyncs_RelationCache();

    /* Parallel worker -- just throw away all pending syncs */
    if isParallelWorker {
        pendingSyncHash = null_mut();
        return;
    }

    /* Skip syncing nodes that smgrDoPendingDeletes() will delete. */
    pending = pendingDeletes;
    while !pending.is_null() {
        if (*pending).atCommit {
            let _ = hash_search(
                pendingSyncHash,
                &raw const (*pending).rlocator as *const c_void,
                HASH_REMOVE,
                null_mut(),
            );
        }
        pending = (*pending).next;
    }

    hash_seq_init(scan.as_mut_ptr(), pendingSyncHash);
    loop {
        pendingsync = hash_seq_search(scan.as_mut_ptr()) as *mut PendingRelSync;
        if pendingsync.is_null() {
            break;
        }

        let mut fork: ForkNumber;
        /* uninitialized in the C; read only for a fork the loop below set */
        let mut nblocks: [BlockNumber; MAX_FORKNUM as usize + 1] = [0; MAX_FORKNUM as usize + 1];
        let mut total_blocks: uint64 = 0;
        let srel: SMgrRelation;

        srel = smgropen((*pendingsync).rlocator, INVALID_PROC_NUMBER);

        /*
         * We emit newpage WAL records for smaller relations.
         *
         * Small WAL records have a chance to be flushed along with other
         * backends' WAL records.  We emit WAL records instead of syncing for
         * files that are smaller than a certain threshold, expecting faster
         * commit.  The threshold is defined by the GUC wal_skip_threshold.
         */
        if !(*pendingsync).is_truncated {
            fork = 0;
            while fork <= MAX_FORKNUM {
                if smgrexists(srel, fork) {
                    let n: BlockNumber = smgrnblocks(srel, fork);

                    /* we shouldn't come here for unlogged relations */
                    Assert!(fork != INIT_FORKNUM);
                    nblocks[fork as usize] = n;
                    total_blocks = total_blocks.wrapping_add(n as uint64);
                } else {
                    nblocks[fork as usize] = InvalidBlockNumber;
                }
                fork += 1;
            }
        }

        /*
         * Sync file or emit WAL records for its contents.
         *
         * Although we emit WAL record if the file is small enough, do file
         * sync regardless of the size if the file has experienced a
         * truncation. It is because the file would be followed by trailing
         * garbage blocks after a crash recovery if, while a past longer file
         * had been flushed out, we omitted syncing-out of the file and
         * emitted WAL instead.  You might think that we could choose WAL if
         * the current main fork is longer than ever, but there's a case where
         * main fork is longer than ever but FSM fork gets shorter.
         */
        if (*pendingsync).is_truncated
            || total_blocks
                >= (wal_skip_threshold as uint64).wrapping_mul(1024 as uint64) / BLCKSZ as uint64
        {
            /* allocate the initial array, or extend it, if needed */
            if maxrels == 0 {
                maxrels = 8;
                srels = palloc_array::<SMgrRelation>(maxrels as Size);
            } else if maxrels <= nrels {
                maxrels = maxrels.wrapping_mul(2);
                srels = repalloc_array::<SMgrRelation>(srels, maxrels as Size);
            }

            *srels.add(nrels as usize) = srel;
            nrels += 1;
        } else {
            /* Emit WAL records for all blocks.  The file is small enough. */
            fork = 0;
            while fork <= MAX_FORKNUM {
                /* a BlockNumber stored in an int, as in the C */
                let n: c_int = nblocks[fork as usize] as c_int;
                let rel: Relation;

                if !BlockNumberIsValid(n as BlockNumber) {
                    fork += 1;
                    continue;
                }

                /*
                 * Emit WAL for the whole file.  Unfortunately we don't know
                 * what kind of a page this is, so we have to log the full
                 * page including any unused space.  ReadBufferExtended()
                 * counts some pgstat events; unfortunately, we discard them.
                 */
                rel = CreateFakeRelcacheEntry((*srel).smgr_rlocator.locator);
                log_newpage_range(rel, fork, 0, n as BlockNumber, false);
                FreeFakeRelcacheEntry(rel);
                fork += 1;
            }
        }
    }

    pendingSyncHash = null_mut();

    if nrels > 0 {
        smgrdosyncall(srels, nrels);
        pfree(srels as *mut c_void);
    }
}

/*
 * smgrGetPendingDeletes() -- Get a list of non-temp relations to be deleted.
 *
 * The return value is the number of relations scheduled for termination.
 * *ptr is set to point to a freshly-palloc'd array of RelFileLocators.
 * If there are no relations to be deleted, *ptr is set to NULL.
 *
 * Only non-temporary relations are included in the returned list.  This is OK
 * because the list is used only in contexts where temporary relations don't
 * matter: we're either writing to the two-phase state file (and transactions
 * that have touched temp tables can't be prepared) or we're writing to xlog
 * (and all temporary files will be zapped if we restart anyway, so no need
 * for redo to do it also).
 *
 * Note that the list does not include anything scheduled for termination
 * by upper-level transactions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrGetPendingDeletes(
    forCommit: bool,
    ptr: *mut *mut RelFileLocator,
) -> c_int {
    let nestLevel: c_int = GetCurrentTransactionNestLevel();
    let mut nrels: c_int;
    let mut rptr: *mut RelFileLocator;
    let mut pending: *mut PendingRelDelete;

    nrels = 0;
    pending = pendingDeletes;
    while !pending.is_null() {
        if (*pending).nestLevel >= nestLevel
            && (*pending).atCommit == forCommit
            && (*pending).procNumber == INVALID_PROC_NUMBER
        {
            nrels += 1;
        }
        pending = (*pending).next;
    }
    if nrels == 0 {
        *ptr = null_mut();
        return 0;
    }
    rptr = palloc_array::<RelFileLocator>(nrels as Size);
    *ptr = rptr;
    pending = pendingDeletes;
    while !pending.is_null() {
        if (*pending).nestLevel >= nestLevel
            && (*pending).atCommit == forCommit
            && (*pending).procNumber == INVALID_PROC_NUMBER
        {
            *rptr = (*pending).rlocator;
            rptr = rptr.add(1);
        }
        pending = (*pending).next;
    }
    nrels
}

/*
 *	PostPrepare_smgr -- Clean up after a successful PREPARE
 *
 * What we have to do here is throw away the in-memory state about pending
 * relation deletes.  It's all been recorded in the 2PC state file and
 * it's no longer smgr's job to worry about it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PostPrepare_smgr() {
    let mut pending: *mut PendingRelDelete;
    let mut next: *mut PendingRelDelete;

    pending = pendingDeletes;
    while !pending.is_null() {
        next = (*pending).next;
        pendingDeletes = next;
        /* must explicitly free the list entry */
        pfree(pending as *mut c_void);
        pending = next;
    }
}

/*
 * AtSubCommit_smgr() --- Take care of subtransaction commit.
 *
 * Reassign all items in the pending-deletes list to the parent transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtSubCommit_smgr() {
    let nestLevel: c_int = GetCurrentTransactionNestLevel();
    let mut pending: *mut PendingRelDelete;

    pending = pendingDeletes;
    while !pending.is_null() {
        if (*pending).nestLevel >= nestLevel {
            (*pending).nestLevel = nestLevel - 1;
        }
        pending = (*pending).next;
    }
}

/*
 * AtSubAbort_smgr() --- Take care of subtransaction abort.
 *
 * Delete created relations and forget about deleted relations.
 * We can execute these operations immediately because we know this
 * subtransaction will not commit.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtSubAbort_smgr() {
    smgrDoPendingDeletes(false);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgr_redo(record: *mut XLogReaderState) {
    pg_func!(smgr_redo);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    /* Backup blocks are not used in smgr records */
    Assert!(!XLogRecHasAnyBlockRefs(record));

    if info as c_int == XLOG_SMGR_CREATE {
        let xlrec: *mut xl_smgr_create = XLogRecGetData(record) as *mut xl_smgr_create;
        let reln: SMgrRelation;

        reln = smgropen((*xlrec).rlocator, INVALID_PROC_NUMBER);
        smgrcreate(reln, (*xlrec).forkNum, true);
    } else if info as c_int == XLOG_SMGR_TRUNCATE {
        let xlrec: *mut xl_smgr_truncate = XLogRecGetData(record) as *mut xl_smgr_truncate;
        let reln: SMgrRelation;
        let rel: Relation;
        let mut forks: [ForkNumber; MAX_FORKNUM as usize] = [0; MAX_FORKNUM as usize];
        let mut blocks: [BlockNumber; MAX_FORKNUM as usize] = [0; MAX_FORKNUM as usize];
        let mut old_blocks: [BlockNumber; MAX_FORKNUM as usize] = [0; MAX_FORKNUM as usize];
        let mut nforks: c_int = 0;
        let mut need_fsm_vacuum: bool = false;

        reln = smgropen((*xlrec).rlocator, INVALID_PROC_NUMBER);

        /*
         * Forcibly create relation if it doesn't exist (which suggests that
         * it was dropped somewhere later in the WAL sequence).  As in
         * XLogReadBufferForRedo, we prefer to recreate the rel and replay the
         * log as best we can until the drop is seen.
         */
        smgrcreate(reln, MAIN_FORKNUM, true);

        /*
         * Before we perform the truncation, update minimum recovery point to
         * cover this WAL record. Once the relation is truncated, there's no
         * going back. The buffer manager enforces the WAL-first rule for
         * normal updates to relation files, so that the minimum recovery
         * point is always updated before the corresponding change in the data
         * file is flushed to disk. We have to do the same manually here.
         *
         * Doing this before the truncation means that if the truncation fails
         * for some reason, you cannot start up the system even after restart,
         * until you fix the underlying situation so that the truncation will
         * succeed. Alternatively, we could update the minimum recovery point
         * after truncation, but that would leave a small window where the
         * WAL-first rule could be violated.
         */
        XLogFlush(lsn);

        /* Prepare for truncation of MAIN fork */
        if ((*xlrec).flags & SMGR_TRUNCATE_HEAP) != 0 {
            forks[nforks as usize] = MAIN_FORKNUM;
            old_blocks[nforks as usize] = smgrnblocks(reln, MAIN_FORKNUM);
            blocks[nforks as usize] = (*xlrec).blkno;
            nforks += 1;

            /* Also tell xlogutils.c about it */
            XLogTruncateRelation((*xlrec).rlocator, MAIN_FORKNUM, (*xlrec).blkno);
        }

        /* Prepare for truncation of FSM and VM too */
        rel = CreateFakeRelcacheEntry((*xlrec).rlocator);

        if ((*xlrec).flags & SMGR_TRUNCATE_FSM) != 0 && smgrexists(reln, FSM_FORKNUM) {
            blocks[nforks as usize] = FreeSpaceMapPrepareTruncateRel(rel, (*xlrec).blkno);
            if BlockNumberIsValid(blocks[nforks as usize]) {
                forks[nforks as usize] = FSM_FORKNUM;
                old_blocks[nforks as usize] = smgrnblocks(reln, FSM_FORKNUM);
                nforks += 1;
                need_fsm_vacuum = true;
            }
        }
        if ((*xlrec).flags & SMGR_TRUNCATE_VM) != 0 && smgrexists(reln, VISIBILITYMAP_FORKNUM) {
            blocks[nforks as usize] = visibilitymap_prepare_truncate(rel, (*xlrec).blkno);
            if BlockNumberIsValid(blocks[nforks as usize]) {
                forks[nforks as usize] = VISIBILITYMAP_FORKNUM;
                old_blocks[nforks as usize] = smgrnblocks(reln, VISIBILITYMAP_FORKNUM);
                nforks += 1;
            }
        }

        /* Do the real work to truncate relation forks */
        if nforks > 0 {
            START_CRIT_SECTION();
            smgrtruncate(
                reln,
                forks.as_mut_ptr(),
                nforks,
                old_blocks.as_mut_ptr(),
                blocks.as_mut_ptr(),
            );
            END_CRIT_SECTION();
        }

        /*
         * Update upper-level FSM pages to account for the truncation. This is
         * important because the just-truncated pages were likely marked as
         * all-free, and would be preferentially selected.
         */
        if need_fsm_vacuum {
            FreeSpaceMapVacuumRange(rel, (*xlrec).blkno, InvalidBlockNumber);
        }

        FreeFakeRelcacheEntry(rel);
    } else {
        elog!(PANIC, "smgr_redo: unknown op code %u", info as c_uint);
    }
}

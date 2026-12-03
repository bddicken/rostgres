/*-------------------------------------------------------------------------
 *
 * smgr.rs
 *	  public interface routines to storage manager switch.
 *
 * All file system operations on relations dispatch through these routines.
 * An SMgrRelation represents physical on-disk relation files that are open
 * for reading and writing.
 *
 * When a relation is first accessed through the relation cache, the
 * corresponding SMgrRelation entry is opened by calling smgropen(), and the
 * reference is stored in the relation cache entry.
 *
 * Accesses that don't go through the relation cache open the SMgrRelation
 * directly.  That includes flushing buffers from the buffer cache, as well as
 * all accesses in auxiliary processes like the checkpointer or the WAL redo
 * in the startup process.
 *
 * Operations like CREATE, DROP, ALTER TABLE also hold SMgrRelation references
 * independent of the relation cache.  They need to prepare the physical files
 * before updating the relation cache.
 *
 * There is a hash table that holds all the SMgrRelation entries in the
 * backend.  If you call smgropen() twice for the same rel locator, you get a
 * reference to the same SMgrRelation. The reference is valid until the end of
 * transaction.  This makes repeated access to the same relation efficient,
 * and allows caching things like the relation size in the SMgrRelation entry.
 *
 * At end of transaction, all SMgrRelation entries that haven't been pinned
 * are removed.  An SMgrRelation can hold kernel file system descriptors for
 * the underlying files, and we'd like to close those reasonably soon if the
 * file gets deleted.  The SMgrRelations references held by the relcache are
 * pinned to prevent them from being closed.
 *
 * There is another mechanism to close file descriptors early:
 * PROCSIGNAL_BARRIER_SMGRRELEASE.  It is a request to immediately close all
 * file descriptors.  Upon receiving that signal, the backend closes all file
 * descriptors held open by SMgrRelations, but because it can happen in the
 * middle of a transaction, we cannot destroy the SMgrRelation objects
 * themselves, as there could pointers to them in active use.  See
 * smgrrelease() and smgrreleaseall().
 *
 * NB: We need to hold interrupts across most of the functions in this file,
 * as otherwise interrupt processing, e.g. due to a < ERROR elog/ereport, can
 * trigger procsignal processing, which in turn can trigger
 * smgrreleaseall(). Most of the relevant code is not reentrant.  It seems
 * better to put the HOLD_INTERRUPTS()/RESUME_INTERRUPTS() here, instead of
 * trying to push them down to md.c where possible: For one, every smgr
 * implementation would be vulnerable, for another, a good bit of smgr.c code
 * itself is affected too.  Eventually we might want a more targeted solution,
 * allowing e.g. a networked smgr implementation to be interrupted, but many
 * other, more complicated, problems would need to be fixed for that to be
 * viable (e.g. smgr.c is often called with interrupts already held).
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/smgr/smgr.rs
 *
 * Ported from smgr.c.
 *
 *-------------------------------------------------------------------------
 */
use core::ffi::{c_char, c_int, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(smgrinit());
pg_check_decl!(smgropen(_, _));
pg_check_decl!(smgrpin(_));
pg_check_decl!(smgrunpin(_));
pg_check_decl!(smgrrelease(_));
pg_check_decl!(smgrclose(_));
pg_check_decl!(smgrdestroyall());
pg_check_decl!(smgrreleaseall());
pg_check_decl!(smgrreleaserellocator(_));
pg_check_decl!(smgrexists(_, _));
pg_check_decl!(smgrcreate(_, _, _));
pg_check_decl!(smgrdosyncall(_, _));
pg_check_decl!(smgrdounlinkall(_, _, _));
pg_check_decl!(smgrextend(_, _, _, _, _));
pg_check_decl!(smgrzeroextend(_, _, _, _, _));
pg_check_decl!(smgrprefetch(_, _, _, _));
pg_check_decl!(smgrmaxcombine(_, _, _));
pg_check_decl!(smgrreadv(_, _, _, _, _));
pg_check_decl!(smgrstartreadv(_, _, _, _, _, _));
pg_check_decl!(smgrwritev(_, _, _, _, _, _));
pg_check_decl!(smgrwriteback(_, _, _, _));
pg_check_decl!(smgrnblocks(_, _));
pg_check_decl!(smgrnblocks_cached(_, _));
pg_check_decl!(smgrtruncate(_, _, _, _, _));
pg_check_decl!(smgrregistersync(_, _));
pg_check_decl!(smgrimmedsync(_, _));
pg_check_decl!(AtEOXact_SMgr());
pg_check_decl!(ProcessBarrierSmgrRelease());
pg_check_decl!(pgaio_io_set_target_smgr(_, _, _, _, _, _));

/*
 * This struct of function pointers defines the API between smgr.c and
 * any individual storage manager module.  Note that smgr subfunctions are
 * generally expected to report problems via elog(ERROR).  An exception is
 * that smgr_unlink should use elog(WARNING), rather than erroring out,
 * because we normally unlink relations during post-commit/abort cleanup,
 * and so it's too late to raise an error.  Also, various conditions that
 * would normally be errors should be allowed during bootstrap and/or WAL
 * recovery --- see comments in md.c for details.
 */
#[repr(C)]
struct f_smgr {
    smgr_init: Option<unsafe extern "C" fn()>, /* may be NULL */
    smgr_shutdown: Option<unsafe extern "C" fn()>, /* may be NULL */
    smgr_open: Option<unsafe extern "C" fn(reln: SMgrRelation)>,
    smgr_close: Option<unsafe extern "C" fn(reln: SMgrRelation, forknum: ForkNumber)>,
    smgr_create:
        Option<unsafe extern "C" fn(reln: SMgrRelation, forknum: ForkNumber, isRedo: bool)>,
    smgr_exists: Option<unsafe extern "C" fn(reln: SMgrRelation, forknum: ForkNumber) -> bool>,
    smgr_unlink: Option<
        unsafe extern "C" fn(rlocator: RelFileLocatorBackend, forknum: ForkNumber, isRedo: bool),
    >,
    smgr_extend: Option<
        unsafe extern "C" fn(
            reln: SMgrRelation,
            forknum: ForkNumber,
            blocknum: BlockNumber,
            buffer: *const c_void,
            skipFsync: bool,
        ),
    >,
    smgr_zeroextend: Option<
        unsafe extern "C" fn(
            reln: SMgrRelation,
            forknum: ForkNumber,
            blocknum: BlockNumber,
            nblocks: c_int,
            skipFsync: bool,
        ),
    >,
    smgr_prefetch: Option<
        unsafe extern "C" fn(
            reln: SMgrRelation,
            forknum: ForkNumber,
            blocknum: BlockNumber,
            nblocks: c_int,
        ) -> bool,
    >,
    smgr_maxcombine: Option<
        unsafe extern "C" fn(
            reln: SMgrRelation,
            forknum: ForkNumber,
            blocknum: BlockNumber,
        ) -> uint32,
    >,
    smgr_readv: Option<
        unsafe extern "C" fn(
            reln: SMgrRelation,
            forknum: ForkNumber,
            blocknum: BlockNumber,
            buffers: *mut *mut c_void,
            nblocks: BlockNumber,
        ),
    >,
    smgr_startreadv: Option<
        unsafe extern "C" fn(
            ioh: *mut PgAioHandle,
            reln: SMgrRelation,
            forknum: ForkNumber,
            blocknum: BlockNumber,
            buffers: *mut *mut c_void,
            nblocks: BlockNumber,
        ),
    >,
    smgr_writev: Option<
        unsafe extern "C" fn(
            reln: SMgrRelation,
            forknum: ForkNumber,
            blocknum: BlockNumber,
            buffers: *mut *const c_void,
            nblocks: BlockNumber,
            skipFsync: bool,
        ),
    >,
    smgr_writeback: Option<
        unsafe extern "C" fn(
            reln: SMgrRelation,
            forknum: ForkNumber,
            blocknum: BlockNumber,
            nblocks: BlockNumber,
        ),
    >,
    smgr_nblocks:
        Option<unsafe extern "C" fn(reln: SMgrRelation, forknum: ForkNumber) -> BlockNumber>,
    smgr_truncate: Option<
        unsafe extern "C" fn(
            reln: SMgrRelation,
            forknum: ForkNumber,
            old_blocks: BlockNumber,
            nblocks: BlockNumber,
        ),
    >,
    smgr_immedsync: Option<unsafe extern "C" fn(reln: SMgrRelation, forknum: ForkNumber)>,
    smgr_registersync: Option<unsafe extern "C" fn(reln: SMgrRelation, forknum: ForkNumber)>,
    smgr_fd: Option<
        unsafe extern "C" fn(
            reln: SMgrRelation,
            forknum: ForkNumber,
            blocknum: BlockNumber,
            off: *mut uint32,
        ) -> c_int,
    >,
}

/* The C's layout: twenty function pointers, in this order */
const _: () = assert!(size_of::<f_smgr>() == 160);
const _: () = assert!(offset_of!(f_smgr, smgr_open) == 16);
const _: () = assert!(offset_of!(f_smgr, smgr_unlink) == 48);
const _: () = assert!(offset_of!(f_smgr, smgr_readv) == 88);
const _: () = assert!(offset_of!(f_smgr, smgr_fd) == 152);

/* lengthof(smgrsw) */
const NSmgr: c_int = 1;

static smgrsw: [f_smgr; NSmgr as usize] = [/* magnetic disk */ f_smgr {
    smgr_init: Some(mdinit),
    smgr_shutdown: None,
    smgr_open: Some(mdopen),
    smgr_close: Some(mdclose),
    smgr_create: Some(mdcreate),
    smgr_exists: Some(mdexists),
    smgr_unlink: Some(mdunlink),
    smgr_extend: Some(mdextend),
    smgr_zeroextend: Some(mdzeroextend),
    smgr_prefetch: Some(mdprefetch),
    smgr_maxcombine: Some(mdmaxcombine),
    smgr_readv: Some(mdreadv),
    smgr_startreadv: Some(mdstartreadv),
    smgr_writev: Some(mdwritev),
    smgr_writeback: Some(mdwriteback),
    smgr_nblocks: Some(mdnblocks),
    smgr_truncate: Some(mdtruncate),
    smgr_immedsync: Some(mdimmedsync),
    smgr_registersync: Some(mdregistersync),
    smgr_fd: Some(mdfd),
}];

/*
 * smgrsw[which]: the C indexes the array with the selector, unchecked.  So
 * does this; smgr_which is always 0 (smgropen() sets it).
 */
#[inline(always)]
unsafe fn smgrsw_entry(which: c_int) -> *const f_smgr {
    smgrsw.as_ptr().offset(which as isize)
}

/*
 * &reln->smgr_cached_nblocks[forknum]: the C indexes the array with the
 * fork number its caller passes, unchecked.  So does this.
 */
#[inline(always)]
unsafe fn smgr_cached_nblocks(reln: SMgrRelation, forknum: ForkNumber) -> *mut BlockNumber {
    (&raw mut (*reln).smgr_cached_nblocks)
        .cast::<BlockNumber>()
        .offset(forknum as isize)
}

/*
 * Each backend has a hashtable that stores all extant SMgrRelation objects.
 * In addition, "unpinned" SMgrRelation objects are chained together in a list.
 */
static mut SMgrRelationHash: *mut HTAB = null_mut();

static mut unpinned_relns: dlist_head = dlist_head {
    head: dlist_node {
        prev: null_mut(),
        next: null_mut(),
    },
};

/* local function prototypes */

#[unsafe(no_mangle)]
pub static aio_smgr_target_info: PgAioTargetInfo = PgAioTargetInfo {
    name: c"smgr".as_ptr(),
    reopen: Some(smgr_aio_reopen),
    describe_identity: Some(smgr_aio_describe_identity),
};

/* the variable has the type storage/smgr.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const PgAioTargetInfo; 2] = [
            &raw const pg_sys::aio_smgr_target_info,
            &raw const aio_smgr_target_info,
        ];
    }
};

/*
 * smgrinit(), smgrshutdown() -- Initialize or shut down storage
 *								 managers.
 *
 * Note: smgrinit is called during backend startup (normal or standalone
 * case), *not* during postmaster start.  Therefore, any resources created
 * here or destroyed in smgrshutdown are backend-local.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrinit() {
    let mut i: c_int;

    HOLD_INTERRUPTS();

    i = 0;
    while i < NSmgr {
        if let Some(smgr_init) = (*smgrsw_entry(i)).smgr_init {
            smgr_init();
        }
        i += 1;
    }

    RESUME_INTERRUPTS();

    /* register the shutdown proc */
    on_proc_exit(Some(smgrshutdown), 0 as Datum);
}

/*
 * on_proc_exit hook for smgr cleanup during backend shutdown
 */
unsafe extern "C" fn smgrshutdown(_code: c_int, _arg: Datum) {
    let mut i: c_int;

    HOLD_INTERRUPTS();

    i = 0;
    while i < NSmgr {
        if let Some(smgr_shutdown) = (*smgrsw_entry(i)).smgr_shutdown {
            smgr_shutdown();
        }
        i += 1;
    }

    RESUME_INTERRUPTS();
}

/*
 * smgropen() -- Return an SMgrRelation object, creating it if need be.
 *
 * In versions of PostgreSQL prior to 17, this function returned an object
 * with no defined lifetime.  Now, however, the object remains valid for the
 * lifetime of the transaction, up to the point where AtEOXact_SMgr() is
 * called, making it much easier for callers to know for how long they can
 * hold on to a pointer to the returned object.  If this function is called
 * outside of a transaction, the object remains valid until smgrdestroy() or
 * smgrdestroyall() is called.  Background processes that use smgr but not
 * transactions typically do this once per checkpoint cycle.
 *
 * This does not attempt to actually open the underlying files.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgropen(rlocator: RelFileLocator, backend: ProcNumber) -> SMgrRelation {
    let mut brlocator: RelFileLocatorBackend = core::mem::zeroed(); /* uninitialized in the C */
    let reln: SMgrRelation;
    let mut found: bool = false;

    Assert!(RelFileNumberIsValid(rlocator.relNumber));

    HOLD_INTERRUPTS();

    if SMgrRelationHash.is_null() {
        /* First time through: initialize the hash table */
        let mut ctl: HASHCTL = core::mem::zeroed(); /* uninitialized in the C */

        ctl.keysize = size_of::<RelFileLocatorBackend>();
        ctl.entrysize = size_of::<SMgrRelationData>();
        SMgrRelationHash = hash_create(
            c"smgr relation table".as_ptr(),
            400,
            &raw const ctl,
            HASH_ELEM | HASH_BLOBS,
        );
        dlist_init(&raw mut unpinned_relns);
    }

    /* Look up or create an entry */
    brlocator.locator = rlocator;
    brlocator.backend = backend;
    reln = hash_search(
        SMgrRelationHash,
        &raw const brlocator as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as SMgrRelation;

    /* Initialize it if not present before */
    if !found {
        /* hash_search already filled in the lookup key */
        (*reln).smgr_targblock = InvalidBlockNumber;
        let mut i: c_int = 0;
        while i <= MAX_FORKNUM {
            *smgr_cached_nblocks(reln, i) = InvalidBlockNumber;
            i += 1;
        }
        (*reln).smgr_which = 0; /* we only have md.c at present */

        /* it is not pinned yet */
        (*reln).pincount = 0;
        dlist_push_tail(&raw mut unpinned_relns, &raw mut (*reln).node);

        /* implementation-specific initialization */
        (*smgrsw_entry((*reln).smgr_which))
            .smgr_open
            .unwrap_unchecked()(reln);
    }

    RESUME_INTERRUPTS();

    reln
}

/*
 * smgrpin() -- Prevent an SMgrRelation object from being destroyed at end of
 *				transaction
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrpin(reln: SMgrRelation) {
    if (*reln).pincount == 0 {
        dlist_delete(&raw mut (*reln).node);
    }
    (*reln).pincount = (*reln).pincount.wrapping_add(1);
}

/*
 * smgrunpin() -- Allow an SMgrRelation object to be destroyed at end of
 *				  transaction
 *
 * The object remains valid, but if there are no other pins on it, it is moved
 * to the unpinned list where it will be destroyed by AtEOXact_SMgr().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrunpin(reln: SMgrRelation) {
    Assert!((*reln).pincount > 0);
    (*reln).pincount = (*reln).pincount.wrapping_sub(1);
    if (*reln).pincount == 0 {
        dlist_push_tail(&raw mut unpinned_relns, &raw mut (*reln).node);
    }
}

/*
 * smgrdestroy() -- Delete an SMgrRelation object.
 */
unsafe fn smgrdestroy(reln: SMgrRelation) {
    pg_func!(smgrdestroy);
    let mut forknum: ForkNumber;

    Assert!((*reln).pincount == 0);

    HOLD_INTERRUPTS();

    forknum = 0;
    while forknum <= MAX_FORKNUM {
        (*smgrsw_entry((*reln).smgr_which))
            .smgr_close
            .unwrap_unchecked()(reln, forknum);
        forknum += 1;
    }

    dlist_delete(&raw mut (*reln).node);

    if hash_search(
        SMgrRelationHash,
        &raw const (*reln).smgr_rlocator as *const c_void,
        HASH_REMOVE,
        null_mut(),
    )
    .is_null()
    {
        elog!(ERROR, "SMgrRelation hashtable corrupted");
    }

    RESUME_INTERRUPTS();
}

/*
 * smgrrelease() -- Release all resources used by this object.
 *
 * The object remains valid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrrelease(reln: SMgrRelation) {
    HOLD_INTERRUPTS();

    let mut forknum: ForkNumber = 0;
    while forknum <= MAX_FORKNUM {
        (*smgrsw_entry((*reln).smgr_which))
            .smgr_close
            .unwrap_unchecked()(reln, forknum);
        *smgr_cached_nblocks(reln, forknum) = InvalidBlockNumber;
        forknum += 1;
    }
    (*reln).smgr_targblock = InvalidBlockNumber;

    RESUME_INTERRUPTS();
}

/*
 * smgrclose() -- Close an SMgrRelation object.
 *
 * The SMgrRelation reference should not be used after this call.  However,
 * because we don't keep track of the references returned by smgropen(), we
 * don't know if there are other references still pointing to the same object,
 * so we cannot remove the SMgrRelation object yet.  Therefore, this is just a
 * synonym for smgrrelease() at the moment.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrclose(reln: SMgrRelation) {
    smgrrelease(reln);
}

/*
 * smgrdestroyall() -- Release resources used by all unpinned objects.
 *
 * It must be known that there are no pointers to SMgrRelations, other than
 * those pinned with smgrpin().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrdestroyall() {
    let mut iter: dlist_mutable_iter = core::mem::zeroed(); /* uninitialized in the C */

    /* seems unsafe to accept interrupts while in a dlist_foreach_modify() */
    HOLD_INTERRUPTS();

    /*
     * Zap all unpinned SMgrRelations.  We rely on smgrdestroy() to remove
     * each one from the list.
     */
    dlist_foreach_modify!(iter, &raw mut unpinned_relns, {
        let rel: SMgrRelation = dlist_container!(SMgrRelationData, node, iter.cur);

        smgrdestroy(rel);
    });

    RESUME_INTERRUPTS();
}

/*
 * smgrreleaseall() -- Release resources used by all objects.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrreleaseall() {
    let mut status: HASH_SEQ_STATUS = core::mem::zeroed(); /* uninitialized in the C */
    let mut reln: SMgrRelation;

    /* Nothing to do if hashtable not set up */
    if SMgrRelationHash.is_null() {
        return;
    }

    /* seems unsafe to accept interrupts while iterating */
    HOLD_INTERRUPTS();

    hash_seq_init(&raw mut status, SMgrRelationHash);

    loop {
        reln = hash_seq_search(&raw mut status) as SMgrRelation;
        if reln.is_null() {
            break;
        }
        smgrrelease(reln);
    }

    RESUME_INTERRUPTS();
}

/*
 * smgrreleaserellocator() -- Release resources for given RelFileLocator, if
 *							  it's open.
 *
 * This has the same effects as smgrrelease(smgropen(rlocator)), but avoids
 * uselessly creating a hashtable entry only to drop it again when no
 * such entry exists already.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrreleaserellocator(rlocator: RelFileLocatorBackend) {
    let reln: SMgrRelation;

    /* Nothing to do if hashtable not set up */
    if SMgrRelationHash.is_null() {
        return;
    }

    reln = hash_search(
        SMgrRelationHash,
        &raw const rlocator as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as SMgrRelation;
    if !reln.is_null() {
        smgrrelease(reln);
    }
}

/*
 * smgrexists() -- Does the underlying file for a fork exist?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrexists(reln: SMgrRelation, forknum: ForkNumber) -> bool {
    let ret: bool;

    HOLD_INTERRUPTS();
    ret = (*smgrsw_entry((*reln).smgr_which))
        .smgr_exists
        .unwrap_unchecked()(reln, forknum);
    RESUME_INTERRUPTS();

    ret
}

/*
 * smgrcreate() -- Create a new relation.
 *
 * Given an already-created (but presumably unused) SMgrRelation,
 * cause the underlying disk file or other storage for the fork
 * to be created.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrcreate(reln: SMgrRelation, forknum: ForkNumber, isRedo: bool) {
    HOLD_INTERRUPTS();
    (*smgrsw_entry((*reln).smgr_which))
        .smgr_create
        .unwrap_unchecked()(reln, forknum, isRedo);
    RESUME_INTERRUPTS();
}

/*
 * smgrdosyncall() -- Immediately sync all forks of all given relations
 *
 * All forks of all given relations are synced out to the store.
 *
 * This is equivalent to FlushRelationBuffers() for each smgr relation,
 * then calling smgrimmedsync() for all forks of each relation, but it's
 * significantly quicker so should be preferred when possible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrdosyncall(rels: *mut SMgrRelation, nrels: c_int) {
    #[allow(unused_assignments)] /* the C's initializer, reassigned by its for loop */
    let mut i: c_int = 0;
    let mut forknum: ForkNumber;

    if nrels == 0 {
        return;
    }

    FlushRelationsAllBuffers(rels, nrels);

    HOLD_INTERRUPTS();

    /*
     * Sync the physical file(s).
     */
    i = 0;
    while i < nrels {
        let which: c_int = (**rels.offset(i as isize)).smgr_which;

        forknum = 0;
        while forknum <= MAX_FORKNUM {
            if (*smgrsw_entry(which)).smgr_exists.unwrap_unchecked()(
                *rels.offset(i as isize),
                forknum,
            ) {
                (*smgrsw_entry(which)).smgr_immedsync.unwrap_unchecked()(
                    *rels.offset(i as isize),
                    forknum,
                );
            }
            forknum += 1;
        }
        i += 1;
    }

    RESUME_INTERRUPTS();
}

/*
 * smgrdounlinkall() -- Immediately unlink all forks of all given relations
 *
 * All forks of all given relations are removed from the store.  This
 * should not be used during transactional operations, since it can't be
 * undone.
 *
 * If isRedo is true, it is okay for the underlying file(s) to be gone
 * already.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrdounlinkall(rels: *mut SMgrRelation, nrels: c_int, isRedo: bool) {
    #[allow(unused_assignments)] /* the C's initializer, reassigned by its for loop */
    let mut i: c_int = 0;
    let rlocators: *mut RelFileLocatorBackend;
    let mut forknum: ForkNumber;

    if nrels == 0 {
        return;
    }

    /*
     * It would be unsafe to process interrupts between DropRelationBuffers()
     * and unlinking the underlying files. This probably should be a critical
     * section, but we're not there yet.
     */
    HOLD_INTERRUPTS();

    /*
     * Get rid of any remaining buffers for the relations.  bufmgr will just
     * drop them without bothering to write the contents.
     */
    DropRelationsAllBuffers(rels, nrels);

    /*
     * create an array which contains all relations to be dropped, and close
     * each relation's forks at the smgr level while at it
     */
    rlocators = palloc_array::<RelFileLocatorBackend>(nrels as Size);
    i = 0;
    while i < nrels {
        let rlocator: RelFileLocatorBackend = (**rels.offset(i as isize)).smgr_rlocator;
        let which: c_int = (**rels.offset(i as isize)).smgr_which;

        *rlocators.offset(i as isize) = rlocator;

        /* Close the forks at smgr level */
        forknum = 0;
        while forknum <= MAX_FORKNUM {
            (*smgrsw_entry(which)).smgr_close.unwrap_unchecked()(*rels.offset(i as isize), forknum);
            forknum += 1;
        }
        i += 1;
    }

    /*
     * Send a shared-inval message to force other backends to close any
     * dangling smgr references they may have for these rels.  We should do
     * this before starting the actual unlinking, in case we fail partway
     * through that step.  Note that the sinval messages will eventually come
     * back to this backend, too, and thereby provide a backstop that we
     * closed our own smgr rel.
     */
    i = 0;
    while i < nrels {
        CacheInvalidateSmgr(*rlocators.offset(i as isize));
        i += 1;
    }

    /*
     * Delete the physical file(s).
     *
     * Note: smgr_unlink must treat deletion failure as a WARNING, not an
     * ERROR, because we've already decided to commit or abort the current
     * xact.
     */

    i = 0;
    while i < nrels {
        let which: c_int = (**rels.offset(i as isize)).smgr_which;

        forknum = 0;
        while forknum <= MAX_FORKNUM {
            (*smgrsw_entry(which)).smgr_unlink.unwrap_unchecked()(
                *rlocators.offset(i as isize),
                forknum,
                isRedo,
            );
            forknum += 1;
        }
        i += 1;
    }

    pfree(rlocators as *mut c_void);

    RESUME_INTERRUPTS();
}

/*
 * smgrextend() -- Add a new block to a file.
 *
 * The semantics are nearly the same as smgrwrite(): write at the
 * specified position.  However, this is to be used for the case of
 * extending a relation (i.e., blocknum is at or beyond the current
 * EOF).  Note that we assume writing a block beyond current EOF
 * causes intervening file space to become filled with zeroes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrextend(
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    buffer: *const c_void,
    skipFsync: bool,
) {
    HOLD_INTERRUPTS();

    (*smgrsw_entry((*reln).smgr_which))
        .smgr_extend
        .unwrap_unchecked()(reln, forknum, blocknum, buffer, skipFsync);

    /*
     * Normally we expect this to increase nblocks by one, but if the cached
     * value isn't as expected, just invalidate it so the next call asks the
     * kernel.
     */
    if *smgr_cached_nblocks(reln, forknum) == blocknum {
        *smgr_cached_nblocks(reln, forknum) = blocknum.wrapping_add(1);
    } else {
        *smgr_cached_nblocks(reln, forknum) = InvalidBlockNumber;
    }

    RESUME_INTERRUPTS();
}

/*
 * smgrzeroextend() -- Add new zeroed out blocks to a file.
 *
 * Similar to smgrextend(), except the relation can be extended by
 * multiple blocks at once and the added blocks will be filled with
 * zeroes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrzeroextend(
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    nblocks: c_int,
    skipFsync: bool,
) {
    HOLD_INTERRUPTS();

    (*smgrsw_entry((*reln).smgr_which))
        .smgr_zeroextend
        .unwrap_unchecked()(reln, forknum, blocknum, nblocks, skipFsync);

    /*
     * Normally we expect this to increase the fork size by nblocks, but if
     * the cached value isn't as expected, just invalidate it so the next call
     * asks the kernel.
     */
    if *smgr_cached_nblocks(reln, forknum) == blocknum {
        *smgr_cached_nblocks(reln, forknum) = blocknum.wrapping_add(nblocks as BlockNumber);
    } else {
        *smgr_cached_nblocks(reln, forknum) = InvalidBlockNumber;
    }

    RESUME_INTERRUPTS();
}

/*
 * smgrprefetch() -- Initiate asynchronous read of the specified block of a relation.
 *
 * In recovery only, this can return false to indicate that a file
 * doesn't exist (presumably it has been dropped by a later WAL
 * record).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrprefetch(
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    nblocks: c_int,
) -> bool {
    let ret: bool;

    HOLD_INTERRUPTS();
    ret = (*smgrsw_entry((*reln).smgr_which))
        .smgr_prefetch
        .unwrap_unchecked()(reln, forknum, blocknum, nblocks);
    RESUME_INTERRUPTS();

    ret
}

/*
 * smgrmaxcombine() - Return the maximum number of total blocks that can be
 *				 combined with an IO starting at blocknum.
 *
 * The returned value includes the IO for blocknum itself.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrmaxcombine(
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
) -> uint32 {
    let ret: uint32;

    HOLD_INTERRUPTS();
    ret = (*smgrsw_entry((*reln).smgr_which))
        .smgr_maxcombine
        .unwrap_unchecked()(reln, forknum, blocknum);
    RESUME_INTERRUPTS();

    ret
}

/*
 * smgrreadv() -- read a particular block range from a relation into the
 *				 supplied buffers.
 *
 * This routine is called from the buffer manager in order to
 * instantiate pages in the shared buffer cache.  All storage managers
 * return pages in the format that POSTGRES expects.
 *
 * If more than one block is intended to be read, callers need to use
 * smgrmaxcombine() to check how many blocks can be combined into one IO.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrreadv(
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    buffers: *mut *mut c_void,
    nblocks: BlockNumber,
) {
    HOLD_INTERRUPTS();
    (*smgrsw_entry((*reln).smgr_which))
        .smgr_readv
        .unwrap_unchecked()(reln, forknum, blocknum, buffers, nblocks);
    RESUME_INTERRUPTS();
}

/*
 * smgrstartreadv() -- asynchronous version of smgrreadv()
 *
 * This starts an asynchronous readv IO using the IO handle `ioh`. Other than
 * `ioh` all parameters are the same as smgrreadv().
 *
 * Completion callbacks above smgr will be passed the result as the number of
 * successfully read blocks if the read [partially] succeeds (Buffers for
 * blocks not successfully read might bear unspecified modifications, up to
 * the full nblocks). This maintains the abstraction that smgr operates on the
 * level of blocks, rather than bytes.
 *
 * Compared to smgrreadv(), more responsibilities fall on the caller:
 * - Partial reads need to be handled by the caller re-issuing IO for the
 *   unread blocks
 * - smgr will ereport(LOG_SERVER_ONLY) some problems, but higher layers are
 *   responsible for pgaio_result_report() to mirror that news to the user (if
 *   the IO results in PGAIO_RS_WARNING) or abort the (sub)transaction (if
 *   PGAIO_RS_ERROR).
 * - Under Valgrind, the "buffers" memory may or may not change status to
 *   DEFINED, depending on io_method and concurrent activity.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrstartreadv(
    ioh: *mut PgAioHandle,
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    buffers: *mut *mut c_void,
    nblocks: BlockNumber,
) {
    HOLD_INTERRUPTS();
    (*smgrsw_entry((*reln).smgr_which))
        .smgr_startreadv
        .unwrap_unchecked()(ioh, reln, forknum, blocknum, buffers, nblocks);
    RESUME_INTERRUPTS();
}

/*
 * smgrwritev() -- Write the supplied buffers out.
 *
 * This is to be used only for updating already-existing blocks of a
 * relation (ie, those before the current EOF).  To extend a relation,
 * use smgrextend().
 *
 * This is not a synchronous write -- the block is not necessarily
 * on disk at return, only dumped out to the kernel.  However,
 * provisions will be made to fsync the write before the next checkpoint.
 *
 * NB: The mechanism to ensure fsync at next checkpoint assumes that there is
 * something that prevents a concurrent checkpoint from "racing ahead" of the
 * write.  One way to prevent that is by holding a lock on the buffer; the
 * buffer manager's writes are protected by that.  The bulk writer facility
 * in bulk_write.c checks the redo pointer and calls smgrimmedsync() if a
 * checkpoint happened; that relies on the fact that no other backend can be
 * concurrently modifying the page.
 *
 * skipFsync indicates that the caller will make other provisions to
 * fsync the relation, so we needn't bother.  Temporary relations also
 * do not require fsync.
 *
 * If more than one block is intended to be read, callers need to use
 * smgrmaxcombine() to check how many blocks can be combined into one IO.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrwritev(
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    buffers: *mut *const c_void,
    nblocks: BlockNumber,
    skipFsync: bool,
) {
    HOLD_INTERRUPTS();
    (*smgrsw_entry((*reln).smgr_which))
        .smgr_writev
        .unwrap_unchecked()(reln, forknum, blocknum, buffers, nblocks, skipFsync);
    RESUME_INTERRUPTS();
}

/*
 * smgrwriteback() -- Trigger kernel writeback for the supplied range of
 *					   blocks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrwriteback(
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    nblocks: BlockNumber,
) {
    HOLD_INTERRUPTS();
    (*smgrsw_entry((*reln).smgr_which))
        .smgr_writeback
        .unwrap_unchecked()(reln, forknum, blocknum, nblocks);
    RESUME_INTERRUPTS();
}

/*
 * smgrnblocks() -- Calculate the number of blocks in the
 *					supplied relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrnblocks(reln: SMgrRelation, forknum: ForkNumber) -> BlockNumber {
    let mut result: BlockNumber;

    /* Check and return if we get the cached value for the number of blocks. */
    result = smgrnblocks_cached(reln, forknum);
    if result != InvalidBlockNumber {
        return result;
    }

    HOLD_INTERRUPTS();

    result = (*smgrsw_entry((*reln).smgr_which))
        .smgr_nblocks
        .unwrap_unchecked()(reln, forknum);

    *smgr_cached_nblocks(reln, forknum) = result;

    RESUME_INTERRUPTS();

    result
}

/*
 * smgrnblocks_cached() -- Get the cached number of blocks in the supplied
 *						   relation.
 *
 * Returns an InvalidBlockNumber when not in recovery and when the relation
 * fork size is not cached.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrnblocks_cached(
    reln: SMgrRelation,
    forknum: ForkNumber,
) -> BlockNumber {
    /*
     * For now, this function uses cached values only in recovery due to lack
     * of a shared invalidation mechanism for changes in file size.  Code
     * elsewhere reads smgr_cached_nblocks and copes with stale data.
     */
    if InRecovery && *smgr_cached_nblocks(reln, forknum) != InvalidBlockNumber {
        return *smgr_cached_nblocks(reln, forknum);
    }

    InvalidBlockNumber
}

/*
 * smgrtruncate() -- Truncate the given forks of supplied relation to
 *					 each specified numbers of blocks
 *
 * The truncation is done immediately, so this can't be rolled back.
 *
 * The caller must hold AccessExclusiveLock on the relation, to ensure that
 * other backends receive the smgr invalidation event that this function sends
 * before they access any forks of the relation again.  The current size of
 * the forks should be provided in old_nblocks.  This function should normally
 * be called in a critical section, but the current size must be checked
 * outside the critical section, and no interrupts or smgr functions relating
 * to this relation should be called in between.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrtruncate(
    reln: SMgrRelation,
    forknum: *mut ForkNumber,
    nforks: c_int,
    old_nblocks: *mut BlockNumber,
    nblocks: *mut BlockNumber,
) {
    let mut i: c_int;

    /*
     * Get rid of any buffers for the about-to-be-deleted blocks. bufmgr will
     * just drop them without bothering to write the contents.
     */
    DropRelationBuffers(reln, forknum, nforks, nblocks);

    /*
     * Send a shared-inval message to force other backends to close any smgr
     * references they may have for this rel.  This is useful because they
     * might have open file pointers to segments that got removed, and/or
     * smgr_targblock variables pointing past the new rel end.  (The inval
     * message will come back to our backend, too, causing a
     * probably-unnecessary local smgr flush.  But we don't expect that this
     * is a performance-critical path.)  As in the unlink code, we want to be
     * sure the message is sent before we start changing things on-disk.
     */
    CacheInvalidateSmgr((*reln).smgr_rlocator);

    /* Do the truncation */
    i = 0;
    while i < nforks {
        /* Make the cached size invalid if we encounter an error. */
        *smgr_cached_nblocks(reln, *forknum.offset(i as isize)) = InvalidBlockNumber;

        (*smgrsw_entry((*reln).smgr_which))
            .smgr_truncate
            .unwrap_unchecked()(
            reln,
            *forknum.offset(i as isize),
            *old_nblocks.offset(i as isize),
            *nblocks.offset(i as isize),
        );

        /*
         * We might as well update the local smgr_cached_nblocks values. The
         * smgr cache inval message that this function sent will cause other
         * backends to invalidate their copies of smgr_cached_nblocks, and
         * these ones too at the next command boundary. But ensure they aren't
         * outright wrong until then.
         *
         * We can have nblocks > old_nblocks when a relation was truncated
         * multiple times, a replica applied all the truncations, and later
         * restarts from a restartpoint located before the truncations. The
         * relation on disk will be the size of the last truncate. When
         * replaying the first truncate, we will have nblocks > current size.
         * In such cases, smgr_truncate does nothing, so set the cached size
         * to the old size rather than the requested size.
         */
        *smgr_cached_nblocks(reln, *forknum.offset(i as isize)) =
            if *nblocks.offset(i as isize) > *old_nblocks.offset(i as isize) {
                *old_nblocks.offset(i as isize)
            } else {
                *nblocks.offset(i as isize)
            };
        i += 1;
    }
}

/*
 * smgrregistersync() -- Request a relation to be sync'd at next checkpoint
 *
 * This can be used after calling smgrwrite() or smgrextend() with skipFsync =
 * true, to register the fsyncs that were skipped earlier.
 *
 * Note: be mindful that a checkpoint could already have happened between the
 * smgrwrite or smgrextend calls and this!  In that case, the checkpoint
 * already missed fsyncing this relation, and you should use smgrimmedsync
 * instead.  Most callers should use the bulk loading facility in bulk_write.c
 * which handles all that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrregistersync(reln: SMgrRelation, forknum: ForkNumber) {
    HOLD_INTERRUPTS();
    (*smgrsw_entry((*reln).smgr_which))
        .smgr_registersync
        .unwrap_unchecked()(reln, forknum);
    RESUME_INTERRUPTS();
}

/*
 * smgrimmedsync() -- Force the specified relation to stable storage.
 *
 * Synchronously force all previous writes to the specified relation
 * down to disk.
 *
 * This is useful for building completely new relations (eg, new
 * indexes).  Instead of incrementally WAL-logging the index build
 * steps, we can just write completed index pages to disk with smgrwrite
 * or smgrextend, and then fsync the completed index file before
 * committing the transaction.  (This is sufficient for purposes of
 * crash recovery, since it effectively duplicates forcing a checkpoint
 * for the completed index.  But it is *not* sufficient if one wishes
 * to use the WAL log for PITR or replication purposes: in that case
 * we have to make WAL entries as well.)
 *
 * The preceding writes should specify skipFsync = true to avoid
 * duplicative fsyncs.
 *
 * Note that you need to do FlushRelationBuffers() first if there is
 * any possibility that there are dirty buffers for the relation;
 * otherwise the sync is not very meaningful.
 *
 * Most callers should use the bulk loading facility in bulk_write.c
 * instead of calling this directly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgrimmedsync(reln: SMgrRelation, forknum: ForkNumber) {
    HOLD_INTERRUPTS();
    (*smgrsw_entry((*reln).smgr_which))
        .smgr_immedsync
        .unwrap_unchecked()(reln, forknum);
    RESUME_INTERRUPTS();
}

/*
 * Return fd for the specified block number and update *off to the appropriate
 * position.
 *
 * This is only to be used for when AIO needs to perform the IO in a different
 * process than where it was issued (e.g. in an IO worker).
 */
unsafe fn smgrfd(
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    off: *mut uint32,
) -> c_int {
    let fd: c_int;

    /*
     * The caller needs to prevent interrupts from being processed, otherwise
     * the FD could be closed prematurely.
     */
    Assert!(!INTERRUPTS_CAN_BE_PROCESSED());

    fd = (*smgrsw_entry((*reln).smgr_which))
        .smgr_fd
        .unwrap_unchecked()(reln, forknum, blocknum, off);

    fd
}

/*
 * AtEOXact_SMgr
 *
 * This routine is called during transaction commit or abort (it doesn't
 * particularly care which).  All unpinned SMgrRelation objects are destroyed.
 *
 * We do this as a compromise between wanting transient SMgrRelations to
 * live awhile (to amortize the costs of blind writes of multiple blocks)
 * and needing them to not live forever (since we're probably holding open
 * a kernel file descriptor for the underlying file, and we need to ensure
 * that gets closed reasonably soon if the file gets deleted).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_SMgr() {
    smgrdestroyall();
}

/*
 * This routine is called when we are ordered to release all open files by a
 * ProcSignalBarrier.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessBarrierSmgrRelease() -> bool {
    smgrreleaseall();
    true
}

/*
 * sd->smgr.forkNum: a ForkNumber bit-field of 8 bits.  ForkNumber is an
 * enum with a negative member (InvalidForkNumber), so its type is int and
 * the bit-field is signed: the C's read sign-extends the 8 bits.  The
 * bindings' accessor does not, so this does.
 */
#[inline(always)]
unsafe fn aio_smgr_forkNum(sd: *const PgAioTargetData) -> ForkNumber {
    PgAioTargetData__bindgen_ty_1::forkNum_raw(&raw const (*sd).smgr) as i8 as ForkNumber
}

/*
 * Set target of the IO handle to be smgr and initialize all the relevant
 * pieces of data.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_set_target_smgr(
    ioh: *mut PgAioHandle,
    smgr: *mut SMgrRelationData,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    nblocks: c_int,
    skip_fsync: bool,
) {
    let sd: *mut PgAioTargetData = pgaio_io_get_target_data(ioh);

    pgaio_io_set_target(ioh, PGAIO_TID_SMGR);

    /* backend is implied via IO owner */
    (*sd).smgr.rlocator = (*smgr).smgr_rlocator.locator;
    PgAioTargetData__bindgen_ty_1::set_forkNum_raw(&raw mut (*sd).smgr, forknum);
    (*sd).smgr.blockNum = blocknum;
    (*sd).smgr.nblocks = nblocks as BlockNumber;
    PgAioTargetData__bindgen_ty_1::set_is_temp_raw(&raw mut (*sd).smgr, SmgrIsTemp(smgr));
    /* Temp relations should never be fsync'd */
    PgAioTargetData__bindgen_ty_1::set_skip_fsync_raw(
        &raw mut (*sd).smgr,
        skip_fsync && !SmgrIsTemp(smgr),
    );
}

/*
 * Callback for the smgr AIO target, to reopen the file (e.g. because the IO
 * is executed in a worker).
 */
unsafe extern "C" fn smgr_aio_reopen(ioh: *mut PgAioHandle) {
    let sd: *mut PgAioTargetData = pgaio_io_get_target_data(ioh);
    let od: *mut PgAioOpData = pgaio_io_get_op_data(ioh);
    let reln: SMgrRelation;
    let procno: ProcNumber;
    let mut off: uint32 = 0;

    /*
     * The caller needs to prevent interrupts from being processed, otherwise
     * the FD could be closed again before we get to executing the IO.
     */
    Assert!(!INTERRUPTS_CAN_BE_PROCESSED());

    if PgAioTargetData__bindgen_ty_1::is_temp_raw(&raw const (*sd).smgr) {
        procno = pgaio_io_get_owner(ioh);
    } else {
        procno = INVALID_PROC_NUMBER;
    }

    reln = smgropen((*sd).smgr.rlocator, procno);
    match pgaio_io_get_op(ioh) {
        PGAIO_OP_INVALID => {
            pg_unreachable();
        }
        PGAIO_OP_READV => {
            (*od).read.fd = smgrfd(
                reln,
                aio_smgr_forkNum(sd),
                (*sd).smgr.blockNum,
                &raw mut off,
            );
            Assert!(off as uint64 == (*od).read.offset);
        }
        PGAIO_OP_WRITEV => {
            (*od).write.fd = smgrfd(
                reln,
                aio_smgr_forkNum(sd),
                (*sd).smgr.blockNum,
                &raw mut off,
            );
            Assert!(off as uint64 == (*od).write.offset);
        }
        _ => {}
    }
}

/*
 * Callback for the smgr AIO target, describing the target of the IO.
 */
unsafe extern "C" fn smgr_aio_describe_identity(sd: *const PgAioTargetData) -> *mut c_char {
    let path: RelPathStr;
    let desc: *mut c_char;

    path = relpathbackend(
        (*sd).smgr.rlocator,
        if PgAioTargetData__bindgen_ty_1::is_temp_raw(&raw const (*sd).smgr) {
            MyProcNumber
        } else {
            INVALID_PROC_NUMBER
        },
        aio_smgr_forkNum(sd),
    );

    if (*sd).smgr.nblocks == 0 {
        desc = psprintf!(_("file \"%s\""), path.str_.as_ptr());
    } else if (*sd).smgr.nblocks == 1 {
        desc = psprintf!(
            _("block %u in file \"%s\""),
            (*sd).smgr.blockNum,
            path.str_.as_ptr()
        );
    } else {
        desc = psprintf!(
            _("blocks %u..%u in file \"%s\""),
            (*sd).smgr.blockNum,
            (*sd)
                .smgr
                .blockNum
                .wrapping_add((*sd).smgr.nblocks)
                .wrapping_sub(1),
            path.str_.as_ptr()
        );
    }

    desc
}

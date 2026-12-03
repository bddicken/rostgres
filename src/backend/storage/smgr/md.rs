/*-------------------------------------------------------------------------
 *
 * md.rs
 *	  This code manages relations that reside on magnetic disk.
 *
 * Or at least, that was what the Berkeley folk had in mind when they named
 * this file.  In reality, what this code provides is an interface from
 * the smgr API to Unix-like filesystem APIs, so it will work with any type
 * of device for which the operating system provides filesystem support.
 * It doesn't matter whether the bits are on spinning rust or some other
 * storage technology.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/smgr/md.rs
 *
 * Ported from md.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{ENOENT, ENOSPC, errno, memset, strcpy};
use pg_sys::*;

pg_check_decl!(mdinit());
pg_check_decl!(mdexists(_, _));
pg_check_decl!(mdcreate(_, _, _));
pg_check_decl!(mdunlink(_, _, _));
pg_check_decl!(mdextend(_, _, _, _, _));
pg_check_decl!(mdzeroextend(_, _, _, _, _));
pg_check_decl!(mdopen(_));
pg_check_decl!(mdclose(_, _));
pg_check_decl!(mdprefetch(_, _, _, _));
pg_check_decl!(mdmaxcombine(_, _, _));
pg_check_decl!(mdreadv(_, _, _, _, _));
pg_check_decl!(mdstartreadv(_, _, _, _, _, _));
pg_check_decl!(mdwritev(_, _, _, _, _, _));
pg_check_decl!(mdwriteback(_, _, _, _));
pg_check_decl!(mdnblocks(_, _));
pg_check_decl!(mdtruncate(_, _, _, _));
pg_check_decl!(mdregistersync(_, _));
pg_check_decl!(mdimmedsync(_, _));
pg_check_decl!(mdfd(_, _, _, _));
pg_check_decl!(ForgetDatabaseSyncRequests(_));
pg_check_decl!(DropRelationFiles(_, _, _));
pg_check_decl!(mdsyncfiletag(_, _));
pg_check_decl!(mdunlinkfiletag(_, _));
pg_check_decl!(mdfiletagmatches(_, _));

/*
 * The magnetic disk storage manager keeps track of open file
 * descriptors in its own descriptor pool.  This is done to make it
 * easier to support relations that are larger than the operating
 * system's file size limit (often 2GBytes).  In order to do that,
 * we break relations up into "segment" files that are each shorter than
 * the OS file size limit.  The segment size is set by the RELSEG_SIZE
 * configuration constant in pg_config.h.
 *
 * On disk, a relation must consist of consecutively numbered segment
 * files in the pattern
 *	-- Zero or more full segments of exactly RELSEG_SIZE blocks each
 *	-- Exactly one partial segment of size 0 <= size < RELSEG_SIZE blocks
 *	-- Optionally, any number of inactive segments of size 0 blocks.
 * The full and partial segments are collectively the "active" segments.
 * Inactive segments are those that once contained data but are currently
 * not needed because of an mdtruncate() operation.  The reason for leaving
 * them present at size zero, rather than unlinking them, is that other
 * backends and/or the checkpointer might be holding open file references to
 * such segments.  If the relation expands again after mdtruncate(), such
 * that a deactivated segment becomes active again, it is important that
 * such file references still be valid --- else data might get written
 * out to an unlinked old copy of a segment file that will eventually
 * disappear.
 *
 * RELSEG_SIZE must fit into BlockNumber; but since we expose its value
 * as an integer GUC, it actually needs to fit in signed int.  It's worth
 * having a cross-check for this since configure's --with-segsize options
 * could let people select insane values.
 */
const _: () = assert!(
    RELSEG_SIZE > 0 && RELSEG_SIZE as i64 <= c_int::MAX as i64,
    "RELSEG_SIZE must fit in an integer"
);

/*
 * File descriptors are stored in the per-fork md_seg_fds arrays inside
 * SMgrRelation. The length of these arrays is stored in md_num_open_segs.
 * Note that a fork's md_num_open_segs having a specific value does not
 * necessarily mean the relation doesn't have additional segments; we may
 * just not have opened the next segment yet.  (We could not have "all
 * segments are in the array" as an invariant anyway, since another backend
 * could extend the relation while we aren't looking.)  We do not have
 * entries for inactive segments, however; as soon as we find a partial
 * segment, we assume that any subsequent segments are inactive.
 *
 * The entire MdfdVec array is palloc'd in the MdCxt memory context.
 */

/* typedef struct _MdfdVec { ... } MdfdVec; (opaque in storage/smgr.h) */
#[repr(C)]
struct MdfdVec {
    mdfd_vfd: File,          /* fd number in fd.c's pool */
    mdfd_segno: BlockNumber, /* segment number, from 0 */
}

/* The C's layout (sizeof and offsetof on the C struct, arm64). */
const _: () = assert!(size_of::<MdfdVec>() == 8);
const _: () = assert!(offset_of!(MdfdVec, mdfd_vfd) == 0);
const _: () = assert!(offset_of!(MdfdVec, mdfd_segno) == 4);

static mut MdCxt: MemoryContext = null_mut(); /* context for all MdfdVec objects */

/*
 * reln->md_num_open_segs[forknum] and reln->md_seg_fds[forknum], as the C
 * indexes them: by address, without a bounds check (a bounds check would
 * panic where the C reads out of bounds).  md_seg_fds holds pointers to the
 * opaque struct _MdfdVec of the bindings; they are this file's MdfdVec.
 */
#[inline(always)]
unsafe fn md_num_open_segs(reln: SMgrRelation, forknum: ForkNumber) -> *mut c_int {
    (&raw mut (*reln).md_num_open_segs)
        .cast::<c_int>()
        .offset(forknum as isize)
}

#[inline(always)]
unsafe fn md_seg_fds(reln: SMgrRelation, forknum: ForkNumber) -> *mut *mut MdfdVec {
    (&raw mut (*reln).md_seg_fds)
        .cast::<*mut MdfdVec>()
        .offset(forknum as isize)
}

/* Populate a file tag describing an md.c segment file. */
/*
 * #define INIT_MD_FILETAG(a,xx_rlocator,xx_forknum,xx_segno) \
 * ( \
 *	memset(&(a), 0, sizeof(FileTag)), \
 *	(a).handler = SYNC_HANDLER_MD, \
 *	(a).rlocator = (xx_rlocator), \
 *	(a).forknum = (xx_forknum), \
 *	(a).segno = (xx_segno) \
 * )
 *
 * Takes the address of the tag; the memset zeroes its padding too, which
 * sync.c hashes.  forknum is converted to the int16 field and segno to the
 * uint64 one, as the assignments do.
 */
#[inline(always)]
unsafe fn INIT_MD_FILETAG(
    a: *mut FileTag,
    xx_rlocator: RelFileLocator,
    xx_forknum: ForkNumber,
    xx_segno: BlockNumber,
) {
    memset(a.cast::<c_void>(), 0, size_of::<FileTag>());
    (*a).handler = SYNC_HANDLER_MD as int16;
    (*a).rlocator = xx_rlocator;
    (*a).forknum = xx_forknum as int16;
    (*a).segno = xx_segno as uint64;
}

/*** behavior for mdopen & _mdfd_getseg ***/
/* ereport if segment not present */
const EXTENSION_FAIL: c_int = 1 << 0;
/* return NULL if segment not present */
const EXTENSION_RETURN_NULL: c_int = 1 << 1;
/* create new segments as needed */
const EXTENSION_CREATE: c_int = 1 << 2;
/* create new segments if needed during recovery */
const EXTENSION_CREATE_RECOVERY: c_int = 1 << 3;
/* don't try to open a segment, if not already open */
const EXTENSION_DONT_OPEN: c_int = 1 << 5;

/*
 * Fixed-length string to represent paths to files that need to be built by
 * md.c.
 *
 * The maximum number of segments is MaxBlockNumber / RELSEG_SIZE, where
 * RELSEG_SIZE can be set to 1 (for testing only).
 */
/* #define SEGMENT_CHARS	OIDCHARS */
const SEGMENT_CHARS: c_int = OIDCHARS;
/*
 * #define MD_PATH_STR_MAXLEN \
 *	(\
 *		REL_PATH_STR_MAXLEN \
 *		+ sizeof((char)'.') \
 *		+ SEGMENT_CHARS \
 *	)
 *
 * A size_t, by the sizeof.
 */
/* (REL_PATH_STR_MAXLEN is a size_t; SEGMENT_CHARS, an int, is converted) */
const MD_PATH_STR_MAXLEN: usize =
    REL_PATH_STR_MAXLEN + size_of::<c_char>() + SEGMENT_CHARS as usize;

#[repr(C)]
struct MdPathStr {
    str: [c_char; MD_PATH_STR_MAXLEN + 1],
}

/* The C's layout: char str[MD_PATH_STR_MAXLEN + 1], 83 bytes. */
const _: () = assert!(size_of::<MdPathStr>() == 83);

/*
 * local routines
 *
 * static void mdunlinkfork(RelFileLocatorBackend rlocator, ForkNumber forknum,
 *						 bool isRedo);
 * static MdfdVec *mdopenfork(SMgrRelation reln, ForkNumber forknum, int behavior);
 * static void register_dirty_segment(SMgrRelation reln, ForkNumber forknum,
 *								   MdfdVec *seg);
 * static void register_unlink_segment(RelFileLocatorBackend rlocator, ForkNumber forknum,
 *									BlockNumber segno);
 * static void register_forget_request(RelFileLocatorBackend rlocator, ForkNumber forknum,
 *									BlockNumber segno);
 * static void _fdvec_resize(SMgrRelation reln,
 *						  ForkNumber forknum,
 *						  int nseg);
 * static MdPathStr _mdfd_segpath(SMgrRelation reln, ForkNumber forknum,
 *							   BlockNumber segno);
 * static MdfdVec *_mdfd_openseg(SMgrRelation reln, ForkNumber forknum,
 *							  BlockNumber segno, int oflags);
 * static MdfdVec *_mdfd_getseg(SMgrRelation reln, ForkNumber forknum,
 *							 BlockNumber blkno, bool skipFsync, int behavior);
 * static BlockNumber _mdnblocks(SMgrRelation reln, ForkNumber forknum,
 *							  MdfdVec *seg);
 *
 * static PgAioResult md_readv_complete(PgAioHandle *ioh, PgAioResult prior_result, uint8 cb_data);
 * static void md_readv_report(PgAioResult result, const PgAioTargetData *td, int elevel);
 */

#[unsafe(no_mangle)]
pub static aio_md_readv_cb: PgAioHandleCallbacks = PgAioHandleCallbacks {
    stage: None,
    complete_shared: Some(md_readv_complete),
    complete_local: None,
    report: Some(md_readv_report),
};

/* aio_md_readv_cb has the type storage/md.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const PgAioHandleCallbacks; 2] = [
            &raw const pg_sys::aio_md_readv_cb,
            &raw const aio_md_readv_cb,
        ];
    }
};

#[inline]
unsafe fn _mdfd_open_flags() -> c_int {
    let mut flags: c_int = O_RDWR | PG_BINARY;

    if (io_direct_flags & IO_DIRECT_DATA) != 0 {
        /*
         * PG_O_DIRECT is O_DIRECT, or 0x80000000 (an unsigned int in C) where
         * fd.c simulates it with F_NOCACHE (macOS).  `flags |= PG_O_DIRECT`
         * converts the result back to int, which keeps the bits; so does the
         * cast of the twin's value (storage/fd.rs).
         */
        flags |= PG_O_DIRECT as c_int;
    }

    return flags;
}

/*
 * mdinit() -- Initialize private state for magnetic disk storage manager.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdinit() {
    MdCxt = AllocSetContextCreate(
        TopMemoryContext,
        c"MdSmgr",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
}

/*
 * mdexists() -- Does the physical file exist?
 *
 * Note: this will return true for lingering files, with pending deletions
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdexists(reln: SMgrRelation, forknum: ForkNumber) -> bool {
    /*
     * Close it first, to ensure that we notice if the fork has been unlinked
     * since we opened it.  As an optimization, we can skip that in recovery,
     * which already closes relations when dropping them.
     */
    if !InRecovery {
        mdclose(reln, forknum);
    }

    return !mdopenfork(reln, forknum, EXTENSION_RETURN_NULL).is_null();
}

/*
 * mdcreate() -- Create a new relation on magnetic disk.
 *
 * If isRedo is true, it's okay for the relation to exist already.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdcreate(reln: SMgrRelation, forknum: ForkNumber, isRedo: bool) {
    pg_func!(mdcreate);
    let mdfd: *mut MdfdVec;
    let path: RelPathStr;
    let mut fd: File;

    if isRedo && *md_num_open_segs(reln, forknum) > 0 {
        return; /* created and opened already... */
    }

    Assert!(*md_num_open_segs(reln, forknum) == 0);

    /*
     * We may be using the target table space for the first time in this
     * database, so create a per-database subdirectory if needed.
     *
     * XXX this is a fairly ugly violation of module layering, but this seems
     * to be the best place to put the check.  Maybe TablespaceCreateDbspace
     * should be here and not in commands/tablespace.c?  But that would imply
     * importing a lot of stuff that smgr.c oughtn't know, either.
     */
    TablespaceCreateDbspace(
        (*reln).smgr_rlocator.locator.spcOid,
        (*reln).smgr_rlocator.locator.dbOid,
        isRedo,
    );

    path = relpath((*reln).smgr_rlocator, forknum);

    fd = PathNameOpenFile(path.str_.as_ptr(), _mdfd_open_flags() | O_CREAT | O_EXCL);

    if fd < 0 {
        let save_errno: c_int = *errno();

        if isRedo {
            fd = PathNameOpenFile(path.str_.as_ptr(), _mdfd_open_flags());
        }
        if fd < 0 {
            /* be sure to report the error reported by create, not open */
            *errno() = save_errno;
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not create file \"%s\": %m", path.str_.as_ptr())
            );
        }
    }

    _fdvec_resize(reln, forknum, 1);
    mdfd = (*md_seg_fds(reln, forknum)).offset(0);
    (*mdfd).mdfd_vfd = fd;
    (*mdfd).mdfd_segno = 0;

    if !SmgrIsTemp(reln) {
        register_dirty_segment(reln, forknum, mdfd);
    }
}

/*
 * mdunlink() -- Unlink a relation.
 *
 * Note that we're passed a RelFileLocatorBackend --- by the time this is called,
 * there won't be an SMgrRelation hashtable entry anymore.
 *
 * forknum can be a fork number to delete a specific fork, or InvalidForkNumber
 * to delete all forks.
 *
 * For regular relations, we don't unlink the first segment file of the rel,
 * but just truncate it to zero length, and record a request to unlink it after
 * the next checkpoint.  Additional segments can be unlinked immediately,
 * however.  Leaving the empty file in place prevents that relfilenumber
 * from being reused.  The scenario this protects us from is:
 * 1. We delete a relation (and commit, and actually remove its file).
 * 2. We create a new relation, which by chance gets the same relfilenumber as
 *	  the just-deleted one (OIDs must've wrapped around for that to happen).
 * 3. We crash before another checkpoint occurs.
 * During replay, we would delete the file and then recreate it, which is fine
 * if the contents of the file were repopulated by subsequent WAL entries.
 * But if we didn't WAL-log insertions, but instead relied on fsyncing the
 * file after populating it (as we do at wal_level=minimal), the contents of
 * the file would be lost forever.  By leaving the empty file until after the
 * next checkpoint, we prevent reassignment of the relfilenumber until it's
 * safe, because relfilenumber assignment skips over any existing file.
 *
 * Additional segments, if any, are truncated and then unlinked.  The reason
 * for truncating is that other backends may still hold open FDs for these at
 * the smgr level, so that the kernel can't remove the file yet.  We want to
 * reclaim the disk space right away despite that.
 *
 * We do not need to go through this dance for temp relations, though, because
 * we never make WAL entries for temp rels, and so a temp rel poses no threat
 * to the health of a regular rel that has taken over its relfilenumber.
 * The fact that temp rels and regular rels have different file naming
 * patterns provides additional safety.  Other backends shouldn't have open
 * FDs for them, either.
 *
 * We also don't do it while performing a binary upgrade.  There is no reuse
 * hazard in that case, since after a crash or even a simple ERROR, the
 * upgrade fails and the whole cluster must be recreated from scratch.
 * Furthermore, it is important to remove the files from disk immediately,
 * because we may be about to reuse the same relfilenumber.
 *
 * All the above applies only to the relation's main fork; other forks can
 * just be removed immediately, since they are not needed to prevent the
 * relfilenumber from being recycled.  Also, we do not carefully
 * track whether other forks have been created or not, but just attempt to
 * unlink them unconditionally; so we should never complain about ENOENT.
 *
 * If isRedo is true, it's unsurprising for the relation to be already gone.
 * Also, we should remove the file immediately instead of queuing a request
 * for later, since during redo there's no possibility of creating a
 * conflicting relation.
 *
 * Note: we currently just never warn about ENOENT at all.  We could warn in
 * the main-fork, non-isRedo case, but it doesn't seem worth the trouble.
 *
 * Note: any failure should be reported as WARNING not ERROR, because
 * we are usually not in a transaction anymore when this is called.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdunlink(
    rlocator: RelFileLocatorBackend,
    mut forknum: ForkNumber,
    isRedo: bool,
) {
    /* Now do the per-fork work */
    if forknum == InvalidForkNumber {
        forknum = 0;
        while forknum <= MAX_FORKNUM {
            mdunlinkfork(rlocator, forknum, isRedo);
            forknum += 1;
        }
    } else {
        mdunlinkfork(rlocator, forknum, isRedo);
    }
}

/*
 * Truncate a file to release disk space.
 */
unsafe fn do_truncate(path: *const c_char) -> c_int {
    pg_func!(do_truncate);
    let save_errno: c_int;
    let ret: c_int;

    ret = pg_truncate(path, 0);

    /* Log a warning here to avoid repetition in callers. */
    if ret < 0 && *errno() != ENOENT {
        save_errno = *errno();
        ereport!(
            WARNING,
            errcode_for_file_access(),
            errmsg!("could not truncate file \"%s\": %m", path)
        );
        *errno() = save_errno;
    }

    return ret;
}

unsafe fn mdunlinkfork(rlocator: RelFileLocatorBackend, forknum: ForkNumber, isRedo: bool) {
    pg_func!(mdunlinkfork);
    let path: RelPathStr;
    let mut ret: c_int;
    let mut save_errno: c_int;

    path = relpath(rlocator, forknum);

    /*
     * Truncate and then unlink the first segment, or just register a request
     * to unlink it later, as described in the comments for mdunlink().
     */
    if isRedo || IsBinaryUpgrade || forknum != MAIN_FORKNUM || RelFileLocatorBackendIsTemp(rlocator)
    {
        if !RelFileLocatorBackendIsTemp(rlocator) {
            /* Prevent other backends' fds from holding on to the disk space */
            ret = do_truncate(path.str_.as_ptr());

            /* Forget any pending sync requests for the first segment */
            save_errno = *errno();
            register_forget_request(rlocator, forknum, 0 /* first seg */);
            *errno() = save_errno;
        } else {
            ret = 0;
        }

        /* Next unlink the file, unless it was already found to be missing */
        if ret >= 0 || *errno() != ENOENT {
            ret = unlink(path.str_.as_ptr());
            if ret < 0 && *errno() != ENOENT {
                save_errno = *errno();
                ereport!(
                    WARNING,
                    errcode_for_file_access(),
                    errmsg!("could not remove file \"%s\": %m", path.str_.as_ptr())
                );
                *errno() = save_errno;
            }
        }
    } else {
        /* Prevent other backends' fds from holding on to the disk space */
        ret = do_truncate(path.str_.as_ptr());

        /* Register request to unlink first segment later */
        save_errno = *errno();
        register_unlink_segment(rlocator, forknum, 0 /* first seg */);
        *errno() = save_errno;
    }

    /*
     * Delete any additional segments.
     *
     * Note that because we loop until getting ENOENT, we will correctly
     * remove all inactive segments as well as active ones.  Ideally we'd
     * continue the loop until getting exactly that errno, but that risks an
     * infinite loop if the problem is directory-wide (for instance, if we
     * suddenly can't read the data directory itself).  We compromise by
     * continuing after a non-ENOENT truncate error, but stopping after any
     * unlink error.  If there is indeed a directory-wide problem, additional
     * unlink attempts wouldn't work anyway.
     */
    if ret >= 0 || *errno() != ENOENT {
        let mut segpath: MdPathStr = core::mem::zeroed(); /* uninitialized in the C */
        let mut segno: BlockNumber;

        segno = 1;
        loop {
            sprintf!(segpath.str.as_mut_ptr(), "%s.%u", path.str_.as_ptr(), segno);

            if !RelFileLocatorBackendIsTemp(rlocator) {
                /*
                 * Prevent other backends' fds from holding on to the disk
                 * space.  We're done if we see ENOENT, though.
                 */
                if do_truncate(segpath.str.as_ptr()) < 0 && *errno() == ENOENT {
                    break;
                }

                /*
                 * Forget any pending sync requests for this segment before we
                 * try to unlink.
                 */
                register_forget_request(rlocator, forknum, segno);
            }

            if unlink(segpath.str.as_ptr()) < 0 {
                /* ENOENT is expected after the last segment... */
                if *errno() != ENOENT {
                    ereport!(
                        WARNING,
                        errcode_for_file_access(),
                        errmsg!("could not remove file \"%s\": %m", segpath.str.as_ptr())
                    );
                }
                break;
            }
            /* the C's segno++ (uint32: wraps as the C's would) */
            segno = segno.wrapping_add(1);
        }
    }
}

/*
 * mdextend() -- Add a block to the specified relation.
 *
 * The semantics are nearly the same as mdwrite(): write at the
 * specified position.  However, this is to be used for the case of
 * extending a relation (i.e., blocknum is at or beyond the current
 * EOF).  Note that we assume writing a block beyond current EOF
 * causes intervening file space to become filled with zeroes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdextend(
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    buffer: *const c_void,
    skipFsync: bool,
) {
    pg_func!(mdextend);
    let seekpos: pgoff_t;
    let nbytes: c_int;
    let v: *mut MdfdVec;

    /* If this build supports direct I/O, the buffer must be I/O aligned. */
    if PG_O_DIRECT != 0 && PG_IO_ALIGN_SIZE <= BLCKSZ {
        Assert!(buffer as usize == TYPEALIGN(PG_IO_ALIGN_SIZE as usize, buffer as usize));
    }

    /* This assert is too expensive to have on normally ... */
    #[cfg(CHECK_WRITE_VS_EXTEND)]
    Assert!(blocknum >= mdnblocks(reln, forknum));

    /*
     * If a relation manages to grow to 2^32-1 blocks, refuse to extend it any
     * more --- we mustn't create a block whose number actually is
     * InvalidBlockNumber.  (Note that this failure should be unreachable
     * because of upstream checks in bufmgr.c.)
     */
    if blocknum == InvalidBlockNumber {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "cannot extend file \"%s\" beyond %u blocks",
                relpath((*reln).smgr_rlocator, forknum).str_.as_ptr(),
                InvalidBlockNumber
            )
        );
    }

    v = _mdfd_getseg(reln, forknum, blocknum, skipFsync, EXTENSION_CREATE);

    seekpos = BLCKSZ as pgoff_t * (blocknum % (RELSEG_SIZE as BlockNumber)) as pgoff_t;

    Assert!(seekpos < BLCKSZ as pgoff_t * RELSEG_SIZE as pgoff_t);

    /* FileWrite()'s ssize_t is converted to the int nbytes */
    nbytes = FileWrite(
        (*v).mdfd_vfd,
        buffer,
        BLCKSZ as usize,
        seekpos,
        WAIT_EVENT_DATA_FILE_EXTEND,
    ) as c_int;
    if nbytes != BLCKSZ {
        if nbytes < 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not extend file \"%s\": %m",
                    FilePathName((*v).mdfd_vfd)
                ),
                errhint!("Check free disk space.")
            );
        }
        /* short write: complain appropriately */
        ereport!(
            ERROR,
            errcode(ERRCODE_DISK_FULL),
            errmsg!(
                "could not extend file \"%s\": wrote only %d of %d bytes at block %u",
                FilePathName((*v).mdfd_vfd),
                nbytes,
                BLCKSZ,
                blocknum
            ),
            errhint!("Check free disk space.")
        );
    }

    if !skipFsync && !SmgrIsTemp(reln) {
        register_dirty_segment(reln, forknum, v);
    }

    Assert!(_mdnblocks(reln, forknum, v) <= (RELSEG_SIZE as BlockNumber));
}

/*
 * mdzeroextend() -- Add new zeroed out blocks to the specified relation.
 *
 * Similar to mdextend(), except the relation can be extended by multiple
 * blocks at once and the added blocks will be filled with zeroes.
 */
/* Without HAVE_POSIX_FALLOCATE, the code after the elog(ERROR) is dead, as in the C. */
#[cfg_attr(not(HAVE_POSIX_FALLOCATE), allow(unreachable_code))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdzeroextend(
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    nblocks: c_int,
    skipFsync: bool,
) {
    pg_func!(mdzeroextend);
    let mut v: *mut MdfdVec;
    let mut curblocknum: BlockNumber = blocknum;
    let mut remblocks: c_int = nblocks;

    Assert!(nblocks > 0);

    /* This assert is too expensive to have on normally ... */
    #[cfg(CHECK_WRITE_VS_EXTEND)]
    Assert!(blocknum >= mdnblocks(reln, forknum));

    /*
     * If a relation manages to grow to 2^32-1 blocks, refuse to extend it any
     * more --- we mustn't create a block whose number actually is
     * InvalidBlockNumber or larger.
     */
    /* (uint64) blocknum + nblocks: nblocks is converted to uint64 */
    if (blocknum as uint64).wrapping_add(nblocks as uint64) >= InvalidBlockNumber as uint64 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "cannot extend file \"%s\" beyond %u blocks",
                relpath((*reln).smgr_rlocator, forknum).str_.as_ptr(),
                InvalidBlockNumber
            )
        );
    }

    while remblocks > 0 {
        let segstartblock: BlockNumber = curblocknum % (RELSEG_SIZE as BlockNumber);
        let seekpos: pgoff_t = BLCKSZ as pgoff_t * segstartblock as pgoff_t;
        let numblocks: c_int;

        /*
         * segstartblock + remblocks is computed in uint32 and compared with
         * RELSEG_SIZE converted to uint32; RELSEG_SIZE - segstartblock is a
         * uint32, converted to the int numblocks.
         */
        if segstartblock.wrapping_add(remblocks as BlockNumber) > RELSEG_SIZE as BlockNumber {
            numblocks = (RELSEG_SIZE as BlockNumber).wrapping_sub(segstartblock) as c_int;
        } else {
            numblocks = remblocks;
        }

        v = _mdfd_getseg(reln, forknum, curblocknum, skipFsync, EXTENSION_CREATE);

        Assert!(segstartblock < RELSEG_SIZE as BlockNumber);
        Assert!(segstartblock.wrapping_add(numblocks as BlockNumber) <= RELSEG_SIZE as BlockNumber);

        /*
         * If available and useful, use posix_fallocate() (via
         * FileFallocate()) to extend the relation. That's often more
         * efficient than using write(), as it commonly won't cause the kernel
         * to allocate page cache space for the extended pages.
         *
         * However, we don't use FileFallocate() for small extensions, as it
         * defeats delayed allocation on some filesystems. Not clear where
         * that decision should be made though? For now just use a cutoff of
         * 8, anything between 4 and 8 worked OK in some local testing.
         */
        if numblocks > 8 && file_extend_method != FILE_EXTEND_METHOD_WRITE_ZEROS as c_int {
            /*
             * The C's initializer is kept.  With HAVE_POSIX_FALLOCATE it is
             * never read (the if assigns ret, the else raises); without, ret
             * is never read after the elog(ERROR).
             */
            #[allow(unused_assignments)]
            #[cfg_attr(not(HAVE_POSIX_FALLOCATE), allow(unused_variables, unused_mut))]
            let mut ret: c_int = 0;

            /* #ifdef HAVE_POSIX_FALLOCATE */
            #[cfg(HAVE_POSIX_FALLOCATE)]
            {
                if file_extend_method == FILE_EXTEND_METHOD_POSIX_FALLOCATE as c_int {
                    ret = FileFallocate(
                        (*v).mdfd_vfd,
                        seekpos,
                        BLCKSZ as pgoff_t * numblocks as pgoff_t,
                        WAIT_EVENT_DATA_FILE_EXTEND,
                    );
                } else {
                    elog!(
                        ERROR,
                        "unsupported file_extend_method: %d",
                        file_extend_method
                    );
                }
            }
            /* #else: only the block of the else */
            #[cfg(not(HAVE_POSIX_FALLOCATE))]
            {
                elog!(
                    ERROR,
                    "unsupported file_extend_method: %d",
                    file_extend_method
                );
            }
            if ret != 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not extend file \"%s\" with FileFallocate(): %m",
                        FilePathName((*v).mdfd_vfd)
                    ),
                    errhint!("Check free disk space.")
                );
            }
        } else {
            let ret: c_int;

            /*
             * Even if we don't want to use fallocate, we can still extend a
             * bit more efficiently than writing each 8kB block individually.
             * pg_pwrite_zeros() (via FileZero()) uses pg_pwritev_with_retry()
             * to avoid multiple writes or needing a zeroed buffer for the
             * whole length of the extension.
             */
            ret = FileZero(
                (*v).mdfd_vfd,
                seekpos,
                BLCKSZ as pgoff_t * numblocks as pgoff_t,
                WAIT_EVENT_DATA_FILE_EXTEND,
            );
            if ret < 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not extend file \"%s\": %m",
                        FilePathName((*v).mdfd_vfd)
                    ),
                    errhint!("Check free disk space.")
                );
            }
        }

        if !skipFsync && !SmgrIsTemp(reln) {
            register_dirty_segment(reln, forknum, v);
        }

        Assert!(_mdnblocks(reln, forknum, v) <= (RELSEG_SIZE as BlockNumber));

        /*
         * Bounded: numblocks <= remblocks, and curblocknum + remblocks stays
         * below InvalidBlockNumber by the test above.
         */
        remblocks -= numblocks;
        curblocknum = curblocknum.wrapping_add(numblocks as BlockNumber);
    }
}

/*
 * mdopenfork() -- Open one fork of the specified relation.
 *
 * Note we only open the first segment, when there are multiple segments.
 *
 * If first segment is not present, either ereport or return NULL according
 * to "behavior".  We treat EXTENSION_CREATE the same as EXTENSION_FAIL;
 * EXTENSION_CREATE means it's OK to extend an existing relation, not to
 * invent one out of whole cloth.
 */
unsafe fn mdopenfork(reln: SMgrRelation, forknum: ForkNumber, behavior: c_int) -> *mut MdfdVec {
    pg_func!(mdopenfork);
    let mdfd: *mut MdfdVec;
    let path: RelPathStr;
    let fd: File;

    /* No work if already open */
    if *md_num_open_segs(reln, forknum) > 0 {
        return (*md_seg_fds(reln, forknum)).offset(0);
    }

    path = relpath((*reln).smgr_rlocator, forknum);

    fd = PathNameOpenFile(path.str_.as_ptr(), _mdfd_open_flags());

    if fd < 0 {
        if (behavior & EXTENSION_RETURN_NULL) != 0 && FILE_POSSIBLY_DELETED(*errno()) {
            return null_mut();
        }
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", path.str_.as_ptr())
        );
    }

    _fdvec_resize(reln, forknum, 1);
    mdfd = (*md_seg_fds(reln, forknum)).offset(0);
    (*mdfd).mdfd_vfd = fd;
    (*mdfd).mdfd_segno = 0;

    Assert!(_mdnblocks(reln, forknum, mdfd) <= (RELSEG_SIZE as BlockNumber));

    return mdfd;
}

/*
 * mdopen() -- Initialize newly-opened relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdopen(reln: SMgrRelation) {
    /* mark it not open */
    let mut forknum: c_int = 0;
    while forknum <= MAX_FORKNUM {
        *md_num_open_segs(reln, forknum) = 0;
        forknum += 1;
    }
}

/*
 * mdclose() -- Close the specified relation, if it isn't closed already.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdclose(reln: SMgrRelation, forknum: ForkNumber) {
    let mut nopensegs: c_int = *md_num_open_segs(reln, forknum);

    /* No work if already closed */
    if nopensegs == 0 {
        return;
    }

    /* close segments starting from the end */
    while nopensegs > 0 {
        let v: *mut MdfdVec = (*md_seg_fds(reln, forknum)).offset((nopensegs - 1) as isize);

        FileClose((*v).mdfd_vfd);
        _fdvec_resize(reln, forknum, nopensegs - 1);
        nopensegs -= 1;
    }
}

/*
 * mdprefetch() -- Initiate asynchronous read of the specified blocks of a relation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdprefetch(
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    nblocks: c_int,
) -> bool {
    /* #ifdef USE_PREFETCH */
    #[cfg(USE_PREFETCH)]
    {
        let mut blocknum: BlockNumber = blocknum;
        let mut nblocks: c_int = nblocks;

        Assert!((io_direct_flags & IO_DIRECT_DATA) == 0);

        /* nblocks is converted to uint64 */
        if (blocknum as uint64).wrapping_add(nblocks as uint64)
            > (MaxBlockNumber as uint64).wrapping_add(1)
        {
            return false;
        }

        while nblocks > 0 {
            let seekpos: pgoff_t;
            let v: *mut MdfdVec;
            let nblocks_this_segment: c_int;

            v = _mdfd_getseg(
                reln,
                forknum,
                blocknum,
                false,
                if InRecovery {
                    EXTENSION_RETURN_NULL
                } else {
                    EXTENSION_FAIL
                },
            );
            if v.is_null() {
                return false;
            }

            seekpos = BLCKSZ as pgoff_t * (blocknum % (RELSEG_SIZE as BlockNumber)) as pgoff_t;

            Assert!(seekpos < BLCKSZ as pgoff_t * RELSEG_SIZE as pgoff_t);

            /*
             * Min(int, uint32): compared and chosen in uint32, then converted
             * to the int nblocks_this_segment.
             */
            nblocks_this_segment = Min(
                nblocks as uint32,
                (RELSEG_SIZE as uint32).wrapping_sub(blocknum % (RELSEG_SIZE as BlockNumber)),
            ) as c_int;

            /* BLCKSZ * nblocks_this_segment is an int, converted to pgoff_t */
            let _ = FilePrefetch(
                (*v).mdfd_vfd,
                seekpos,
                BLCKSZ.wrapping_mul(nblocks_this_segment) as pgoff_t,
                WAIT_EVENT_DATA_FILE_PREFETCH,
            );

            blocknum = blocknum.wrapping_add(nblocks_this_segment as BlockNumber);
            nblocks -= nblocks_this_segment;
        }
    }
    /* #endif USE_PREFETCH */
    #[cfg(not(USE_PREFETCH))]
    {
        let _ = (reln, forknum, blocknum, nblocks);
    }

    return true;
}

/*
 * Convert an array of buffer address into an array of iovec objects, and
 * return the number that were required.  'iov' must have enough space for up
 * to 'nblocks' elements, but the number used may be less depending on
 * merging.  In the case of a run of fully contiguous buffers, a single iovec
 * will be populated that can be handled as a plain non-vectored I/O.
 */
unsafe fn buffers_to_iovec(iov: *mut iovec, buffers: *mut *mut c_void, nblocks: c_int) -> c_int {
    let mut iovp: *mut iovec;
    let mut iovcnt: c_int;

    Assert!(nblocks >= 1);

    /* If this build supports direct I/O, buffers must be I/O aligned. */
    let mut i: c_int = 0;
    while i < nblocks {
        if PG_O_DIRECT != 0 && PG_IO_ALIGN_SIZE <= BLCKSZ {
            Assert!(
                *buffers.offset(i as isize) as usize
                    == TYPEALIGN(
                        PG_IO_ALIGN_SIZE as usize,
                        *buffers.offset(i as isize) as usize
                    )
            );
        }
        i += 1;
    }

    /* Start the first iovec off with the first buffer. */
    iovp = iov.offset(0);
    (*iovp).iov_base = *buffers.offset(0);
    (*iovp).iov_len = BLCKSZ as _;
    iovcnt = 1;

    /* Try to merge the rest. */
    let mut i: c_int = 1;
    while i < nblocks {
        let buffer: *mut c_void = *buffers.offset(i as isize);

        if (*iovp)
            .iov_base
            .cast::<c_char>()
            .wrapping_add((*iovp).iov_len)
            == buffer.cast::<c_char>()
        {
            /* Contiguous with the last iovec. */
            (*iovp).iov_len += BLCKSZ as usize;
        } else {
            /* Need a new iovec. */
            iovp = iovp.offset(1);
            (*iovp).iov_base = buffer;
            (*iovp).iov_len = BLCKSZ as _;
            iovcnt += 1;
        }
        i += 1;
    }

    return iovcnt;
}

/*
 * mdmaxcombine() -- Return the maximum number of total blocks that can be
 *				 combined with an IO starting at blocknum.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdmaxcombine(
    _reln: SMgrRelation,
    _forknum: ForkNumber,
    blocknum: BlockNumber,
) -> uint32 {
    let segoff: BlockNumber;

    segoff = blocknum % (RELSEG_SIZE as BlockNumber);

    /* int - uint32: computed in uint32 */
    return (RELSEG_SIZE as uint32).wrapping_sub(segoff);
}

/*
 * mdreadv() -- Read the specified blocks from a relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdreadv(
    reln: SMgrRelation,
    forknum: ForkNumber,
    mut blocknum: BlockNumber,
    mut buffers: *mut *mut c_void,
    mut nblocks: BlockNumber,
) {
    pg_func!(mdreadv);
    while nblocks > 0 {
        let mut iov: [MaybeUninit<iovec>; PG_IOV_MAX as usize] =
            [const { MaybeUninit::uninit() }; PG_IOV_MAX as usize];
        let mut iovcnt: c_int;
        let mut seekpos: pgoff_t;
        let mut nbytes: c_int;
        let v: *mut MdfdVec;
        let mut nblocks_this_segment: BlockNumber;
        let mut transferred_this_segment: usize;
        let size_this_segment: usize;

        v = _mdfd_getseg(
            reln,
            forknum,
            blocknum,
            false,
            EXTENSION_FAIL | EXTENSION_CREATE_RECOVERY,
        );

        seekpos = BLCKSZ as pgoff_t * (blocknum % (RELSEG_SIZE as BlockNumber)) as pgoff_t;

        Assert!(seekpos < BLCKSZ as pgoff_t * RELSEG_SIZE as pgoff_t);

        nblocks_this_segment = Min(
            nblocks,
            (RELSEG_SIZE as BlockNumber).wrapping_sub(blocknum % (RELSEG_SIZE as BlockNumber)),
        );
        /* Min(uint32, size_t): in size_t, converted back to uint32 */
        nblocks_this_segment = Min(nblocks_this_segment as usize, iov.len()) as BlockNumber;

        if nblocks_this_segment != nblocks {
            elog!(ERROR, "read crosses segment boundary");
        }

        iovcnt = buffers_to_iovec(
            iov.as_mut_ptr().cast::<iovec>(),
            buffers,
            nblocks_this_segment as c_int,
        );
        /* nblocks_this_segment * BLCKSZ is a uint32, converted to size_t */
        size_this_segment = nblocks_this_segment.wrapping_mul(BLCKSZ as uint32) as usize;
        transferred_this_segment = 0;

        /*
         * Inner loop to continue after a short read.  We'll keep going until
         * we hit EOF rather than assuming that a short read means we hit the
         * end.
         */
        loop {
            /* TRACE_POSTGRESQL_SMGR_MD_READ_START(...): compiled out (no dtrace) */
            /* FileReadV()'s ssize_t is converted to the int nbytes */
            nbytes = FileReadV(
                (*v).mdfd_vfd,
                iov.as_ptr().cast::<iovec>(),
                iovcnt,
                seekpos,
                WAIT_EVENT_DATA_FILE_READ,
            ) as c_int;
            /* TRACE_POSTGRESQL_SMGR_MD_READ_DONE(...): compiled out (no dtrace) */

            #[cfg(SIMULATE_SHORT_READ)]
            {
                nbytes = Min(nbytes, 4096);
            }

            if nbytes < 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not read blocks %u..%u in file \"%s\": %m",
                        blocknum,
                        blocknum.wrapping_add(nblocks_this_segment).wrapping_sub(1),
                        FilePathName((*v).mdfd_vfd)
                    )
                );
            }

            if nbytes == 0 {
                /*
                 * We are at or past EOF, or we read a partial block at EOF.
                 * Normally this is an error; upper levels should never try to
                 * read a nonexistent block.  However, if zero_damaged_pages
                 * is ON or we are InRecovery, we should instead return zeroes
                 * without complaining.  This allows, for example, the case of
                 * trying to update a block that was later truncated away.
                 *
                 * NB: We think that this codepath is unreachable in recovery
                 * and incomplete with zero_damaged_pages, as missing segments
                 * are not created. Putting blocks into the buffer-pool that
                 * do not exist on disk is rather problematic, as it will not
                 * be found by scans that rely on smgrnblocks(), as they are
                 * beyond EOF. It also can cause weird problems with relation
                 * extension, as relation extension does not expect blocks
                 * beyond EOF to exist.
                 *
                 * Therefore we do not want to copy the logic into
                 * mdstartreadv(), where it would have to be more complicated
                 * due to potential differences in the zero_damaged_pages
                 * setting between the definer and completor of IO.
                 *
                 * For PG 18, we are putting an Assert(false) in mdreadv()
                 * (triggering failures in assertion-enabled builds, but
                 * continuing to work in production builds). Afterwards we
                 * plan to remove this code entirely.
                 */
                if zero_damaged_pages || InRecovery {
                    Assert!(false); /* see comment above */

                    /* size_t / int is a size_t, converted to the BlockNumber i */
                    let mut i: BlockNumber =
                        (transferred_this_segment / BLCKSZ as usize) as BlockNumber;
                    while i < nblocks_this_segment {
                        memset(*buffers.offset(i as isize), 0, BLCKSZ as usize);
                        i += 1;
                    }
                    break;
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATA_CORRUPTED),
                        errmsg!(
                            "could not read blocks %u..%u in file \"%s\": read only %zu of %zu bytes",
                            blocknum,
                            blocknum.wrapping_add(nblocks_this_segment).wrapping_sub(1),
                            FilePathName((*v).mdfd_vfd),
                            transferred_this_segment,
                            size_this_segment
                        )
                    );
                }
            }

            /* One loop should usually be enough. */
            /* nbytes > 0 here; the int is converted to size_t */
            transferred_this_segment = transferred_this_segment.wrapping_add(nbytes as usize);
            Assert!(transferred_this_segment <= size_this_segment);
            if transferred_this_segment == size_this_segment {
                break;
            }

            /* Adjust position and vectors after a short read. */
            seekpos = seekpos.wrapping_add(nbytes as pgoff_t);
            iovcnt = compute_remaining_iovec(
                iov.as_mut_ptr().cast::<iovec>(),
                iov.as_ptr().cast::<iovec>(),
                iovcnt,
                nbytes as usize,
            );
        }

        /*
         * Bounded: nblocks_this_segment == nblocks here, and the block range
         * was the caller's.
         */
        nblocks -= nblocks_this_segment;
        buffers = buffers.offset(nblocks_this_segment as isize);
        blocknum = blocknum.wrapping_add(nblocks_this_segment);
    }
}

/*
 * mdstartreadv() -- Asynchronous version of mdreadv().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdstartreadv(
    ioh: *mut PgAioHandle,
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    buffers: *mut *mut c_void,
    nblocks: BlockNumber,
) {
    pg_func!(mdstartreadv);
    let seekpos: pgoff_t;
    let v: *mut MdfdVec;
    let nblocks_this_segment: BlockNumber;
    let mut iov: *mut iovec = null_mut();
    let mut iovcnt: c_int;
    let ret: c_int;

    v = _mdfd_getseg(
        reln,
        forknum,
        blocknum,
        false,
        EXTENSION_FAIL | EXTENSION_CREATE_RECOVERY,
    );

    seekpos = BLCKSZ as pgoff_t * (blocknum % (RELSEG_SIZE as BlockNumber)) as pgoff_t;

    Assert!(seekpos < BLCKSZ as pgoff_t * RELSEG_SIZE as pgoff_t);

    nblocks_this_segment = Min(
        nblocks,
        (RELSEG_SIZE as BlockNumber).wrapping_sub(blocknum % (RELSEG_SIZE as BlockNumber)),
    );

    if nblocks_this_segment != nblocks {
        elog!(ERROR, "read crossing segment boundary");
    }

    iovcnt = pgaio_io_get_iovec(ioh, &raw mut iov);

    /* uint32 <= int: compared in uint32 */
    Assert!(nblocks <= iovcnt as uint32);

    iovcnt = buffers_to_iovec(iov, buffers, nblocks_this_segment as c_int);

    /* int <= uint32: compared in uint32 */
    Assert!(iovcnt as uint32 <= nblocks_this_segment);

    if (io_direct_flags & IO_DIRECT_DATA) == 0 {
        pgaio_io_set_flag(ioh, PGAIO_HF_BUFFERED);
    }

    /* nblocks is converted to the int parameter */
    pgaio_io_set_target_smgr(ioh, reln, forknum, blocknum, nblocks as c_int, false);
    pgaio_io_register_callbacks(ioh, PGAIO_HCB_MD_READV, 0);

    ret = FileStartReadV(
        ioh,
        (*v).mdfd_vfd,
        iovcnt,
        seekpos,
        WAIT_EVENT_DATA_FILE_READ,
    );
    if ret != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not start reading blocks %u..%u in file \"%s\": %m",
                blocknum,
                blocknum.wrapping_add(nblocks_this_segment).wrapping_sub(1),
                FilePathName((*v).mdfd_vfd)
            )
        );
    }

    /*
     * The error checks corresponding to the post-read checks in mdreadv() are
     * in md_readv_complete().
     *
     * However we chose, at least for now, to not implement the
     * zero_damaged_pages logic present in mdreadv(). As outlined in mdreadv()
     * that logic is rather problematic, and we want to get rid of it. Here
     * equivalent logic would have to be more complicated due to potential
     * differences in the zero_damaged_pages setting between the definer and
     * completor of IO.
     */
}

/*
 * mdwritev() -- Write the supplied blocks at the appropriate location.
 *
 * This is to be used only for updating already-existing blocks of a
 * relation (ie, those before the current EOF).  To extend a relation,
 * use mdextend().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdwritev(
    reln: SMgrRelation,
    forknum: ForkNumber,
    mut blocknum: BlockNumber,
    mut buffers: *mut *const c_void,
    mut nblocks: BlockNumber,
    skipFsync: bool,
) {
    pg_func!(mdwritev);
    /* This assert is too expensive to have on normally ... */
    #[cfg(CHECK_WRITE_VS_EXTEND)]
    Assert!(
        (blocknum as uint64).wrapping_add(nblocks as uint64) <= mdnblocks(reln, forknum) as uint64
    );

    while nblocks > 0 {
        let mut iov: [MaybeUninit<iovec>; PG_IOV_MAX as usize] =
            [const { MaybeUninit::uninit() }; PG_IOV_MAX as usize];
        let mut iovcnt: c_int;
        let mut seekpos: pgoff_t;
        let mut nbytes: c_int;
        let v: *mut MdfdVec;
        let mut nblocks_this_segment: BlockNumber;
        let mut transferred_this_segment: usize;
        let size_this_segment: usize;

        v = _mdfd_getseg(
            reln,
            forknum,
            blocknum,
            skipFsync,
            EXTENSION_FAIL | EXTENSION_CREATE_RECOVERY,
        );

        seekpos = BLCKSZ as pgoff_t * (blocknum % (RELSEG_SIZE as BlockNumber)) as pgoff_t;

        Assert!(seekpos < BLCKSZ as pgoff_t * RELSEG_SIZE as pgoff_t);

        nblocks_this_segment = Min(
            nblocks,
            (RELSEG_SIZE as BlockNumber).wrapping_sub(blocknum % (RELSEG_SIZE as BlockNumber)),
        );
        /* Min(uint32, size_t): in size_t, converted back to uint32 */
        nblocks_this_segment = Min(nblocks_this_segment as usize, iov.len()) as BlockNumber;

        if nblocks_this_segment != nblocks {
            elog!(ERROR, "write crosses segment boundary");
        }

        /* (void **) buffers */
        iovcnt = buffers_to_iovec(
            iov.as_mut_ptr().cast::<iovec>(),
            buffers.cast::<*mut c_void>(),
            nblocks_this_segment as c_int,
        );
        /* nblocks_this_segment * BLCKSZ is a uint32, converted to size_t */
        size_this_segment = nblocks_this_segment.wrapping_mul(BLCKSZ as uint32) as usize;
        transferred_this_segment = 0;

        /*
         * Inner loop to continue after a short write.  If the reason is that
         * we're out of disk space, a future attempt should get an ENOSPC
         * error from the kernel.
         */
        loop {
            /* TRACE_POSTGRESQL_SMGR_MD_WRITE_START(...): compiled out (no dtrace) */
            /* FileWriteV()'s ssize_t is converted to the int nbytes */
            nbytes = FileWriteV(
                (*v).mdfd_vfd,
                iov.as_ptr().cast::<iovec>(),
                iovcnt,
                seekpos,
                WAIT_EVENT_DATA_FILE_WRITE,
            ) as c_int;
            /* TRACE_POSTGRESQL_SMGR_MD_WRITE_DONE(...): compiled out (no dtrace) */

            #[cfg(SIMULATE_SHORT_WRITE)]
            {
                nbytes = Min(nbytes, 4096);
            }

            if nbytes < 0 {
                let enospc: bool = *errno() == ENOSPC;

                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not write blocks %u..%u in file \"%s\": %m",
                        blocknum,
                        blocknum.wrapping_add(nblocks_this_segment).wrapping_sub(1),
                        FilePathName((*v).mdfd_vfd)
                    ),
                    if enospc {
                        errhint!("Check free disk space.")
                    } else {
                        0
                    }
                );
            }

            /* One loop should usually be enough. */
            /* nbytes >= 0 here; the int is converted to size_t */
            transferred_this_segment = transferred_this_segment.wrapping_add(nbytes as usize);
            Assert!(transferred_this_segment <= size_this_segment);
            if transferred_this_segment == size_this_segment {
                break;
            }

            /* Adjust position and iovecs after a short write. */
            seekpos = seekpos.wrapping_add(nbytes as pgoff_t);
            iovcnt = compute_remaining_iovec(
                iov.as_mut_ptr().cast::<iovec>(),
                iov.as_ptr().cast::<iovec>(),
                iovcnt,
                nbytes as usize,
            );
        }

        if !skipFsync && !SmgrIsTemp(reln) {
            register_dirty_segment(reln, forknum, v);
        }

        /*
         * Bounded: nblocks_this_segment == nblocks here, and the block range
         * was the caller's.
         */
        nblocks -= nblocks_this_segment;
        buffers = buffers.offset(nblocks_this_segment as isize);
        blocknum = blocknum.wrapping_add(nblocks_this_segment);
    }
}

/*
 * mdwriteback() -- Tell the kernel to write pages back to storage.
 *
 * This accepts a range of blocks because flushing several pages at once is
 * considerably more efficient than doing so individually.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdwriteback(
    reln: SMgrRelation,
    forknum: ForkNumber,
    mut blocknum: BlockNumber,
    mut nblocks: BlockNumber,
) {
    Assert!((io_direct_flags & IO_DIRECT_DATA) == 0);

    /*
     * Issue flush requests in as few requests as possible; have to split at
     * segment boundaries though, since those are actually separate files.
     */
    while nblocks > 0 {
        let mut nflush: BlockNumber = nblocks;
        let seekpos: pgoff_t;
        let v: *mut MdfdVec;
        let segnum_start: c_int;
        let segnum_end: c_int;

        v = _mdfd_getseg(
            reln,
            forknum,
            blocknum,
            true, /* not used */
            EXTENSION_DONT_OPEN,
        );

        /*
         * We might be flushing buffers of already removed relations, that's
         * ok, just ignore that case.  If the segment file wasn't open already
         * (ie from a recent mdwrite()), then we don't want to re-open it, to
         * avoid a race with PROCSIGNAL_BARRIER_SMGRRELEASE that might leave
         * us with a descriptor to a file that is about to be unlinked.
         */
        if v.is_null() {
            return;
        }

        /* compute offset inside the current segment */
        /* uint32 / int: in uint32, converted to the int segnum_start */
        segnum_start = (blocknum / RELSEG_SIZE as BlockNumber) as c_int;

        /* compute number of desired writes within the current segment */
        segnum_end =
            (blocknum.wrapping_add(nblocks).wrapping_sub(1) / RELSEG_SIZE as BlockNumber) as c_int;
        if segnum_start != segnum_end {
            nflush =
                (RELSEG_SIZE as BlockNumber).wrapping_sub(blocknum % (RELSEG_SIZE as BlockNumber));
        }

        Assert!(nflush >= 1);
        Assert!(nflush <= nblocks);

        seekpos = BLCKSZ as pgoff_t * (blocknum % (RELSEG_SIZE as BlockNumber)) as pgoff_t;

        FileWriteback(
            (*v).mdfd_vfd,
            seekpos,
            BLCKSZ as pgoff_t * nflush as pgoff_t,
            WAIT_EVENT_DATA_FILE_FLUSH,
        );

        /* Bounded: nflush <= nblocks (asserted above) */
        nblocks -= nflush;
        blocknum = blocknum.wrapping_add(nflush);
    }
}

/*
 * mdnblocks() -- Get the number of blocks stored in a relation.
 *
 * Important side effect: all active segments of the relation are opened
 * and added to the md_seg_fds array.  If this routine has not been
 * called, then only segments up to the last one actually touched
 * are present in the array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdnblocks(reln: SMgrRelation, forknum: ForkNumber) -> BlockNumber {
    pg_func!(mdnblocks);
    let mut v: *mut MdfdVec;
    let mut nblocks: BlockNumber;
    let mut segno: BlockNumber;

    mdopenfork(reln, forknum, EXTENSION_FAIL);

    /* mdopen has opened the first segment */
    Assert!(*md_num_open_segs(reln, forknum) > 0);

    /*
     * Start from the last open segments, to avoid redundant seeks.  We have
     * previously verified that these segments are exactly RELSEG_SIZE long,
     * and it's useless to recheck that each time.
     *
     * NOTE: this assumption could only be wrong if another backend has
     * truncated the relation.  We rely on higher code levels to handle that
     * scenario by closing and re-opening the md fd, which is handled via
     * relcache flush.  (Since the checkpointer doesn't participate in
     * relcache flush, it could have segment entries for inactive segments;
     * that's OK because the checkpointer never needs to compute relation
     * size.)
     */
    /* an int, converted to the BlockNumber segno */
    segno = (*md_num_open_segs(reln, forknum) - 1) as BlockNumber;
    v = (*md_seg_fds(reln, forknum)).offset(segno as isize);

    loop {
        nblocks = _mdnblocks(reln, forknum, v);
        if nblocks > (RELSEG_SIZE as BlockNumber) {
            elog!(FATAL, "segment too big");
        }
        if nblocks < (RELSEG_SIZE as BlockNumber) {
            return segno
                .wrapping_mul(RELSEG_SIZE as BlockNumber)
                .wrapping_add(nblocks);
        }

        /*
         * If segment is exactly RELSEG_SIZE, advance to next one.
         */
        segno = segno.wrapping_add(1);

        /*
         * We used to pass O_CREAT here, but that has the disadvantage that it
         * might create a segment which has vanished through some operating
         * system misadventure.  In such a case, creating the segment here
         * undermines _mdfd_getseg's attempts to notice and report an error
         * upon access to a missing segment.
         */
        v = _mdfd_openseg(reln, forknum, segno, 0);
        if v.is_null() {
            return segno.wrapping_mul(RELSEG_SIZE as BlockNumber);
        }
    }
}

/*
 * mdtruncate() -- Truncate relation to specified number of blocks.
 *
 * Guaranteed not to allocate memory, so it can be used in a critical section.
 * Caller must have called smgrnblocks() to obtain curnblk while holding a
 * sufficient lock to prevent a change in relation size, and not used any smgr
 * functions for this relation or handled interrupts in between.  This makes
 * sure we have opened all active segments, so that truncate loop will get
 * them all!
 *
 * If nblocks > curnblk, the request is ignored when we are InRecovery,
 * otherwise, an error is raised.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdtruncate(
    reln: SMgrRelation,
    forknum: ForkNumber,
    curnblk: BlockNumber,
    nblocks: BlockNumber,
) {
    pg_func!(mdtruncate);
    let mut priorblocks: BlockNumber;
    let mut curopensegs: c_int;

    if nblocks > curnblk {
        /* Bogus request ... but no complaint if InRecovery */
        if InRecovery {
            return;
        }
        ereport!(
            ERROR,
            errmsg!(
                "could not truncate file \"%s\" to %u blocks: it's only %u blocks now",
                relpath((*reln).smgr_rlocator, forknum).str_.as_ptr(),
                nblocks,
                curnblk
            )
        );
    }
    if nblocks == curnblk {
        return; /* no work */
    }

    /*
     * Truncate segments, starting at the last one. Starting at the end makes
     * managing the memory for the fd array easier, should there be errors.
     */
    curopensegs = *md_num_open_segs(reln, forknum);
    while curopensegs > 0 {
        let v: *mut MdfdVec;

        /* (curopensegs - 1) * RELSEG_SIZE is an int, converted to BlockNumber */
        priorblocks = (curopensegs - 1).wrapping_mul(RELSEG_SIZE) as BlockNumber;

        v = (*md_seg_fds(reln, forknum)).offset((curopensegs - 1) as isize);

        if priorblocks > nblocks {
            /*
             * This segment is no longer active. We truncate the file, but do
             * not delete it, for reasons explained in the header comments.
             */
            if FileTruncate((*v).mdfd_vfd, 0, WAIT_EVENT_DATA_FILE_TRUNCATE) < 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not truncate file \"%s\": %m",
                        FilePathName((*v).mdfd_vfd)
                    )
                );
            }

            if !SmgrIsTemp(reln) {
                register_dirty_segment(reln, forknum, v);
            }

            /* we never drop the 1st segment */
            Assert!(v != (*md_seg_fds(reln, forknum)).offset(0));

            FileClose((*v).mdfd_vfd);
            _fdvec_resize(reln, forknum, curopensegs - 1);
        } else if priorblocks.wrapping_add(RELSEG_SIZE as BlockNumber) > nblocks {
            /*
             * This is the last segment we want to keep. Truncate the file to
             * the right length. NOTE: if nblocks is exactly a multiple K of
             * RELSEG_SIZE, we will truncate the K+1st segment to 0 length but
             * keep it. This adheres to the invariant given in the header
             * comments.
             */
            /* Bounded: priorblocks <= nblocks in this branch */
            let lastsegblocks: BlockNumber = nblocks - priorblocks;

            if FileTruncate(
                (*v).mdfd_vfd,
                lastsegblocks as pgoff_t * BLCKSZ as pgoff_t,
                WAIT_EVENT_DATA_FILE_TRUNCATE,
            ) < 0
            {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not truncate file \"%s\" to %u blocks: %m",
                        FilePathName((*v).mdfd_vfd),
                        nblocks
                    )
                );
            }
            if !SmgrIsTemp(reln) {
                register_dirty_segment(reln, forknum, v);
            }
        } else {
            /*
             * We still need this segment, so nothing to do for this and any
             * earlier segment.
             */
            break;
        }
        curopensegs -= 1;
    }
}

/*
 * mdregistersync() -- Mark whole relation as needing fsync
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdregistersync(reln: SMgrRelation, forknum: ForkNumber) {
    let mut segno: c_int;
    let min_inactive_seg: c_int;

    /*
     * NOTE: mdnblocks makes sure we have opened all active segments, so that
     * the loop below will get them all!
     */
    mdnblocks(reln, forknum);

    segno = *md_num_open_segs(reln, forknum);
    min_inactive_seg = segno;

    /*
     * Temporarily open inactive segments, then close them after sync.  There
     * may be some inactive segments left opened after error, but that is
     * harmless.  We don't bother to clean them up and take a risk of further
     * trouble.  The next mdclose() will soon close them.
     */
    /* segno is converted to the BlockNumber parameter */
    while !_mdfd_openseg(reln, forknum, segno as BlockNumber, 0).is_null() {
        segno += 1;
    }

    while segno > 0 {
        let v: *mut MdfdVec = (*md_seg_fds(reln, forknum)).offset((segno - 1) as isize);

        register_dirty_segment(reln, forknum, v);

        /* Close inactive segments immediately */
        if segno > min_inactive_seg {
            FileClose((*v).mdfd_vfd);
            _fdvec_resize(reln, forknum, segno - 1);
        }

        segno -= 1;
    }
}

/*
 * mdimmedsync() -- Immediately sync a relation to stable storage.
 *
 * Note that only writes already issued are synced; this routine knows
 * nothing of dirty buffers that may exist inside the buffer manager.  We
 * sync active and inactive segments; smgrDoPendingSyncs() relies on this.
 * Consider a relation skipping WAL.  Suppose a checkpoint syncs blocks of
 * some segment, then mdtruncate() renders that segment inactive.  If we
 * crash before the next checkpoint syncs the newly-inactive segment, that
 * segment may survive recovery, reintroducing unwanted data into the table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdimmedsync(reln: SMgrRelation, forknum: ForkNumber) {
    pg_func!(mdimmedsync);
    let mut segno: c_int;
    let min_inactive_seg: c_int;

    /*
     * NOTE: mdnblocks makes sure we have opened all active segments, so that
     * the loop below will get them all!
     */
    mdnblocks(reln, forknum);

    segno = *md_num_open_segs(reln, forknum);
    min_inactive_seg = segno;

    /*
     * Temporarily open inactive segments, then close them after sync.  There
     * may be some inactive segments left opened after fsync() error, but that
     * is harmless.  We don't bother to clean them up and take a risk of
     * further trouble.  The next mdclose() will soon close them.
     */
    /* segno is converted to the BlockNumber parameter */
    while !_mdfd_openseg(reln, forknum, segno as BlockNumber, 0).is_null() {
        segno += 1;
    }

    while segno > 0 {
        let v: *mut MdfdVec = (*md_seg_fds(reln, forknum)).offset((segno - 1) as isize);

        /*
         * fsyncs done through mdimmedsync() should be tracked in a separate
         * IOContext than those done through mdsyncfiletag() to differentiate
         * between unavoidable client backend fsyncs (e.g. those done during
         * index build) and those which ideally would have been done by the
         * checkpointer. Since other IO operations bypassing the buffer
         * manager could also be tracked in such an IOContext, wait until
         * these are also tracked to track immediate fsyncs.
         */
        if FileSync((*v).mdfd_vfd, WAIT_EVENT_DATA_FILE_IMMEDIATE_SYNC) < 0 {
            ereport!(
                data_sync_elevel(ERROR),
                errcode_for_file_access(),
                errmsg!(
                    "could not fsync file \"%s\": %m",
                    FilePathName((*v).mdfd_vfd)
                )
            );
        }

        /* Close inactive segments immediately */
        if segno > min_inactive_seg {
            FileClose((*v).mdfd_vfd);
            _fdvec_resize(reln, forknum, segno - 1);
        }

        segno -= 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdfd(
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    off: *mut uint32,
) -> c_int {
    /* the C's first value is never read either */
    #[allow(unused_assignments)]
    let mut v: *mut MdfdVec = mdopenfork(reln, forknum, EXTENSION_FAIL);

    v = _mdfd_getseg(reln, forknum, blocknum, false, EXTENSION_FAIL);

    /* the pgoff_t is converted to the uint32 *off */
    *off = (BLCKSZ as pgoff_t * (blocknum % (RELSEG_SIZE as BlockNumber)) as pgoff_t) as uint32;

    Assert!((*off as pgoff_t) < BLCKSZ as pgoff_t * RELSEG_SIZE as pgoff_t);

    return FileGetRawDesc((*v).mdfd_vfd);
}

/*
 * register_dirty_segment() -- Mark a relation segment as needing fsync
 *
 * If there is a local pending-ops table, just make an entry in it for
 * ProcessSyncRequests to process later.  Otherwise, try to pass off the
 * fsync request to the checkpointer process.  If that fails, just do the
 * fsync locally before returning (we hope this will not happen often
 * enough to be a performance problem).
 */
unsafe fn register_dirty_segment(reln: SMgrRelation, forknum: ForkNumber, seg: *mut MdfdVec) {
    pg_func!(register_dirty_segment);
    let mut tag: MaybeUninit<FileTag> = MaybeUninit::uninit();

    INIT_MD_FILETAG(
        tag.as_mut_ptr(),
        (*reln).smgr_rlocator.locator,
        forknum,
        (*seg).mdfd_segno,
    );

    /* Temp relations should never be fsync'd */
    Assert!(!SmgrIsTemp(reln));

    if !RegisterSyncRequest(tag.as_ptr(), SYNC_REQUEST, false /* retryOnError */) {
        let io_start: instr_time;

        ereport!(
            DEBUG1,
            errmsg_internal!("could not forward fsync request because request queue is full")
        );

        io_start = pgstat_prepare_io_time(track_io_timing);

        if FileSync((*seg).mdfd_vfd, WAIT_EVENT_DATA_FILE_SYNC) < 0 {
            ereport!(
                data_sync_elevel(ERROR),
                errcode_for_file_access(),
                errmsg!(
                    "could not fsync file \"%s\": %m",
                    FilePathName((*seg).mdfd_vfd)
                )
            );
        }

        /*
         * We have no way of knowing if the current IOContext is
         * IOCONTEXT_NORMAL or IOCONTEXT_[BULKREAD, BULKWRITE, VACUUM] at this
         * point, so count the fsync as being in the IOCONTEXT_NORMAL
         * IOContext. This is probably okay, because the number of backend
         * fsyncs doesn't say anything about the efficacy of the
         * BufferAccessStrategy. And counting both fsyncs done in
         * IOCONTEXT_NORMAL and IOCONTEXT_[BULKREAD, BULKWRITE, VACUUM] under
         * IOCONTEXT_NORMAL is likely clearer when investigating the number of
         * backend fsyncs.
         */
        pgstat_count_io_op_time(
            IOOBJECT_RELATION,
            IOCONTEXT_NORMAL,
            IOOP_FSYNC,
            io_start,
            1,
            0,
        );
    }
}

/*
 * register_unlink_segment() -- Schedule a file to be deleted after next checkpoint
 */
unsafe fn register_unlink_segment(
    rlocator: RelFileLocatorBackend,
    forknum: ForkNumber,
    segno: BlockNumber,
) {
    let mut tag: MaybeUninit<FileTag> = MaybeUninit::uninit();

    INIT_MD_FILETAG(tag.as_mut_ptr(), rlocator.locator, forknum, segno);

    /* Should never be used with temp relations */
    Assert!(!RelFileLocatorBackendIsTemp(rlocator));

    RegisterSyncRequest(
        tag.as_ptr(),
        SYNC_UNLINK_REQUEST,
        true, /* retryOnError */
    );
}

/*
 * register_forget_request() -- forget any fsyncs for a relation fork's segment
 */
unsafe fn register_forget_request(
    rlocator: RelFileLocatorBackend,
    forknum: ForkNumber,
    segno: BlockNumber,
) {
    let mut tag: MaybeUninit<FileTag> = MaybeUninit::uninit();

    INIT_MD_FILETAG(tag.as_mut_ptr(), rlocator.locator, forknum, segno);

    RegisterSyncRequest(
        tag.as_ptr(),
        SYNC_FORGET_REQUEST,
        true, /* retryOnError */
    );
}

/*
 * ForgetDatabaseSyncRequests -- forget any fsyncs and unlinks for a DB
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ForgetDatabaseSyncRequests(dbid: Oid) {
    let mut tag: MaybeUninit<FileTag> = MaybeUninit::uninit();
    let mut rlocator: RelFileLocator = core::mem::zeroed(); /* uninitialized in the C */

    rlocator.dbOid = dbid;
    rlocator.spcOid = 0;
    rlocator.relNumber = 0;

    INIT_MD_FILETAG(
        tag.as_mut_ptr(),
        rlocator,
        InvalidForkNumber,
        InvalidBlockNumber,
    );

    RegisterSyncRequest(
        tag.as_ptr(),
        SYNC_FILTER_REQUEST,
        true, /* retryOnError */
    );
}

/*
 * DropRelationFiles -- drop files of all given relations
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DropRelationFiles(
    delrels: *mut RelFileLocator,
    ndelrels: c_int,
    isRedo: bool,
) {
    let srels: *mut SMgrRelation;
    let mut i: c_int;

    /* ndelrels is converted to the Size of palloc_mul() */
    srels = palloc_array::<SMgrRelation>(ndelrels as Size);
    i = 0;
    while i < ndelrels {
        let srel: SMgrRelation = smgropen(*delrels.offset(i as isize), INVALID_PROC_NUMBER);

        if isRedo {
            let mut fork: ForkNumber;

            fork = 0;
            while fork <= MAX_FORKNUM {
                XLogDropRelation(*delrels.offset(i as isize), fork);
                fork += 1;
            }
        }
        *srels.offset(i as isize) = srel;
        i += 1;
    }

    smgrdounlinkall(srels, ndelrels, isRedo);

    i = 0;
    while i < ndelrels {
        smgrclose(*srels.offset(i as isize));
        i += 1;
    }
    pfree(srels.cast::<c_void>());
}

/*
 * _fdvec_resize() -- Resize the fork's open segments array
 */
unsafe fn _fdvec_resize(reln: SMgrRelation, forknum: ForkNumber, nseg: c_int) {
    if nseg == 0 {
        if *md_num_open_segs(reln, forknum) > 0 {
            pfree((*md_seg_fds(reln, forknum)).cast::<c_void>());
            *md_seg_fds(reln, forknum) = null_mut();
        }
    } else if *md_num_open_segs(reln, forknum) == 0 {
        /* sizeof(MdfdVec) * nseg: nseg is converted to size_t */
        *md_seg_fds(reln, forknum) =
            MemoryContextAlloc(MdCxt, size_of::<MdfdVec>().wrapping_mul(nseg as usize))
                .cast::<MdfdVec>();
    } else if nseg > *md_num_open_segs(reln, forknum) {
        /*
         * It doesn't seem worthwhile complicating the code to amortize
         * repalloc() calls.  Those are far faster than PathNameOpenFile() or
         * FileClose(), and the memory context internally will sometimes avoid
         * doing an actual reallocation.
         */
        *md_seg_fds(reln, forknum) = repalloc(
            (*md_seg_fds(reln, forknum)).cast::<c_void>(),
            size_of::<MdfdVec>().wrapping_mul(nseg as usize),
        )
        .cast::<MdfdVec>();
    } else {
        /*
         * We don't reallocate a smaller array, because we want mdtruncate()
         * to be able to promise that it won't allocate memory, so that it is
         * allowed in a critical section.  This means that a bit of space in
         * the array is now wasted, until the next time we add a segment and
         * reallocate.
         */
    }

    *md_num_open_segs(reln, forknum) = nseg;
}

/*
 * Return the filename for the specified segment of the relation. The
 * returned string is palloc'd.
 */
unsafe fn _mdfd_segpath(reln: SMgrRelation, forknum: ForkNumber, segno: BlockNumber) -> MdPathStr {
    let path: RelPathStr;
    let mut fullpath: MdPathStr = core::mem::zeroed(); /* uninitialized in the C */

    path = relpath((*reln).smgr_rlocator, forknum);

    if segno > 0 {
        sprintf!(
            fullpath.str.as_mut_ptr(),
            "%s.%u",
            path.str_.as_ptr(),
            segno
        );
    } else {
        strcpy(fullpath.str.as_mut_ptr(), path.str_.as_ptr());
    }

    return fullpath;
}

/*
 * Open the specified segment of the relation,
 * and make a MdfdVec object for it.  Returns NULL on failure.
 */
unsafe fn _mdfd_openseg(
    reln: SMgrRelation,
    forknum: ForkNumber,
    segno: BlockNumber,
    oflags: c_int,
) -> *mut MdfdVec {
    let v: *mut MdfdVec;
    let fd: File;
    let fullpath: MdPathStr;

    fullpath = _mdfd_segpath(reln, forknum, segno);

    /* open the file */
    fd = PathNameOpenFile(fullpath.str.as_ptr(), _mdfd_open_flags() | oflags);

    if fd < 0 {
        return null_mut();
    }

    /*
     * Segments are always opened in order from lowest to highest, so we must
     * be adding a new one at the end.
     */
    /* uint32 == int: compared in uint32 */
    Assert!(segno == *md_num_open_segs(reln, forknum) as BlockNumber);

    /* segno + 1 is a uint32, converted to the int parameter */
    _fdvec_resize(reln, forknum, segno.wrapping_add(1) as c_int);

    /* fill the entry */
    v = (*md_seg_fds(reln, forknum)).offset(segno as isize);
    (*v).mdfd_vfd = fd;
    (*v).mdfd_segno = segno;

    Assert!(_mdnblocks(reln, forknum, v) <= (RELSEG_SIZE as BlockNumber));

    /* all done */
    return v;
}

/*
 * _mdfd_getseg() -- Find the segment of the relation holding the
 *					 specified block.
 *
 * If the segment doesn't exist, we ereport, return NULL, or create the
 * segment, according to "behavior".  Note: skipFsync is only used in the
 * EXTENSION_CREATE case.
 */
unsafe fn _mdfd_getseg(
    reln: SMgrRelation,
    forknum: ForkNumber,
    blkno: BlockNumber,
    skipFsync: bool,
    behavior: c_int,
) -> *mut MdfdVec {
    pg_func!(_mdfd_getseg);
    let mut v: *mut MdfdVec;
    let targetseg: BlockNumber;
    let mut nextsegno: BlockNumber;

    /* some way to handle non-existent segments needs to be specified */
    Assert!(
        (behavior
            & (EXTENSION_FAIL | EXTENSION_CREATE | EXTENSION_RETURN_NULL | EXTENSION_DONT_OPEN))
            != 0
    );

    targetseg = blkno / (RELSEG_SIZE as BlockNumber);

    /* if an existing and opened segment, we're done */
    /* uint32 < int: compared in uint32 */
    if targetseg < *md_num_open_segs(reln, forknum) as BlockNumber {
        v = (*md_seg_fds(reln, forknum)).offset(targetseg as isize);
        return v;
    }

    /* The caller only wants the segment if we already had it open. */
    if (behavior & EXTENSION_DONT_OPEN) != 0 {
        return null_mut();
    }

    /*
     * The target segment is not yet open. Iterate over all the segments
     * between the last opened and the target segment. This way missing
     * segments either raise an error, or get created (according to
     * 'behavior'). Start with either the last opened, or the first segment if
     * none was opened before.
     */
    if *md_num_open_segs(reln, forknum) > 0 {
        v = (*md_seg_fds(reln, forknum)).offset((*md_num_open_segs(reln, forknum) - 1) as isize);
    } else {
        v = mdopenfork(reln, forknum, behavior);
        if v.is_null() {
            return null_mut(); /* if behavior & EXTENSION_RETURN_NULL */
        }
    }

    /* the int is converted to the BlockNumber nextsegno */
    nextsegno = *md_num_open_segs(reln, forknum) as BlockNumber;
    while nextsegno <= targetseg {
        let nblocks: BlockNumber = _mdnblocks(reln, forknum, v);
        let mut flags: c_int = 0;

        Assert!(nextsegno == (*v).mdfd_segno.wrapping_add(1));

        if nblocks > (RELSEG_SIZE as BlockNumber) {
            elog!(FATAL, "segment too big");
        }

        if (behavior & EXTENSION_CREATE) != 0
            || (InRecovery && (behavior & EXTENSION_CREATE_RECOVERY) != 0)
        {
            /*
             * Normally we will create new segments only if authorized by the
             * caller (i.e., we are doing mdextend()).  But when doing WAL
             * recovery, create segments anyway; this allows cases such as
             * replaying WAL data that has a write into a high-numbered
             * segment of a relation that was later deleted. We want to go
             * ahead and create the segments so we can finish out the replay.
             *
             * We have to maintain the invariant that segments before the last
             * active segment are of size RELSEG_SIZE; therefore, if
             * extending, pad them out with zeroes if needed.  (This only
             * matters if in recovery, or if the caller is extending the
             * relation discontiguously, but that can happen in hash indexes.)
             */
            if nblocks < (RELSEG_SIZE as BlockNumber) {
                let zerobuf: *mut c_char =
                    palloc_aligned(BLCKSZ as Size, PG_IO_ALIGN_SIZE as Size, MCXT_ALLOC_ZERO)
                        .cast::<c_char>();

                mdextend(
                    reln,
                    forknum,
                    nextsegno
                        .wrapping_mul(RELSEG_SIZE as BlockNumber)
                        .wrapping_sub(1),
                    zerobuf.cast::<c_void>(),
                    skipFsync,
                );
                pfree(zerobuf.cast::<c_void>());
            }
            flags = O_CREAT;
        } else if nblocks < (RELSEG_SIZE as BlockNumber) {
            /*
             * When not extending, only open the next segment if the current
             * one is exactly RELSEG_SIZE.  If not (this branch), either
             * return NULL or fail.
             */
            if (behavior & EXTENSION_RETURN_NULL) != 0 {
                /*
                 * Some callers discern between reasons for _mdfd_getseg()
                 * returning NULL based on errno. As there's no failing
                 * syscall involved in this case, explicitly set errno to
                 * ENOENT, as that seems the closest interpretation.
                 */
                *errno() = ENOENT;
                return null_mut();
            }

            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not open file \"%s\" (target block %u): previous segment is only %u blocks",
                    _mdfd_segpath(reln, forknum, nextsegno).str.as_ptr(),
                    blkno,
                    nblocks
                )
            );
        }

        v = _mdfd_openseg(reln, forknum, nextsegno, flags);

        if v.is_null() {
            if (behavior & EXTENSION_RETURN_NULL) != 0 && FILE_POSSIBLY_DELETED(*errno()) {
                return null_mut();
            }
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not open file \"%s\" (target block %u): %m",
                    _mdfd_segpath(reln, forknum, nextsegno).str.as_ptr(),
                    blkno
                )
            );
        }
        /* the C's nextsegno++ (uint32; wraps only with RELSEG_SIZE 1) */
        nextsegno = nextsegno.wrapping_add(1);
    }

    return v;
}

/*
 * Get number of blocks present in a single disk file
 */
unsafe fn _mdnblocks(_reln: SMgrRelation, _forknum: ForkNumber, seg: *mut MdfdVec) -> BlockNumber {
    pg_func!(_mdnblocks);
    let len: pgoff_t;

    len = FileSize((*seg).mdfd_vfd);
    if len < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not seek to end of file \"%s\": %m",
                FilePathName((*seg).mdfd_vfd)
            )
        );
    }
    /* note that this calculation will ignore any partial block at EOF */
    return (len / BLCKSZ as pgoff_t) as BlockNumber;
}

/*
 * Sync a file to disk, given a file tag.  Write the path into an output
 * buffer so the caller can use it in error messages.
 *
 * Return 0 on success, -1 on failure, with errno set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdsyncfiletag(ftag: *const FileTag, path: *mut c_char) -> c_int {
    let reln: SMgrRelation = smgropen((*ftag).rlocator, INVALID_PROC_NUMBER);
    let file: File;
    let io_start: instr_time;
    let need_to_close: bool;
    let result: c_int;
    let save_errno: c_int;

    /* See if we already have the file open, or need to open it. */
    /* uint64 < int: the int is converted to uint64 */
    if (*ftag).segno < *md_num_open_segs(reln, (*ftag).forknum as ForkNumber) as uint64 {
        file = (*(*md_seg_fds(reln, (*ftag).forknum as ForkNumber)).offset((*ftag).segno as isize))
            .mdfd_vfd;
        strlcpy(path, FilePathName(file), MAXPGPATH as _);
        need_to_close = false;
    } else {
        let p: MdPathStr;

        /* segno is converted to the BlockNumber parameter */
        p = _mdfd_segpath(
            reln,
            (*ftag).forknum as ForkNumber,
            (*ftag).segno as BlockNumber,
        );
        strlcpy(path, p.str.as_ptr(), MD_PATH_STR_MAXLEN as _);

        file = PathNameOpenFile(path, _mdfd_open_flags());
        if file < 0 {
            return -1;
        }
        need_to_close = true;
    }

    io_start = pgstat_prepare_io_time(track_io_timing);

    /* Sync the file. */
    result = FileSync(file, WAIT_EVENT_DATA_FILE_SYNC);
    save_errno = *errno();

    if need_to_close {
        FileClose(file);
    }

    pgstat_count_io_op_time(
        IOOBJECT_RELATION,
        IOCONTEXT_NORMAL,
        IOOP_FSYNC,
        io_start,
        1,
        0,
    );

    *errno() = save_errno;
    return result;
}

/*
 * Unlink a file, given a file tag.  Write the path into an output
 * buffer so the caller can use it in error messages.
 *
 * Return 0 on success, -1 on failure, with errno set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdunlinkfiletag(ftag: *const FileTag, path: *mut c_char) -> c_int {
    let p: RelPathStr;

    /* Compute the path. */
    p = relpathperm((*ftag).rlocator, MAIN_FORKNUM);
    strlcpy(path, p.str_.as_ptr(), MAXPGPATH as _);

    /* Try to unlink the file. */
    return unlink(path);
}

/*
 * Check if a given candidate request matches a given tag, when processing
 * a SYNC_FILTER_REQUEST request.  This will be called for all pending
 * requests to find out whether to forget them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdfiletagmatches(ftag: *const FileTag, candidate: *const FileTag) -> bool {
    /*
     * For now we only use filter requests as a way to drop all scheduled
     * callbacks relating to a given database, when dropping the database.
     * We'll return true for all candidates that have the same database OID as
     * the ftag from the SYNC_FILTER_REQUEST request, so they're forgotten.
     */
    return (*ftag).rlocator.dbOid == (*candidate).rlocator.dbOid;
}

/*
 * AIO completion callback for mdstartreadv().
 */
unsafe extern "C" fn md_readv_complete(
    ioh: *mut PgAioHandle,
    prior_result: PgAioResult,
    _cb_data: uint8,
) -> PgAioResult {
    let td: *mut PgAioTargetData = pgaio_io_get_target_data(ioh);
    let mut result: PgAioResult = prior_result;

    if prior_result.result < 0 {
        PgAioResult::set_status_raw(&raw mut result, PGAIO_RS_ERROR as uint32);
        PgAioResult::set_id_raw(&raw mut result, PGAIO_HCB_MD_READV as uint32);
        /* For "hard" errors, track the error number in error_data */
        /* the int is converted to the bit-field, which keeps the low bits */
        PgAioResult::set_error_data_raw(
            &raw mut result,
            prior_result.result.wrapping_neg() as uint32,
        );
        result.result = 0;

        /*
         * Immediately log a message about the IO error, but only to the
         * server log. The reason to do so immediately is that the originator
         * might not process the query result immediately (because it is busy
         * doing another part of query processing) or at all (e.g. if it was
         * cancelled or errored out due to another IO also failing).  The
         * definer of the IO will emit an ERROR when processing the IO's
         * results
         */
        pgaio_result_report(result, td, LOG_SERVER_ONLY);

        return result;
    }

    /*
     * As explained above smgrstartreadv(), the smgr API operates on the level
     * of blocks, rather than bytes. Convert.
     */
    result.result /= BLCKSZ;

    /* int32 <= uint32: compared in uint32 */
    Assert!(result.result as uint32 <= (*td).smgr.nblocks);

    if result.result == 0 {
        /* consider 0 blocks read a failure */
        PgAioResult::set_status_raw(&raw mut result, PGAIO_RS_ERROR as uint32);
        PgAioResult::set_id_raw(&raw mut result, PGAIO_HCB_MD_READV as uint32);
        PgAioResult::set_error_data_raw(&raw mut result, 0);

        /* see comment above the "hard error" case */
        pgaio_result_report(result, td, LOG_SERVER_ONLY);

        return result;
    }

    /* the bit-field is promoted to int; int32 < uint32 is compared in uint32 */
    if PgAioResult::status_raw(&raw const result) as c_int != PGAIO_RS_ERROR as c_int
        && (result.result as uint32) < (*td).smgr.nblocks
    {
        /* partial reads should be retried at upper level */
        PgAioResult::set_status_raw(&raw mut result, PGAIO_RS_PARTIAL as uint32);
        PgAioResult::set_id_raw(&raw mut result, PGAIO_HCB_MD_READV as uint32);
    }

    return result;
}

/*
 * AIO error reporting callback for mdstartreadv().
 *
 * Errors are encoded as follows:
 * - PgAioResult.error_data != 0 encodes IO that failed with that errno
 * - PgAioResult.error_data == 0 encodes IO that didn't read all data
 */
unsafe extern "C" fn md_readv_report(
    result: PgAioResult,
    td: *const PgAioTargetData,
    elevel: c_int,
) {
    pg_func!(md_readv_report);
    let path: RelPathStr;
    let smgr: *const PgAioTargetData__bindgen_ty_1 = &raw const (*td).smgr;

    /*
     * forkNum is a ForkNumber:8 bit-field, signed in C (the enum has a
     * negative member); the bindings' accessor zero-extends it, so the
     * byte is sign-extended here.
     */
    path = relpathbackend(
        (*smgr).rlocator,
        if PgAioTargetData__bindgen_ty_1::is_temp_raw(smgr) {
            MyProcNumber
        } else {
            INVALID_PROC_NUMBER
        },
        PgAioTargetData__bindgen_ty_1::forkNum_raw(smgr) as u8 as i8 as ForkNumber,
    );

    if PgAioResult::error_data_raw(&raw const result) != 0 {
        /* for errcode_for_file_access() and %m */
        /* the bit-field is promoted to int */
        *errno() = PgAioResult::error_data_raw(&raw const result) as c_int;

        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!(
                "could not read blocks %u..%u in file \"%s\": %m",
                (*smgr).blockNum,
                (*smgr)
                    .blockNum
                    .wrapping_add((*smgr).nblocks)
                    .wrapping_sub(1),
                path.str_.as_ptr()
            )
        );
    } else {
        /*
         * NB: This will typically only be output in debug messages, while
         * retrying a partial IO.
         */
        /* result.result is converted to size_t (sign-extended) */
        ereport!(
            elevel,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "could not read blocks %u..%u in file \"%s\": read only %zu of %zu bytes",
                (*smgr).blockNum,
                (*smgr)
                    .blockNum
                    .wrapping_add((*smgr).nblocks)
                    .wrapping_sub(1),
                path.str_.as_ptr(),
                (result.result as usize).wrapping_mul(BLCKSZ as usize),
                ((*smgr).nblocks as usize).wrapping_mul(BLCKSZ as usize)
            )
        );
    }
}

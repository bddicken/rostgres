/*-------------------------------------------------------------------------
 *
 * fd.rs
 *	  Virtual file descriptor code.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/file/fd.rs
 *
 * Ported from fd.c.
 *
 * Conditional compilation: each #if of the C is a cfg here.  HAVE_SYNCFS,
 * HAVE_SYNC_FILE_RANGE and HAVE_POSIX_FALLOCATE are pg_config.h's
 * (CONFIG_CFGS); USE_POSIX_FADVISE, HAVE_FSYNC_WRITETHROUGH,
 * PG_O_DIRECT_USE_F_NOCACHE, POSIX_FADV_DONTNEED, POSIX_FADV_WILLNEED,
 * MS_ASYNC, F_FULLFSYNC, HAVE_GETRLIMIT and __darwin__ are decided by the
 * preprocessor on the headers the C includes (MANUAL_CFGS,
 * src/pg_sys/manual_cfgs.h); #ifdef WIN32 is #[cfg(windows)] (pg_sys has no
 * declarations of the Windows API, so a Windows build fails to compile in
 * that code until they are added); FDDEBUG is a developer cfg of the same
 * name (root Cargo.toml).  The #if on values (PG_O_DIRECT == 0, XLOG_BLCKSZ <
 * PG_IO_ALIGN_SIZE, BLCKSZ < PG_IO_ALIGN_SIZE) are `if`s on the constants.
 *
 * NOTES:
 *
 * This code manages a cache of 'virtual' file descriptors (VFDs).
 * The server opens many file descriptors for a variety of reasons,
 * including base tables, scratch files (e.g., sort and hash spool
 * files), and random calls to C library routines like system(3); it
 * is quite easy to exceed system limits on the number of open files a
 * single process can have.  (This is around 1024 on many modern
 * operating systems, but may be lower on others.)
 *
 * VFDs are managed as an LRU pool, with actual OS file descriptors
 * being opened and closed as needed.  Obviously, if a routine is
 * opened using these interfaces, all subsequent operations must also
 * be through these interfaces (the File type is not a real file
 * descriptor).
 *
 * For this scheme to work, most (if not all) routines throughout the
 * server should use these interfaces instead of calling the C library
 * routines (e.g., open(2) and fopen(3)) themselves.  Otherwise, we
 * may find ourselves short of real file descriptors anyway.
 *
 * INTERFACE ROUTINES
 *
 * PathNameOpenFile and OpenTemporaryFile are used to open virtual files.
 * A File opened with OpenTemporaryFile is automatically deleted when the
 * File is closed, either explicitly or implicitly at end of transaction or
 * process exit. PathNameOpenFile is intended for files that are held open
 * for a long time, like relation files. It is the caller's responsibility
 * to close them, there is no automatic mechanism in fd.c for that.
 *
 * PathName(Create|Open|Delete)Temporary(File|Dir) are used to manage
 * temporary files that have names so that they can be shared between
 * backends.  Such files are automatically closed and count against the
 * temporary file limit of the backend that creates them, but unlike anonymous
 * files they are not automatically deleted.  See sharedfileset.c for a shared
 * ownership mechanism that provides automatic cleanup for shared files when
 * the last of a group of backends detaches.
 *
 * AllocateFile, AllocateDir, OpenPipeStream and OpenTransientFile are
 * wrappers around fopen(3), opendir(3), popen(3) and open(2), respectively.
 * They behave like the corresponding native functions, except that the handle
 * is registered with the current subtransaction, and will be automatically
 * closed at abort. These are intended mainly for short operations like
 * reading a configuration file; there is a limit on the number of files that
 * can be opened using these functions at any one time.
 *
 * Finally, BasicOpenFile is just a thin wrapper around open() that can
 * release file descriptors in use by the virtual file descriptors if
 * necessary. There is no automatic cleanup of file descriptors returned by
 * BasicOpenFile, it is solely the caller's responsibility to close the file
 * descriptor by calling close(2).
 *
 * If a non-virtual file descriptor needs to be held open for any length of
 * time, report it to fd.c by calling AcquireExternalFD or ReserveExternalFD
 * (and eventually ReleaseExternalFD), so that we can take it into account
 * while deciding how many VFDs can be open.  This applies to FDs obtained
 * with BasicOpenFile as well as those obtained without use of any fd.c API.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_ushort, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

#[cfg(all(not(windows), MS_ASYNC))]
use pg_sys::libc::{_SC_PAGESIZE, MAP_FAILED, SSIZE_MAX};
/* glibc declares them only under _GNU_SOURCE, which Meson gives the C and
 * build.rs the bindings; libc.rs re-exports them */
#[cfg(HAVE_SYNCFS)]
use pg_sys::libc::syncfs;
use pg_sys::libc::{
    EACCES, EEXIST, EINVAL, ENOENT, ENOSPC, ENOTDIR, errno, fflush, isdigit, strcmp, strlen,
    strncmp, strspn,
};
use pg_sys::libc::{S_ISDIR, S_ISLNK};
#[cfg(HAVE_SYNC_FILE_RANGE)]
use pg_sys::libc::{SYNC_FILE_RANGE_WRITE, sync_file_range};
use pg_sys::*;

pg_check_decl!(pg_fsync(_));
pg_check_decl!(pg_fsync_no_writethrough(_));
pg_check_decl!(pg_fsync_writethrough(_));
pg_check_decl!(pg_fdatasync(_));
pg_check_decl!(pg_file_exists(_));
pg_check_decl!(pg_flush_data(_, _, _));
pg_check_decl!(pg_truncate(_, _));
pg_check_decl!(fsync_fname(_, _));
pg_check_decl!(durable_rename(_, _, _));
pg_check_decl!(durable_unlink(_, _));
pg_check_decl!(InitFileAccess());
pg_check_decl!(InitTemporaryFileAccess());
pg_check_decl!(set_max_safe_fds());
pg_check_decl!(BasicOpenFile(_, _));
pg_check_decl!(BasicOpenFilePerm(_, _, _));
pg_check_decl!(AcquireExternalFD());
pg_check_decl!(ReserveExternalFD());
pg_check_decl!(ReleaseExternalFD());
pg_check_decl!(PathNameOpenFile(_, _));
pg_check_decl!(PathNameOpenFilePerm(_, _, _));
pg_check_decl!(PathNameCreateTemporaryDir(_, _));
pg_check_decl!(PathNameDeleteTemporaryDir(_));
pg_check_decl!(OpenTemporaryFile(_));
pg_check_decl!(TempTablespacePath(_, _));
pg_check_decl!(PathNameCreateTemporaryFile(_, _));
pg_check_decl!(PathNameOpenTemporaryFile(_, _));
pg_check_decl!(PathNameDeleteTemporaryFile(_, _));
pg_check_decl!(FileClose(_));
pg_check_decl!(FilePrefetch(_, _, _, _));
pg_check_decl!(FileWriteback(_, _, _, _));
pg_check_decl!(FileReadV(_, _, _, _, _));
pg_check_decl!(FileStartReadV(_, _, _, _, _));
pg_check_decl!(FileWriteV(_, _, _, _, _));
pg_check_decl!(FileSync(_, _));
pg_check_decl!(FileZero(_, _, _, _));
pg_check_decl!(FileFallocate(_, _, _, _));
pg_check_decl!(FileSize(_));
pg_check_decl!(FileTruncate(_, _, _));
pg_check_decl!(FilePathName(_));
pg_check_decl!(FileGetRawDesc(_));
pg_check_decl!(FileGetRawFlags(_));
pg_check_decl!(FileGetRawMode(_));
pg_check_decl!(AllocateFile(_, _));
pg_check_decl!(OpenTransientFile(_, _));
pg_check_decl!(OpenTransientFilePerm(_, _, _));
pg_check_decl!(OpenPipeStream(_, _));
pg_check_decl!(FreeFile(_));
pg_check_decl!(CloseTransientFile(_));
pg_check_decl!(AllocateDir(_));
pg_check_decl!(ReadDir(_, _));
pg_check_decl!(ReadDirExtended(_, _, _));
pg_check_decl!(FreeDir(_));
pg_check_decl!(ClosePipeStream(_));
pg_check_decl!(closeAllVfds());
pg_check_decl!(SetTempTablespaces(_, _));
pg_check_decl!(TempTablespacesAreSet());
pg_check_decl!(GetTempTablespaces(_, _));
pg_check_decl!(GetNextTempTableSpace());
pg_check_decl!(AtEOSubXact_Files(_, _, _));
pg_check_decl!(AtEOXact_Files(_));
pg_check_decl!(RemovePgTempFiles());
pg_check_decl!(RemovePgTempFilesInDir(_, _, _));
pg_check_decl!(looks_like_temp_rel_name(_));
pg_check_decl!(SyncDataDirectory());
pg_check_decl!(fsync_fname_ext(_, _, _, _));
pg_check_decl!(MakePGDirectory(_));
pg_check_decl!(data_sync_elevel(_));
pg_check_decl!(check_debug_io_direct(_, _, _));
pg_check_decl!(assign_debug_io_direct(_, _));

/* Define PG_FLUSH_DATA_WORKS if we have an implementation for pg_flush_data */
/*
 * #if defined(HAVE_SYNC_FILE_RANGE)
 * #define PG_FLUSH_DATA_WORKS 1
 * #elif !defined(WIN32) && defined(MS_ASYNC)
 * #define PG_FLUSH_DATA_WORKS 1
 * #elif defined(USE_POSIX_FADVISE) && defined(POSIX_FADV_DONTNEED)
 * #define PG_FLUSH_DATA_WORKS 1
 * #endif
 *
 * A cfg cannot be named, so each #ifdef PG_FLUSH_DATA_WORKS below is
 * written out as
 * any(HAVE_SYNC_FILE_RANGE, all(not(windows), MS_ASYNC),
 *     all(USE_POSIX_FADVISE, POSIX_FADV_DONTNEED)).
 */

/*
 * We must leave some file descriptors free for system(), the dynamic loader,
 * and other code that tries to open files without consulting fd.c.  This
 * is the number left free.  (While we try fairly hard to prevent EMFILE
 * errors, there's never any guarantee that we won't get ENFILE due to
 * other processes chewing up FDs.  So it's a bad idea to try to open files
 * without consulting fd.c.  Nonetheless we cannot control all code.)
 *
 * Because this is just a fixed setting, we are effectively assuming that
 * no such code will leave FDs open over the long term; otherwise the slop
 * is likely to be insufficient.  Note in particular that we expect that
 * loading a shared library does not result in any permanent increase in
 * the number of open files.  (This appears to be true on most if not
 * all platforms as of Feb 2004.)
 */
/* #define NUM_RESERVED_FDS		10 */
const NUM_RESERVED_FDS: c_int = 10;

/*
 * If we have fewer than this many usable FDs after allowing for the reserved
 * ones, choke.  (This value is chosen to work with "ulimit -n 64", but not
 * much less than that.  Note that this value ensures numExternalFDs can be
 * at least 16; as of this writing, the contrib/postgres_fdw regression tests
 * will not pass unless that can grow to at least 14.)
 */
/* #define FD_MINFREE				48 */
const FD_MINFREE: c_int = 48;

/*
 * A number of platforms allow individual processes to open many more files
 * than they can really support when *many* processes do the same thing.
 * This GUC parameter lets the DBA limit max_safe_fds to something less than
 * what the postmaster's initial probe suggests will work.
 */
#[unsafe(no_mangle)]
pub static mut max_files_per_process: c_int = 1000;

/*
 * Maximum number of file descriptors to open for operations that fd.c knows
 * about (VFDs, AllocateFile etc, or "external" FDs).  This is initialized
 * to a conservative value, and remains that way indefinitely in bootstrap or
 * standalone-backend cases.  In normal postmaster operation, the postmaster
 * calls set_max_safe_fds() late in initialization to update the value, and
 * that value is then inherited by forked subprocesses.
 *
 * Note: the value of max_files_per_process is taken into account while
 * setting this variable, and so need not be tested separately.
 */
#[unsafe(no_mangle)]
pub static mut max_safe_fds: c_int = FD_MINFREE; /* default if not changed */

/* Whether it is safe to continue running after fsync() fails. */
#[unsafe(no_mangle)]
pub static mut data_sync_retry: bool = false;

/* How SyncDataDirectory() should do its job. */
#[unsafe(no_mangle)]
pub static mut recovery_init_sync_method: c_int = DATA_DIR_SYNC_METHOD_FSYNC as c_int;

/* How data files should be bulk-extended with zeros. */
#[unsafe(no_mangle)]
pub static mut file_extend_method: c_int = DEFAULT_FILE_EXTEND_METHOD;

/* Which kinds of files should be opened with PG_O_DIRECT. */
/* no initializer in the C: a tentative definition, so zero */
#[unsafe(no_mangle)]
pub static mut io_direct_flags: c_int = 0;

/* Debugging.... */

/*
 * #ifdef FDDEBUG
 * #define DO_DB(A) \
 *	do { \
 *		int			_do_db_save_errno = errno; \
 *		A; \
 *		errno = _do_db_save_errno; \
 *	} while (0)
 * #else
 * #define DO_DB(A) \
 *	((void) 0)
 * #endif
 */
macro_rules! DO_DB {
    ($a:expr) => {
        #[cfg(FDDEBUG)]
        {
            let _do_db_save_errno: c_int = *errno();
            $a;
            *errno() = _do_db_save_errno;
        }
    };
}

/* #define VFD_CLOSED (-1) */
const VFD_CLOSED: c_int = -1;

/*
 * The index types the C applies the two macros below to: File (an int)
 * everywhere, and Index (an unsigned int) in closeAllVfds() and
 * CleanupTempFiles().  `VfdCache[file]` addresses the element with the
 * index's own value, as C pointer arithmetic does.
 */
trait VfdIndex: Copy {
    fn vfd_offset(self) -> isize;
}
impl VfdIndex for c_int {
    #[inline(always)]
    fn vfd_offset(self) -> isize {
        self as isize
    }
}
impl VfdIndex for c_uint {
    #[inline(always)]
    fn vfd_offset(self) -> isize {
        self as isize
    }
}

/* &VfdCache[file] */
#[inline(always)]
unsafe fn vfd<T: VfdIndex>(file: T) -> *mut Vfd {
    VfdCache.offset(file.vfd_offset())
}

/*
 * #define FileIsValid(file) \
 *	((file) > 0 && (file) < (int) SizeVfdCache && VfdCache[file].fileName != NULL)
 */
#[inline(always)]
unsafe fn FileIsValid(file: File) -> bool {
    file > 0 && file < SizeVfdCache as c_int && !(*vfd(file)).fileName.is_null()
}

/* #define FileIsNotOpen(file) (VfdCache[file].fd == VFD_CLOSED) */
#[inline(always)]
unsafe fn FileIsNotOpen<T: VfdIndex>(file: T) -> bool {
    (*vfd(file)).fd == VFD_CLOSED
}

/* these are the assigned bits in fdstate below: */
/* #define FD_DELETE_AT_CLOSE	(1 << 0) */
const FD_DELETE_AT_CLOSE: c_int = 1 << 0; /* T = delete when closed */
/* #define FD_CLOSE_AT_EOXACT	(1 << 1) */
const FD_CLOSE_AT_EOXACT: c_int = 1 << 1; /* T = close at eoXact */
/* #define FD_TEMP_FILE_LIMIT	(1 << 2) */
const FD_TEMP_FILE_LIMIT: c_int = 1 << 2; /* T = respect temp_file_limit */

#[repr(C)]
struct Vfd {
    fd: c_int,               /* current FD, or VFD_CLOSED if none */
    fdstate: c_ushort,       /* bitflags for VFD's state */
    resowner: ResourceOwner, /* owner, for automatic cleanup */
    nextFree: File,          /* link to next free VFD, if in freelist */
    lruMoreRecently: File,   /* doubly linked recency-of-use list */
    lruLessRecently: File,
    fileSize: pgoff_t,     /* current size of file (0 if not temporary) */
    fileName: *mut c_char, /* name of file, or NULL for unused VFD */
    /* NB: fileName is malloc'd, and must be free'd when closing the VFD */
    fileFlags: c_int, /* open(2) flags for (re)opening the file */
    fileMode: mode_t, /* mode to pass to open(2) */
}

/*
 * The C's layout, on macOS (mode_t an unsigned short) and glibc (an unsigned
 * int), both LP64; checked against sizeof/offsetof of the C struct.
 */
const _: () = assert!(size_of::<Vfd>() == 56);
const _: () = assert!(offset_of!(Vfd, fdstate) == 4);
const _: () = assert!(offset_of!(Vfd, resowner) == 8);
const _: () = assert!(offset_of!(Vfd, nextFree) == 16);
const _: () = assert!(offset_of!(Vfd, lruMoreRecently) == 20);
const _: () = assert!(offset_of!(Vfd, lruLessRecently) == 24);
const _: () = assert!(offset_of!(Vfd, fileSize) == 32);
const _: () = assert!(offset_of!(Vfd, fileName) == 40);
const _: () = assert!(offset_of!(Vfd, fileFlags) == 48);
const _: () = assert!(offset_of!(Vfd, fileMode) == 52);

/*
 * Virtual File Descriptor array pointer and size.  This grows as
 * needed.  'File' values are indexes into this array.
 * Note that VfdCache[0] is not a usable VFD, just a list header.
 */
/* no initializer in the C: a static, so NULL */
static mut VfdCache: *mut Vfd = null_mut();
static mut SizeVfdCache: Size = 0;

/*
 * Number of file descriptors known to be in use by VFD entries.
 */
static mut nfile: c_int = 0;

/*
 * Flag to tell whether it's worth scanning VfdCache looking for temp files
 * to close
 */
static mut have_xact_temporary_files: bool = false;

/*
 * Tracks the total size of all temporary files.  Note: when temp_file_limit
 * is being enforced, this cannot overflow since the limit cannot be more
 * than INT_MAX kilobytes.  When not enforcing, it could theoretically
 * overflow, but we don't care.
 */
static mut temporary_files_size: uint64 = 0;

/* Temporary file access initialized and not yet shut down? */
/*
 * #ifdef USE_ASSERT_CHECKING in the C.  Defined in every build here, since
 * Assert!() type-checks its condition in every build; it is written only
 * under `if ASSERT_CHECKING`, so it stays false where the C has none.
 */
static mut temporary_files_allowed: bool = false;

/*
 * List of OS handles opened with AllocateFile, AllocateDir and
 * OpenTransientFile.
 */
/* typedef enum { ... } AllocateDescKind; an unsigned int, as C gives an
 * enum whose values are all nonnegative */
type AllocateDescKind = c_uint;
const AllocateDescFile: AllocateDescKind = 0;
const AllocateDescPipe: AllocateDescKind = 1;
const AllocateDescDir: AllocateDescKind = 2;
const AllocateDescRawFD: AllocateDescKind = 3;

#[repr(C)]
#[derive(Copy, Clone)]
union AllocateDesc_desc {
    file: *mut FILE,
    dir: *mut DIR,
    fd: c_int,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct AllocateDesc {
    kind: AllocateDescKind,
    create_subid: SubTransactionId,
    desc: AllocateDesc_desc,
}

/* The C's layout (LP64), checked against sizeof/offsetof of the C struct. */
const _: () = assert!(size_of::<AllocateDesc>() == 16);
const _: () = assert!(offset_of!(AllocateDesc, create_subid) == 4);
const _: () = assert!(offset_of!(AllocateDesc, desc) == 8);

static mut numAllocatedDescs: c_int = 0;
static mut maxAllocatedDescs: c_int = 0;
static mut allocatedDescs: *mut AllocateDesc = null_mut();

/*
 * Number of open "external" FDs reported to Reserve/ReleaseExternalFD.
 */
static mut numExternalFDs: c_int = 0;

/*
 * Number of temporary files opened during the current session;
 * this is used in generation of tempfile names.
 */
static mut tempFileCounter: c_long = 0;

/*
 * Array of OIDs of temp tablespaces.  (Some entries may be InvalidOid,
 * indicating that the current database's default tablespace should be used.)
 * When numTempTableSpaces is -1, this has not been set in the current
 * transaction.
 */
static mut tempTableSpaces: *mut Oid = null_mut();
static mut numTempTableSpaces: c_int = -1;
static mut nextTempTableSpace: c_int = 0;

/*--------------------
 *
 * Private Routines
 *
 * Delete		   - delete a file from the Lru ring
 * LruDelete	   - remove a file from the Lru ring and close its FD
 * Insert		   - put a file at the front of the Lru ring
 * LruInsert	   - put a file at the front of the Lru ring and open it
 * ReleaseLruFile  - Release an fd by closing the last entry in the Lru ring
 * ReleaseLruFiles - Release fd(s) until we're under the max_safe_fds limit
 * AllocateVfd	   - grab a free (or new) file record (from VfdCache)
 * FreeVfd		   - free a file record
 *
 * The Least Recently Used ring is a doubly linked list that begins and
 * ends on element zero.  Element zero is special -- it doesn't represent
 * a file and its "fd" field always == VFD_CLOSED.  Element zero is just an
 * anchor that shows us the beginning/end of the ring.
 * Only VFD elements that are currently really open (have an FD assigned) are
 * in the Lru ring.  Elements that are "virtually" open can be recognized
 * by having a non-null fileName field.
 *
 * example:
 *
 *	   /--less----\				   /---------\
 *	   v		   \			  v			  \
 *	 #0 --more---> LeastRecentlyUsed --more-\ \
 *	  ^\									| |
 *	   \\less--> MostRecentlyUsedFile	<---/ |
 *		\more---/					 \--less--/
 *
 *--------------------
 */

/* ResourceOwner callbacks to hold virtual file descriptors */

static file_resowner_desc: ResourceOwnerDesc = ResourceOwnerDesc {
    name: c"File".as_ptr(),
    release_phase: RESOURCE_RELEASE_AFTER_LOCKS,
    release_priority: RELEASE_PRIO_FILES as ResourceReleasePriority,
    ReleaseResource: Some(ResOwnerReleaseFile),
    DebugPrint: Some(ResOwnerPrintFile),
};

/* Convenience wrappers over ResourceOwnerRemember/Forget */
#[inline(always)]
unsafe fn ResourceOwnerRememberFile(owner: ResourceOwner, file: File) {
    ResourceOwnerRemember(owner, Int32GetDatum(file), &file_resowner_desc);
}
#[inline(always)]
unsafe fn ResourceOwnerForgetFile(owner: ResourceOwner, file: File) {
    ResourceOwnerForget(owner, Int32GetDatum(file), &file_resowner_desc);
}

/*
 * pg_fsync --- do fsync with or without writethrough
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_fsync(fd: c_int) -> c_int {
    /* #if !defined(WIN32) && defined(USE_ASSERT_CHECKING) */
    #[cfg(not(windows))]
    if ASSERT_CHECKING {
        let mut st: MaybeUninit<stat> = MaybeUninit::uninit();

        /*
         * Some operating system implementations of fsync() have requirements
         * about the file access modes that were used when their file descriptor
         * argument was opened, and these requirements differ depending on whether
         * the file descriptor is for a directory.
         *
         * For any file descriptor that may eventually be handed to fsync(), we
         * should have opened it with access modes that are compatible with
         * fsync() on all supported systems, otherwise the code may not be
         * portable, even if it runs ok on the current system.
         *
         * We assert here that a descriptor for a file was opened with write
         * permissions (i.e., not O_RDONLY) and for a directory without write
         * permissions (O_RDONLY).  Notice that the assertion check is made even
         * if fsync() is disabled.
         *
         * If fstat() fails, ignore it and let the follow-up fsync() complain.
         */
        if fstat(fd, st.as_mut_ptr()) == 0 {
            let mut desc_flags: c_int = fcntl(fd, F_GETFL);

            desc_flags &= O_ACCMODE;

            if S_ISDIR((*st.as_ptr()).st_mode) != 0 {
                Assert!(desc_flags == O_RDONLY);
            } else {
                Assert!(desc_flags != O_RDONLY);
            }
        }
        *errno() = 0;
    }

    /* #if is to skip the wal_sync_method test if there's no need for it */
    /* #if defined(HAVE_FSYNC_WRITETHROUGH) */
    #[cfg(HAVE_FSYNC_WRITETHROUGH)]
    if wal_sync_method == WAL_SYNC_METHOD_FSYNC_WRITETHROUGH as c_int {
        return pg_fsync_writethrough(fd);
    }
    /* else (#endif) */
    pg_fsync_no_writethrough(fd)
}

/*
 * pg_fsync_no_writethrough --- same as fsync except does nothing if
 *	enableFsync is off
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_fsync_no_writethrough(fd: c_int) -> c_int {
    let mut rc: c_int;

    if !enableFsync {
        return 0;
    }

    /* retry: */
    loop {
        rc = fsync(fd);

        if rc == -1 && *errno() == EINTR {
            continue; /* goto retry */
        }

        return rc;
    }
}

/*
 * pg_fsync_writethrough
 */
#[cfg_attr(not(F_FULLFSYNC), allow(unused_variables))] /* fd, as in the C */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_fsync_writethrough(fd: c_int) -> c_int {
    if enableFsync {
        /* #if defined(F_FULLFSYNC) */
        #[cfg(F_FULLFSYNC)]
        {
            return if fcntl(fd, F_FULLFSYNC, 0) == -1 {
                -1
            } else {
                0
            };
        }
        /* #else */
        #[cfg(not(F_FULLFSYNC))]
        {
            *errno() = ENOSYS;
            return -1;
        }
        /* #endif */
    }
    /* else */
    0
}

/*
 * pg_fdatasync --- same as fdatasync except does nothing if enableFsync is off
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_fdatasync(fd: c_int) -> c_int {
    let mut rc: c_int;

    if !enableFsync {
        return 0;
    }

    /* retry: */
    loop {
        rc = fdatasync(fd);

        if rc == -1 && *errno() == EINTR {
            continue; /* goto retry */
        }

        return rc;
    }
}

/*
 * pg_file_exists -- check that a file exists.
 *
 * This requires an absolute path to the file.  Returns true if the file is
 * not a directory, false otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_file_exists(name: *const c_char) -> bool {
    pg_func!(pg_file_exists);
    let mut st: MaybeUninit<stat> = MaybeUninit::uninit();

    Assert!(!name.is_null());

    if stat(name, st.as_mut_ptr()) == 0 {
        return S_ISDIR((*st.as_ptr()).st_mode) == 0;
    } else if !(*errno() == ENOENT || *errno() == ENOTDIR || *errno() == EACCES) {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not access file \"%s\": %m", name)
        );
    }

    false
}

/*
 * pg_flush_data --- advise OS that the described dirty data should be flushed
 *
 * offset of 0 with nbytes 0 means that the entire file should be flushed
 */
/*
 * The C compiles every alternative the platform supports, one after the
 * other; on Linux the first returns, and the code after it is unreachable,
 * as in the C.
 */
#[allow(unreachable_code, unused_mut)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_flush_data(fd: c_int, offset: pgoff_t, mut nbytes: pgoff_t) {
    pg_func!(pg_flush_data);
    /*
     * Right now file flushing is primarily used to avoid making later
     * fsync()/fdatasync() calls have less impact. Thus don't trigger flushes
     * if fsyncs are disabled - that's a decision we might want to make
     * configurable at some point.
     */
    if !enableFsync {
        return;
    }

    /*
     * We compile all alternatives that are supported on the current platform,
     * to find portability problems more easily.
     */
    /* #if defined(HAVE_SYNC_FILE_RANGE) */
    #[cfg(HAVE_SYNC_FILE_RANGE)]
    {
        let mut rc: c_int;
        static mut not_implemented_by_kernel: bool = false;

        if not_implemented_by_kernel {
            return;
        }

        /* retry: */
        loop {
            /*
             * sync_file_range(SYNC_FILE_RANGE_WRITE), currently linux specific,
             * tells the OS that writeback for the specified blocks should be
             * started, but that we don't want to wait for completion.  Note that
             * this call might block if too much dirty data exists in the range.
             * This is the preferable method on OSs supporting it, as it works
             * reliably when available (contrast to msync()) and doesn't flush out
             * clean data (like FADV_DONTNEED).
             */
            rc = sync_file_range(fd, offset as _, nbytes as _, SYNC_FILE_RANGE_WRITE as _);
            if rc != 0 {
                let elevel: c_int;

                if *errno() == EINTR {
                    continue; /* goto retry */
                }

                /*
                 * For systems that don't have an implementation of
                 * sync_file_range() such as Windows WSL, generate only one
                 * warning and then suppress all further attempts by this process.
                 */
                if *errno() == ENOSYS {
                    elevel = WARNING;
                    not_implemented_by_kernel = true;
                } else {
                    elevel = data_sync_elevel(WARNING);
                }

                ereport!(
                    elevel,
                    errcode_for_file_access(),
                    errmsg!("could not flush dirty data: %m")
                );
            }

            return;
        }
    }
    /* #endif */
    /* #if !defined(WIN32) && defined(MS_ASYNC) */
    #[cfg(all(not(windows), MS_ASYNC))]
    {
        let p: *mut c_void;
        static mut pagesize: c_int = 0;

        /*
         * On several OSs msync(MS_ASYNC) on a mmap'ed file triggers
         * writeback. On linux it only does so if MS_SYNC is specified, but
         * then it does the writeback synchronously. Luckily all common linux
         * systems have sync_file_range().  This is preferable over
         * FADV_DONTNEED because it doesn't flush out clean data.
         *
         * We map the file (mmap()), tell the kernel to sync back the contents
         * (msync()), and then remove the mapping again (munmap()).
         */

        /* mmap() needs actual length if we want to map whole file */
        if offset == 0 && nbytes == 0 {
            nbytes = lseek(fd, 0, SEEK_END);
            if nbytes < 0 {
                ereport!(
                    WARNING,
                    errcode_for_file_access(),
                    errmsg!("could not determine dirty data size: %m")
                );
                return;
            }
        }

        /*
         * Some platforms reject partial-page mmap() attempts.  To deal with
         * that, just truncate the request to a page boundary.  If any extra
         * bytes don't get flushed, well, it's only a hint anyway.
         */

        /* fetch pagesize only once */
        if pagesize == 0 {
            pagesize = sysconf(_SC_PAGESIZE) as c_int;
        }

        /* align length to pagesize, dropping any fractional page */
        if pagesize > 0 {
            /* the product is no larger in magnitude than nbytes */
            nbytes = (nbytes / pagesize as pgoff_t) * pagesize as pgoff_t;
        }

        /* fractional-page request is a no-op */
        if nbytes <= 0 {
            return;
        }

        /*
         * mmap could well fail, particularly on 32-bit platforms where there
         * may simply not be enough address space.  If so, silently fall
         * through to the next implementation.
         */
        if nbytes <= SSIZE_MAX as pgoff_t {
            p = mmap(
                null_mut(),
                nbytes as usize,
                PROT_READ,
                MAP_SHARED,
                fd,
                offset,
            );
        } else {
            p = MAP_FAILED;
        }

        if p != MAP_FAILED {
            let mut rc: c_int;

            rc = msync(p, nbytes as usize, MS_ASYNC);
            if rc != 0 {
                ereport!(
                    data_sync_elevel(WARNING),
                    errcode_for_file_access(),
                    errmsg!("could not flush dirty data: %m")
                );
                /* NB: need to fall through to munmap()! */
            }

            rc = munmap(p, nbytes as usize);
            if rc != 0 {
                /* FATAL error because mapping would remain */
                ereport!(
                    FATAL,
                    errcode_for_file_access(),
                    errmsg!("could not munmap() while flushing data: %m")
                );
            }

            return;
        }
    }
    /* #endif */
    /* #if defined(USE_POSIX_FADVISE) && defined(POSIX_FADV_DONTNEED) */
    #[cfg(all(USE_POSIX_FADVISE, POSIX_FADV_DONTNEED))]
    {
        let rc: c_int;

        /*
         * Signal the kernel that the passed in range should not be cached
         * anymore. This has the, desired, side effect of writing out dirty
         * data, and the, undesired, side effect of likely discarding useful
         * clean cached blocks.  For the latter reason this is the least
         * preferable method.
         */

        rc = posix_fadvise(fd, offset as _, nbytes as _, POSIX_FADV_DONTNEED);

        if rc != 0 {
            /* update errno for %m et al */
            *errno() = rc;

            /* don't error out, this is just a performance optimization */
            ereport!(
                WARNING,
                errcode_for_file_access(),
                errmsg!("could not flush dirty data: %m")
            );
        }

        return;
    }
    /* #endif */
}

/*
 * Truncate an open file to a given length.
 */
unsafe fn pg_ftruncate(fd: c_int, length: pgoff_t) -> c_int {
    let mut ret: c_int;

    /* retry: */
    loop {
        ret = ftruncate(fd, length);

        if ret == -1 && *errno() == EINTR {
            continue; /* goto retry */
        }

        return ret;
    }
}

/*
 * Truncate a file to a given length by name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_truncate(path: *const c_char, length: pgoff_t) -> c_int {
    let mut ret: c_int;
    /* #ifdef WIN32 */
    #[cfg(windows)]
    {
        let save_errno: c_int;
        let fd: c_int;

        fd = OpenTransientFile(path, O_RDWR | PG_BINARY);
        if fd >= 0 {
            ret = pg_ftruncate(fd, length);
            save_errno = *errno();
            CloseTransientFile(fd);
            *errno() = save_errno;
        } else {
            ret = -1;
        }
    }
    /* #else */
    #[cfg(not(windows))]
    {
        /* retry: */
        loop {
            ret = truncate(path, length);

            if ret == -1 && *errno() == EINTR {
                continue; /* goto retry */
            }
            break;
        }
    }
    /* #endif */

    ret
}

/*
 * fsync_fname -- fsync a file or directory, handling errors properly
 *
 * Try to fsync a file or directory. When doing the latter, ignore errors that
 * indicate the OS just doesn't allow/require fsyncing directories.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fsync_fname(fname: *const c_char, isdir: bool) {
    fsync_fname_ext(fname, isdir, false, data_sync_elevel(ERROR));
}

/*
 * durable_rename -- rename(2) wrapper, issuing fsyncs required for durability
 *
 * This routine ensures that, after returning, the effect of renaming file
 * persists in case of a crash. A crash while this routine is running will
 * leave you with either the pre-existing or the moved file in place of the
 * new file; no mixed state or truncated files are possible.
 *
 * It does so by using fsync on the old filename and the possibly existing
 * target filename before the rename, and the target file and directory after.
 *
 * Note that rename() cannot be used across arbitrary directories, as they
 * might not be on the same filesystem. Therefore this routine does not
 * support renaming across directories.
 *
 * Log errors with the caller specified severity.
 *
 * Returns 0 if the operation succeeded, -1 otherwise. Note that errno is not
 * valid upon return.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn durable_rename(
    oldfile: *const c_char,
    newfile: *const c_char,
    elevel: c_int,
) -> c_int {
    pg_func!(durable_rename);
    let fd: c_int;

    /*
     * First fsync the old and target path (if it exists), to ensure that they
     * are properly persistent on disk. Syncing the target file is not
     * strictly necessary, but it makes it easier to reason about crashes;
     * because it's then guaranteed that either source or target file exists
     * after a crash.
     */
    if fsync_fname_ext(oldfile, false, false, elevel) != 0 {
        return -1;
    }

    fd = OpenTransientFile(newfile, PG_BINARY | O_RDWR);
    if fd < 0 {
        if *errno() != ENOENT {
            ereport!(
                elevel,
                errcode_for_file_access(),
                errmsg!("could not open file \"%s\": %m", newfile)
            );
            return -1;
        }
    } else {
        if pg_fsync(fd) != 0 {
            let save_errno: c_int;

            /* close file upon error, might not be in transaction context */
            save_errno = *errno();
            CloseTransientFile(fd);
            *errno() = save_errno;

            ereport!(
                elevel,
                errcode_for_file_access(),
                errmsg!("could not fsync file \"%s\": %m", newfile)
            );
            return -1;
        }

        if CloseTransientFile(fd) != 0 {
            ereport!(
                elevel,
                errcode_for_file_access(),
                errmsg!("could not close file \"%s\": %m", newfile)
            );
            return -1;
        }
    }

    /* Time to do the real deal... */
    if rename(oldfile, newfile) < 0 {
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!(
                "could not rename file \"%s\" to \"%s\": %m",
                oldfile,
                newfile
            )
        );
        return -1;
    }

    /*
     * To guarantee renaming the file is persistent, fsync the file with its
     * new name, and its containing directory.
     */
    if fsync_fname_ext(newfile, false, false, elevel) != 0 {
        return -1;
    }

    if fsync_parent_path(newfile, elevel) != 0 {
        return -1;
    }

    0
}

/*
 * durable_unlink -- remove a file in a durable manner
 *
 * This routine ensures that, after returning, the effect of removing file
 * persists in case of a crash. A crash while this routine is running will
 * leave the system in no mixed state.
 *
 * It does so by using fsync on the parent directory of the file after the
 * actual removal is done.
 *
 * Log errors with the severity specified by caller.
 *
 * Returns 0 if the operation succeeded, -1 otherwise. Note that errno is not
 * valid upon return.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn durable_unlink(fname: *const c_char, elevel: c_int) -> c_int {
    pg_func!(durable_unlink);
    if unlink(fname) < 0 {
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!("could not remove file \"%s\": %m", fname)
        );
        return -1;
    }

    /*
     * To guarantee that the removal of the file is persistent, fsync its
     * parent directory.
     */
    if fsync_parent_path(fname, elevel) != 0 {
        return -1;
    }

    0
}

/*
 * InitFileAccess --- initialize this module during backend startup
 *
 * This is called during either normal or standalone backend start.
 * It is *not* called in the postmaster.
 *
 * Note that this does not initialize temporary file access, that is
 * separately initialized via InitTemporaryFileAccess().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitFileAccess() {
    pg_func!(InitFileAccess);
    Assert!(SizeVfdCache == 0); /* call me only once */

    /* initialize cache header entry */
    VfdCache = malloc(size_of::<Vfd>() as _) as *mut Vfd;
    if VfdCache.is_null() {
        ereport!(
            FATAL,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
    }

    MemSet(vfd::<File>(0), 0, size_of::<Vfd>());
    (*VfdCache).fd = VFD_CLOSED;

    SizeVfdCache = 1;
}

/*
 * InitTemporaryFileAccess --- initialize temporary file access during startup
 *
 * This is called during either normal or standalone backend start.
 * It is *not* called in the postmaster.
 *
 * This is separate from InitFileAccess() because temporary file cleanup can
 * cause pgstat reporting. As pgstat is shut down during before_shmem_exit(),
 * our reporting has to happen before that. Low level file access should be
 * available for longer, hence the separate initialization / shutdown of
 * temporary file handling.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitTemporaryFileAccess() {
    Assert!(SizeVfdCache != 0); /* InitFileAccess() needs to have run */
    Assert!(!temporary_files_allowed); /* call me only once */

    /*
     * Register before-shmem-exit hook to ensure temp files are dropped while
     * we can still report stats.
     */
    before_shmem_exit(Some(BeforeShmemExit_Files), 0 as Datum);

    /* #ifdef USE_ASSERT_CHECKING */
    if ASSERT_CHECKING {
        temporary_files_allowed = true;
    }
}

/*
 * count_usable_fds --- count how many FDs the system will let us open,
 *		and estimate how many are already open.
 *
 * We stop counting if usable_fds reaches max_to_probe.  Note: a small
 * value of max_to_probe might result in an underestimate of already_open;
 * we must fill in any "gaps" in the set of used FDs before the calculation
 * of already_open will give the right answer.  In practice, max_to_probe
 * of a couple of dozen should be enough to ensure good results.
 *
 * We assume stderr (FD 2) is available for dup'ing.  While the calling
 * script could theoretically close that, it would be a really bad idea,
 * since then one risks loss of error messages from, e.g., libc.
 */
unsafe fn count_usable_fds(max_to_probe: c_int, usable_fds: *mut c_int, already_open: *mut c_int) {
    pg_func!(count_usable_fds);
    let mut fd: *mut c_int;
    let mut size: c_int;
    let mut used: c_int = 0;
    let mut highestfd: c_int = 0;
    let mut j: c_int;

    #[cfg(HAVE_GETRLIMIT)]
    let mut rlim: MaybeUninit<rlimit> = MaybeUninit::uninit();
    #[cfg(HAVE_GETRLIMIT)]
    let getrlimit_status: c_int;

    size = 1024;
    fd = palloc((size as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;

    #[cfg(HAVE_GETRLIMIT)]
    {
        getrlimit_status = getrlimit(RLIMIT_NOFILE as _, rlim.as_mut_ptr());
        if getrlimit_status != 0 {
            ereport!(WARNING, errmsg!("getrlimit failed: %m"));
        }
    } /* HAVE_GETRLIMIT */

    /* dup until failure or probe limit reached */
    loop {
        let thisfd: c_int;

        /* #ifdef HAVE_GETRLIMIT */
        /*
         * don't go beyond RLIMIT_NOFILE; causes irritating kernel logs on
         * some platforms
         */
        #[cfg(HAVE_GETRLIMIT)]
        if getrlimit_status == 0 && highestfd as rlim_t >= (*rlim.as_ptr()).rlim_cur.wrapping_sub(1)
        {
            break;
        }

        thisfd = dup(2);
        if thisfd < 0 {
            /* Expect EMFILE or ENFILE, else it's fishy */
            if *errno() != EMFILE && *errno() != ENFILE {
                elog!(
                    WARNING,
                    "duplicating stderr file descriptor failed after %d successes: %m",
                    used
                );
            }
            break;
        }

        if used >= size {
            size = size.wrapping_mul(2);
            fd = repalloc(
                fd as *mut c_void,
                (size as Size).wrapping_mul(size_of::<c_int>()),
            ) as *mut c_int;
        }
        *fd.add(used as usize) = thisfd;
        used += 1;

        if highestfd < thisfd {
            highestfd = thisfd;
        }

        if used >= max_to_probe {
            break;
        }
    }

    /* release the files we opened */
    j = 0;
    while j < used {
        close(*fd.add(j as usize));
        j += 1;
    }

    pfree(fd as *mut c_void);

    /*
     * Return results.  usable_fds is just the number of successful dups. We
     * assume that the system limit is highestfd+1 (remember 0 is a legal FD
     * number) and so already_open is highestfd+1 - usable_fds.
     */
    *usable_fds = used;
    *already_open = highestfd + 1 - used;
}

/*
 * set_max_safe_fds
 *		Determine number of file descriptors that fd.c is allowed to use
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_max_safe_fds() {
    pg_func!(set_max_safe_fds);
    let mut usable_fds: c_int = 0;
    let mut already_open: c_int = 0;

    /*----------
     * We want to set max_safe_fds to
     *			MIN(usable_fds, max_files_per_process)
     * less the slop factor for files that are opened without consulting
     * fd.c.  This ensures that we won't allow to open more than
     * max_files_per_process, or the experimentally-determined EMFILE limit,
     * additional files.
     *----------
     */
    count_usable_fds(
        max_files_per_process,
        &raw mut usable_fds,
        &raw mut already_open,
    );

    max_safe_fds = Min(usable_fds, max_files_per_process);

    /*
     * Take off the FDs reserved for system() etc.
     */
    max_safe_fds -= NUM_RESERVED_FDS;

    /*
     * Make sure we still have enough to get by.
     */
    if max_safe_fds < FD_MINFREE {
        ereport!(
            FATAL,
            errcode(ERRCODE_INSUFFICIENT_RESOURCES),
            errmsg!("insufficient file descriptors available to start server process"),
            errdetail!(
                "System allows %d, server needs at least %d, %d files are already open.",
                max_safe_fds + NUM_RESERVED_FDS,
                FD_MINFREE + NUM_RESERVED_FDS,
                already_open
            )
        );
    }

    elog!(
        DEBUG2,
        "max_safe_fds = %d, usable_fds = %d, already_open = %d",
        max_safe_fds,
        usable_fds,
        already_open
    );
}

/*
 * Open a file with BasicOpenFilePerm() and pass default file mode for the
 * fileMode parameter.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BasicOpenFile(fileName: *const c_char, fileFlags: c_int) -> c_int {
    BasicOpenFilePerm(fileName, fileFlags, pg_file_create_mode as mode_t)
}

/*
 * BasicOpenFilePerm --- same as open(2) except can free other FDs if needed
 *
 * This is exported for use by places that really want a plain kernel FD,
 * but need to be proof against running out of FDs.  Once an FD has been
 * successfully returned, it is the caller's responsibility to ensure that
 * it will not be leaked on ereport()!	Most users should *not* call this
 * routine directly, but instead use the VFD abstraction level, which
 * provides protection against descriptor leaks as well as management of
 * files that need to be open for more than a short period of time.
 *
 * Ideally this should be the *only* direct call of open() in the backend.
 * In practice, the postmaster calls open() directly, and there are some
 * direct open() calls done early in backend startup.  Those are OK since
 * this module wouldn't have any open files to close at that point anyway.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BasicOpenFilePerm(
    fileName: *const c_char,
    fileFlags: c_int,
    fileMode: mode_t,
) -> c_int {
    pg_func!(BasicOpenFilePerm);
    let mut fd: c_int;

    /* tryAgain: */
    loop {
        /*
         * open() is variadic: the mode undergoes the default argument
         * promotions, to an int on macOS (mode_t is an unsigned short) and
         * staying an unsigned int in glibc.  The bits are the same.
         */
        /* #ifdef PG_O_DIRECT_USE_F_NOCACHE */
        #[cfg(PG_O_DIRECT_USE_F_NOCACHE)]
        {
            /* int & unsigned int (PG_O_DIRECT) is an unsigned int, passed
             * as an int */
            fd = open(
                fileName,
                (fileFlags as c_uint & !PG_O_DIRECT) as c_int,
                fileMode as c_uint,
            );
        }
        /* #else */
        #[cfg(not(PG_O_DIRECT_USE_F_NOCACHE))]
        {
            fd = open(fileName, fileFlags, fileMode as c_uint);
        }
        /* #endif */

        if fd >= 0 {
            /* #ifdef PG_O_DIRECT_USE_F_NOCACHE */
            #[cfg(PG_O_DIRECT_USE_F_NOCACHE)]
            if (fileFlags as c_uint & PG_O_DIRECT) != 0 {
                if fcntl(fd, F_NOCACHE, 1) < 0 {
                    let save_errno: c_int = *errno();

                    close(fd);
                    *errno() = save_errno;
                    return -1;
                }
            }
            /* #endif */

            return fd; /* success! */
        }

        if *errno() == EMFILE || *errno() == ENFILE {
            let save_errno: c_int = *errno();

            ereport!(
                LOG,
                errcode(ERRCODE_INSUFFICIENT_RESOURCES),
                errmsg!("out of file descriptors: %m; release and retry")
            );
            *errno() = 0;
            if ReleaseLruFile() {
                continue; /* goto tryAgain */
            }
            *errno() = save_errno;
        }

        return -1; /* failure */
    }
}

/*
 * AcquireExternalFD - attempt to reserve an external file descriptor
 *
 * This should be used by callers that need to hold a file descriptor open
 * over more than a short interval, but cannot use any of the other facilities
 * provided by this module.
 *
 * The difference between this and the underlying ReserveExternalFD function
 * is that this will report failure (by setting errno and returning false)
 * if "too many" external FDs are already reserved.  This should be used in
 * any code where the total number of FDs to be reserved is not predictable
 * and small.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AcquireExternalFD() -> bool {
    /*
     * We don't want more than max_safe_fds / 3 FDs to be consumed for
     * "external" FDs.
     */
    if numExternalFDs < max_safe_fds / 3 {
        ReserveExternalFD();
        return true;
    }
    *errno() = EMFILE;
    false
}

/*
 * ReserveExternalFD - report external consumption of a file descriptor
 *
 * This should be used by callers that need to hold a file descriptor open
 * over more than a short interval, but cannot use any of the other facilities
 * provided by this module.  This just tracks the use of the FD and closes
 * VFDs if needed to ensure we keep NUM_RESERVED_FDS FDs available.
 *
 * Call this directly only in code where failure to reserve the FD would be
 * fatal; for example, the WAL-writing code does so, since the alternative is
 * session failure.  Also, it's very unwise to do so in code that could
 * consume more than one FD per process.
 *
 * Note: as long as everybody plays nice so that NUM_RESERVED_FDS FDs remain
 * available, it doesn't matter too much whether this is called before or
 * after actually opening the FD; but doing so beforehand reduces the risk of
 * an EMFILE failure if not everybody played nice.  In any case, it's solely
 * caller's responsibility to keep the external-FD count in sync with reality.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReserveExternalFD() {
    /*
     * Release VFDs if needed to stay safe.  Because we do this before
     * incrementing numExternalFDs, the final state will be as desired, i.e.,
     * nfile + numAllocatedDescs + numExternalFDs <= max_safe_fds.
     */
    ReleaseLruFiles();

    numExternalFDs += 1;
}

/*
 * ReleaseExternalFD - report release of an external file descriptor
 *
 * This is guaranteed not to change errno, so it can be used in failure paths.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReleaseExternalFD() {
    Assert!(numExternalFDs > 0);
    numExternalFDs -= 1;
}

/* #if defined(FDDEBUG) */
#[cfg(FDDEBUG)]
unsafe fn _dump_lru() {
    pg_func!(_dump_lru);
    let mut mru: c_int = (*vfd::<File>(0)).lruLessRecently;
    let mut vfdP: *mut Vfd = vfd(mru);
    let mut buf: [c_char; 2048] = [0; 2048];
    let bufp: *mut c_char = buf.as_mut_ptr();
    let bufsize: usize = size_of::<[c_char; 2048]>();

    snprintf!(bufp, bufsize, "LRU: MOST %d ", mru);
    while mru != 0 {
        mru = (*vfdP).lruLessRecently;
        vfdP = vfd(mru);
        snprintf!(bufp.add(strlen(bufp)), bufsize - strlen(bufp), "%d ", mru);
    }
    snprintf!(bufp.add(strlen(bufp)), bufsize - strlen(bufp), "LEAST");
    elog!(LOG, "%s", bufp);
}
/* #endif FDDEBUG */

unsafe fn Delete(file: File) {
    pg_func!(Delete);
    let vfdP: *mut Vfd;

    Assert!(file != 0);

    DO_DB!(elog!(LOG, "Delete %d (%s)", file, (*vfd(file)).fileName));
    DO_DB!(_dump_lru());

    vfdP = vfd(file);

    (*vfd((*vfdP).lruLessRecently)).lruMoreRecently = (*vfdP).lruMoreRecently;
    (*vfd((*vfdP).lruMoreRecently)).lruLessRecently = (*vfdP).lruLessRecently;

    DO_DB!(_dump_lru());
}

unsafe fn LruDelete(file: File) {
    pg_func!(LruDelete);
    let vfdP: *mut Vfd;

    Assert!(file != 0);

    DO_DB!(elog!(LOG, "LruDelete %d (%s)", file, (*vfd(file)).fileName));

    vfdP = vfd(file);

    pgaio_closing_fd((*vfdP).fd);

    /*
     * Close the file.  We aren't expecting this to fail; if it does, better
     * to leak the FD than to mess up our internal state.
     */
    if close((*vfdP).fd) != 0 {
        elog!(
            if ((*vfdP).fdstate as c_int & FD_TEMP_FILE_LIMIT) != 0 {
                LOG
            } else {
                data_sync_elevel(LOG)
            },
            "could not close file \"%s\": %m",
            (*vfdP).fileName
        );
    }
    (*vfdP).fd = VFD_CLOSED;
    nfile -= 1;

    /* delete the vfd record from the LRU ring */
    Delete(file);
}

unsafe fn Insert(file: File) {
    pg_func!(Insert);
    let vfdP: *mut Vfd;

    Assert!(file != 0);

    DO_DB!(elog!(LOG, "Insert %d (%s)", file, (*vfd(file)).fileName));
    DO_DB!(_dump_lru());

    vfdP = vfd(file);

    (*vfdP).lruMoreRecently = 0;
    (*vfdP).lruLessRecently = (*vfd::<File>(0)).lruLessRecently;
    (*vfd::<File>(0)).lruLessRecently = file;
    (*vfd((*vfdP).lruLessRecently)).lruMoreRecently = file;

    DO_DB!(_dump_lru());
}

/* returns 0 on success, -1 on re-open failure (with errno set) */
unsafe fn LruInsert(file: File) -> c_int {
    pg_func!(LruInsert);
    let vfdP: *mut Vfd;

    Assert!(file != 0);

    DO_DB!(elog!(LOG, "LruInsert %d (%s)", file, (*vfd(file)).fileName));

    vfdP = vfd(file);

    if FileIsNotOpen(file) {
        /* Close excess kernel FDs. */
        ReleaseLruFiles();

        /*
         * The open could still fail for lack of file descriptors, eg due to
         * overall system file table being full.  So, be prepared to release
         * another FD if necessary...
         */
        (*vfdP).fd = BasicOpenFilePerm((*vfdP).fileName, (*vfdP).fileFlags, (*vfdP).fileMode);
        if (*vfdP).fd < 0 {
            DO_DB!(elog!(LOG, "re-open failed: %m"));
            return -1;
        } else {
            nfile += 1;
        }
    }

    /*
     * put it at the head of the Lru ring
     */

    Insert(file);

    0
}

/*
 * Release one kernel FD by closing the least-recently-used VFD.
 */
unsafe fn ReleaseLruFile() -> bool {
    pg_func!(ReleaseLruFile);
    DO_DB!(elog!(LOG, "ReleaseLruFile. Opened %d", nfile));

    if nfile > 0 {
        /*
         * There are opened files and so there should be at least one used vfd
         * in the ring.
         */
        Assert!((*vfd::<File>(0)).lruMoreRecently != 0);
        LruDelete((*vfd::<File>(0)).lruMoreRecently);
        return true; /* freed a file */
    }
    false /* no files available to free */
}

/*
 * Release kernel FDs as needed to get under the max_safe_fds limit.
 * After calling this, it's OK to try to open another file.
 */
unsafe fn ReleaseLruFiles() {
    /* the three counts are each bounded by max_safe_fds */
    while nfile + numAllocatedDescs + numExternalFDs >= max_safe_fds {
        if !ReleaseLruFile() {
            break;
        }
    }
}

unsafe fn AllocateVfd() -> File {
    pg_func!(AllocateVfd);
    let mut i: Index;
    let file: File;

    DO_DB!(elog!(LOG, "AllocateVfd. Size %zu", SizeVfdCache));

    Assert!(SizeVfdCache > 0); /* InitFileAccess not called? */

    if (*vfd::<File>(0)).nextFree == 0 {
        /*
         * The free list is empty so it is time to increase the size of the
         * array.  We choose to double it each time this happens. However,
         * there's not much point in starting *real* small.
         */
        let mut newCacheSize: Size = SizeVfdCache.wrapping_mul(2);
        let newVfdCache: *mut Vfd;

        if newCacheSize < 32 {
            newCacheSize = 32;
        }

        /*
         * Be careful not to clobber VfdCache ptr if realloc fails.
         */
        newVfdCache = realloc(
            VfdCache as *mut c_void,
            size_of::<Vfd>().wrapping_mul(newCacheSize) as _,
        ) as *mut Vfd;
        if newVfdCache.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of memory")
            );
        }
        VfdCache = newVfdCache;

        /*
         * Initialize the new entries and link them into the free list.
         */
        i = SizeVfdCache as Index;
        while (i as Size) < newCacheSize {
            MemSet(vfd(i), 0, size_of::<Vfd>());
            (*vfd(i)).nextFree = i.wrapping_add(1) as File;
            (*vfd(i)).fd = VFD_CLOSED;
            i = i.wrapping_add(1);
        }
        (*VfdCache.add(newCacheSize.wrapping_sub(1))).nextFree = 0;
        (*vfd::<File>(0)).nextFree = SizeVfdCache as File;

        /*
         * Record the new size
         */
        SizeVfdCache = newCacheSize;
    }

    file = (*vfd::<File>(0)).nextFree;

    (*vfd::<File>(0)).nextFree = (*vfd(file)).nextFree;

    file
}

unsafe fn FreeVfd(file: File) {
    pg_func!(FreeVfd);
    let vfdP: *mut Vfd = vfd(file);

    DO_DB!(elog!(
        LOG,
        "FreeVfd: %d (%s)",
        file,
        if !(*vfdP).fileName.is_null() {
            (*vfdP).fileName as *const c_char
        } else {
            c"".as_ptr()
        }
    ));

    if !(*vfdP).fileName.is_null() {
        free((*vfdP).fileName as *mut c_void);
        (*vfdP).fileName = null_mut();
    }
    (*vfdP).fdstate = 0x0;

    (*vfdP).nextFree = (*vfd::<File>(0)).nextFree;
    (*vfd::<File>(0)).nextFree = file;
}

/* returns 0 on success, -1 on re-open failure (with errno set) */
unsafe fn FileAccess(file: File) -> c_int {
    pg_func!(FileAccess);
    let returnValue: c_int;

    DO_DB!(elog!(
        LOG,
        "FileAccess %d (%s)",
        file,
        (*vfd(file)).fileName
    ));

    /*
     * Is the file open?  If not, open it and put it at the head of the LRU
     * ring (possibly closing the least recently used file to get an FD).
     */

    if FileIsNotOpen(file) {
        returnValue = LruInsert(file);
        if returnValue != 0 {
            return returnValue;
        }
    } else if (*vfd::<File>(0)).lruLessRecently != file {
        /*
         * We now know that the file is open and that it is not the last one
         * accessed, so we need to move it to the head of the Lru ring.
         */

        Delete(file);
        Insert(file);
    }

    0
}

/*
 * Called whenever a temporary file is deleted to report its size.
 */
unsafe fn ReportTemporaryFileUsage(path: *const c_char, size: pgoff_t) {
    pg_func!(ReportTemporaryFileUsage);
    pgstat_report_tempfile(size as usize);

    if log_temp_files >= 0 {
        if (size / 1024) >= log_temp_files as pgoff_t {
            ereport!(
                LOG,
                errmsg!(
                    "temporary file: path \"%s\", size %lu",
                    path,
                    size as c_ulong
                )
            );
        }
    }
}

/*
 * Called to register a temporary file for automatic close.
 * ResourceOwnerEnlarge(CurrentResourceOwner) must have been called
 * before the file was opened.
 */
unsafe fn RegisterTemporaryFile(file: File) {
    ResourceOwnerRememberFile(CurrentResourceOwner, file);
    (*vfd(file)).resowner = CurrentResourceOwner;

    /* Backup mechanism for closing at end of xact. */
    (*vfd(file)).fdstate = ((*vfd(file)).fdstate as c_int | FD_CLOSE_AT_EOXACT) as c_ushort;
    have_xact_temporary_files = true;
}

/*
 *	Called when we get a shared invalidation message on some relation.
 */
/*
 * #ifdef NOT_USED
 * void
 * FileInvalidate(File file)
 * {
 *	Assert(FileIsValid(file));
 *	if (!FileIsNotOpen(file))
 *		LruDelete(file);
 * }
 * #endif
 */

/*
 * Open a file with PathNameOpenFilePerm() and pass default file mode for the
 * fileMode parameter.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PathNameOpenFile(fileName: *const c_char, fileFlags: c_int) -> File {
    PathNameOpenFilePerm(fileName, fileFlags, pg_file_create_mode as mode_t)
}

/*
 * open a file in an arbitrary directory
 *
 * NB: if the passed pathname is relative (which it usually is),
 * it will be interpreted relative to the process' working directory
 * (which should always be $PGDATA when this code is running).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PathNameOpenFilePerm(
    fileName: *const c_char,
    fileFlags: c_int,
    fileMode: mode_t,
) -> File {
    pg_func!(PathNameOpenFilePerm);
    let mut fileFlags: c_int = fileFlags;
    let fnamecopy: *mut c_char;
    let file: File;
    let vfdP: *mut Vfd;

    DO_DB!(elog!(
        LOG,
        "PathNameOpenFilePerm: %s %x %o",
        fileName,
        /* %x and %o take the bits of the int (mode_t promoted to int) */
        fileFlags as c_uint,
        fileMode as c_uint
    ));

    /*
     * We need a malloc'd copy of the file name; fail cleanly if no room.
     */
    fnamecopy = strdup(fileName);
    if fnamecopy.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
    }

    file = AllocateVfd();
    vfdP = vfd(file);

    /* Close excess kernel FDs. */
    ReleaseLruFiles();

    /*
     * Descriptors managed by VFDs are implicitly marked O_CLOEXEC.  The
     * client shouldn't be expected to know which kernel descriptors are
     * currently open, so it wouldn't make sense for them to be inherited by
     * executed subprograms.
     */
    fileFlags |= O_CLOEXEC;

    (*vfdP).fd = BasicOpenFilePerm(fileName, fileFlags, fileMode);

    if (*vfdP).fd < 0 {
        let save_errno: c_int = *errno();

        FreeVfd(file);
        free(fnamecopy as *mut c_void);
        *errno() = save_errno;
        return -1;
    }
    nfile += 1;
    DO_DB!(elog!(LOG, "PathNameOpenFile: success %d", (*vfdP).fd));

    (*vfdP).fileName = fnamecopy;
    /* Saved flags are adjusted to be OK for re-opening file */
    (*vfdP).fileFlags = fileFlags & !(O_CREAT | O_TRUNC | O_EXCL);
    (*vfdP).fileMode = fileMode;
    (*vfdP).fileSize = 0;
    (*vfdP).fdstate = 0x0;
    (*vfdP).resowner = null_mut();

    Insert(file);

    file
}

/*
 * Create directory 'directory'.  If necessary, create 'basedir', which must
 * be the directory above it.  This is designed for creating the top-level
 * temporary directory on demand before creating a directory underneath it.
 * Do nothing if the directory already exists.
 *
 * Directories created within the top-level temporary directory should begin
 * with PG_TEMP_FILE_PREFIX, so that they can be identified as temporary and
 * deleted at startup by RemovePgTempFiles().  Further subdirectories below
 * that do not need any particular prefix.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PathNameCreateTemporaryDir(
    basedir: *const c_char,
    directory: *const c_char,
) {
    pg_func!(PathNameCreateTemporaryDir);
    if MakePGDirectory(directory) < 0 {
        if *errno() == EEXIST {
            return;
        }

        /*
         * Failed.  Try to create basedir first in case it's missing. Tolerate
         * EEXIST to close a race against another process following the same
         * algorithm.
         */
        if MakePGDirectory(basedir) < 0 && *errno() != EEXIST {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("cannot create temporary directory \"%s\": %m", basedir)
            );
        }

        /* Try again. */
        if MakePGDirectory(directory) < 0 && *errno() != EEXIST {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("cannot create temporary subdirectory \"%s\": %m", directory)
            );
        }
    }
}

/*
 * Delete a directory and everything in it, if it exists.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PathNameDeleteTemporaryDir(dirname: *const c_char) {
    let mut statbuf: MaybeUninit<stat> = MaybeUninit::uninit();

    /* Silently ignore missing directory. */
    if stat(dirname, statbuf.as_mut_ptr()) != 0 && *errno() == ENOENT {
        return;
    }

    /*
     * Currently, walkdir doesn't offer a way for our passed in function to
     * maintain state.  Perhaps it should, so that we could tell the caller
     * whether this operation succeeded or failed.  Since this operation is
     * used in a cleanup path, we wouldn't actually behave differently: we'll
     * just log failures.
     */
    walkdir(dirname, unlink_if_exists_fname, false, LOG);
}

/*
 * Open a temporary file that will disappear when we close it.
 *
 * This routine takes care of generating an appropriate tempfile name.
 * There's no need to pass in fileFlags or fileMode either, since only
 * one setting makes any sense for a temp file.
 *
 * Unless interXact is true, the file is remembered by CurrentResourceOwner
 * to ensure it's closed and deleted when it's no longer needed, typically at
 * the end-of-transaction. In most cases, you don't want temporary files to
 * outlive the transaction that created them, so this should be false -- but
 * if you need "somewhat" temporary storage, this might be useful. In either
 * case, the file is removed when the File is explicitly closed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OpenTemporaryFile(interXact: bool) -> File {
    let mut file: File = 0;

    Assert!(temporary_files_allowed); /* check temp file access is up */

    /*
     * Make sure the current resource owner has space for this File before we
     * open it, if we'll be registering it below.
     */
    if !interXact {
        ResourceOwnerEnlarge(CurrentResourceOwner);
    }

    /*
     * If some temp tablespace(s) have been given to us, try to use the next
     * one.  If a given tablespace can't be found, we silently fall back to
     * the database's default tablespace.
     *
     * BUT: if the temp file is slated to outlive the current transaction,
     * force it into the database's default tablespace, so that it will not
     * pose a threat to possible tablespace drop attempts.
     */
    if numTempTableSpaces > 0 && !interXact {
        let tblspcOid: Oid = GetNextTempTableSpace();

        if OidIsValid(tblspcOid) {
            file = OpenTemporaryFileInTablespace(tblspcOid, false);
        }
    }

    /*
     * If not, or if tablespace is bad, create in database's default
     * tablespace.  MyDatabaseTableSpace should normally be set before we get
     * here, but just in case it isn't, fall back to pg_default tablespace.
     */
    if file <= 0 {
        file = OpenTemporaryFileInTablespace(
            if MyDatabaseTableSpace != 0 {
                MyDatabaseTableSpace
            } else {
                DEFAULTTABLESPACE_OID as Oid
            },
            true,
        );
    }

    /* Mark it for deletion at close and temporary file size limit */
    (*vfd(file)).fdstate =
        ((*vfd(file)).fdstate as c_int | (FD_DELETE_AT_CLOSE | FD_TEMP_FILE_LIMIT)) as c_ushort;

    /* Register it with the current resource owner */
    if !interXact {
        RegisterTemporaryFile(file);
    }

    file
}

/*
 * Return the path of the temp directory in a given tablespace.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TempTablespacePath(path: *mut c_char, tablespace: Oid) {
    /*
     * Identify the tempfile directory for this tablespace.
     *
     * If someone tries to specify pg_global, use pg_default instead.
     */
    if tablespace == InvalidOid
        || tablespace == DEFAULTTABLESPACE_OID as Oid
        || tablespace == GLOBALTABLESPACE_OID as Oid
    {
        snprintf!(
            path,
            MAXPGPATH as usize,
            "base/%s",
            PG_TEMP_FILES_DIR.as_ptr()
        );
    } else {
        /* All other tablespaces are accessed via symlinks */
        snprintf!(
            path,
            MAXPGPATH as usize,
            "%s/%u/%s/%s",
            PG_TBLSPC_DIR.as_ptr(),
            tablespace,
            TABLESPACE_VERSION_DIRECTORY.as_ptr(),
            PG_TEMP_FILES_DIR.as_ptr()
        );
    }
}

/*
 * Open a temporary file in a specific tablespace.
 * Subroutine for OpenTemporaryFile, which see for details.
 */
unsafe fn OpenTemporaryFileInTablespace(tblspcOid: Oid, rejectError: bool) -> File {
    pg_func!(OpenTemporaryFileInTablespace);
    /* uninitialized in the C */
    let mut tempdirpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut tempfilepath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut file: File;

    TempTablespacePath(tempdirpath.as_mut_ptr(), tblspcOid);

    /*
     * Generate a tempfile name that should be unique within the current
     * database instance.
     */
    let counter: c_long = tempFileCounter; /* tempFileCounter++ */
    tempFileCounter = tempFileCounter.wrapping_add(1);
    snprintf!(
        tempfilepath.as_mut_ptr(),
        size_of::<[c_char; MAXPGPATH as usize]>(),
        "%s/%s%d.%ld",
        tempdirpath.as_ptr(),
        PG_TEMP_FILE_PREFIX.as_ptr(),
        MyProcPid,
        counter
    );

    /*
     * Open the file.  Note: we don't use O_EXCL, in case there is an orphaned
     * temp file that can be reused.
     */
    file = PathNameOpenFile(
        tempfilepath.as_ptr(),
        O_RDWR | O_CREAT | O_TRUNC | PG_BINARY,
    );
    if file <= 0 {
        /*
         * We might need to create the tablespace's tempfile directory, if no
         * one has yet done so.
         *
         * Don't check for an error from MakePGDirectory; it could fail if
         * someone else just did the same thing.  If it doesn't work then
         * we'll bomb out on the second create attempt, instead.
         */
        let _ = MakePGDirectory(tempdirpath.as_ptr());

        file = PathNameOpenFile(
            tempfilepath.as_ptr(),
            O_RDWR | O_CREAT | O_TRUNC | PG_BINARY,
        );
        if file <= 0 && rejectError {
            elog!(
                ERROR,
                "could not create temporary file \"%s\": %m",
                tempfilepath.as_ptr()
            );
        }
    }

    file
}

/*
 * Create a new file.  The directory containing it must already exist.  Files
 * created this way are subject to temp_file_limit and are automatically
 * closed at end of transaction, but are not automatically deleted on close
 * because they are intended to be shared between cooperating backends.
 *
 * If the file is inside the top-level temporary directory, its name should
 * begin with PG_TEMP_FILE_PREFIX so that it can be identified as temporary
 * and deleted at startup by RemovePgTempFiles().  Alternatively, it can be
 * inside a directory created with PathNameCreateTemporaryDir(), in which case
 * the prefix isn't needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PathNameCreateTemporaryFile(
    path: *const c_char,
    error_on_failure: bool,
) -> File {
    pg_func!(PathNameCreateTemporaryFile);
    let file: File;

    Assert!(temporary_files_allowed); /* check temp file access is up */

    ResourceOwnerEnlarge(CurrentResourceOwner);

    /*
     * Open the file.  Note: we don't use O_EXCL, in case there is an orphaned
     * temp file that can be reused.
     */
    file = PathNameOpenFile(path, O_RDWR | O_CREAT | O_TRUNC | PG_BINARY);
    if file <= 0 {
        if error_on_failure {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not create temporary file \"%s\": %m", path)
            );
        } else {
            return file;
        }
    }

    /* Mark it for temp_file_limit accounting. */
    (*vfd(file)).fdstate = ((*vfd(file)).fdstate as c_int | FD_TEMP_FILE_LIMIT) as c_ushort;

    /* Register it for automatic close. */
    RegisterTemporaryFile(file);

    file
}

/*
 * Open a file that was created with PathNameCreateTemporaryFile, possibly in
 * another backend.  Files opened this way don't count against the
 * temp_file_limit of the caller, are automatically closed at the end of the
 * transaction but are not deleted on close.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PathNameOpenTemporaryFile(path: *const c_char, mode: c_int) -> File {
    pg_func!(PathNameOpenTemporaryFile);
    let file: File;

    Assert!(temporary_files_allowed); /* check temp file access is up */

    ResourceOwnerEnlarge(CurrentResourceOwner);

    file = PathNameOpenFile(path, mode | PG_BINARY);

    /* If no such file, then we don't raise an error. */
    if file <= 0 && *errno() != ENOENT {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open temporary file \"%s\": %m", path)
        );
    }

    if file > 0 {
        /* Register it for automatic close. */
        RegisterTemporaryFile(file);
    }

    file
}

/*
 * Delete a file by pathname.  Return true if the file existed, false if
 * didn't.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PathNameDeleteTemporaryFile(
    path: *const c_char,
    error_on_failure: bool,
) -> bool {
    pg_func!(PathNameDeleteTemporaryFile);
    let mut filestats: MaybeUninit<stat> = MaybeUninit::uninit();
    let stat_errno: c_int;

    /* Get the final size for pgstat reporting. */
    if stat(path, filestats.as_mut_ptr()) != 0 {
        stat_errno = *errno();
    } else {
        stat_errno = 0;
    }

    /*
     * Unlike FileClose's automatic file deletion code, we tolerate
     * non-existence to support BufFileDeleteFileSet which doesn't know how
     * many segments it has to delete until it runs out.
     */
    if stat_errno == ENOENT {
        return false;
    }

    if unlink(path) < 0 {
        if *errno() != ENOENT {
            ereport!(
                if error_on_failure { ERROR } else { LOG },
                errcode_for_file_access(),
                errmsg!("could not unlink temporary file \"%s\": %m", path)
            );
        }
        return false;
    }

    if stat_errno == 0 {
        ReportTemporaryFileUsage(path, (*filestats.as_ptr()).st_size);
    } else {
        *errno() = stat_errno;
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!("could not stat file \"%s\": %m", path)
        );
    }

    true
}

/*
 * close a file when done with it
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileClose(file: File) {
    pg_func!(FileClose);
    let vfdP: *mut Vfd;

    Assert!(FileIsValid(file));

    DO_DB!(elog!(
        LOG,
        "FileClose: %d (%s)",
        file,
        (*vfd(file)).fileName
    ));

    vfdP = vfd(file);

    if !FileIsNotOpen(file) {
        pgaio_closing_fd((*vfdP).fd);

        /* close the file */
        if close((*vfdP).fd) != 0 {
            /*
             * We may need to panic on failure to close non-temporary files;
             * see LruDelete.
             */
            elog!(
                if ((*vfdP).fdstate as c_int & FD_TEMP_FILE_LIMIT) != 0 {
                    LOG
                } else {
                    data_sync_elevel(LOG)
                },
                "could not close file \"%s\": %m",
                (*vfdP).fileName
            );
        }

        nfile -= 1;
        (*vfdP).fd = VFD_CLOSED;

        /* remove the file from the lru ring */
        Delete(file);
    }

    if ((*vfdP).fdstate as c_int & FD_TEMP_FILE_LIMIT) != 0 {
        /* Subtract its size from current usage (do first in case of error) */
        temporary_files_size = temporary_files_size.wrapping_sub((*vfdP).fileSize as uint64);
        (*vfdP).fileSize = 0;
    }

    /*
     * Delete the file if it was temporary, and make a log entry if wanted
     */
    if ((*vfdP).fdstate as c_int & FD_DELETE_AT_CLOSE) != 0 {
        let mut filestats: MaybeUninit<stat> = MaybeUninit::uninit();
        let stat_errno: c_int;

        /*
         * If we get an error, as could happen within the ereport/elog calls,
         * we'll come right back here during transaction abort.  Reset the
         * flag to ensure that we can't get into an infinite loop.  This code
         * is arranged to ensure that the worst-case consequence is failing to
         * emit log message(s), not failing to attempt the unlink.
         */
        (*vfdP).fdstate = ((*vfdP).fdstate as c_int & !FD_DELETE_AT_CLOSE) as c_ushort;

        /* first try the stat() */
        if stat((*vfdP).fileName, filestats.as_mut_ptr()) != 0 {
            stat_errno = *errno();
        } else {
            stat_errno = 0;
        }

        /* in any case do the unlink */
        if unlink((*vfdP).fileName) != 0 {
            ereport!(
                LOG,
                errcode_for_file_access(),
                errmsg!("could not delete file \"%s\": %m", (*vfdP).fileName)
            );
        }

        /* and last report the stat results */
        if stat_errno == 0 {
            ReportTemporaryFileUsage((*vfdP).fileName, (*filestats.as_ptr()).st_size);
        } else {
            *errno() = stat_errno;
            ereport!(
                LOG,
                errcode_for_file_access(),
                errmsg!("could not stat file \"%s\": %m", (*vfdP).fileName)
            );
        }
    }

    /* Unregister it from the resource owner */
    if !(*vfdP).resowner.is_null() {
        ResourceOwnerForgetFile((*vfdP).resowner, file);
    }

    /*
     * Return the Vfd slot to the free list
     */
    FreeVfd(file);
}

/*
 * FilePrefetch - initiate asynchronous read of a given range of the file.
 *
 * Returns 0 on success, otherwise an errno error code (like posix_fadvise()).
 *
 * posix_fadvise() is the simplest standardized interface that accomplishes
 * this.
 */
#[cfg_attr(
    not(any(all(USE_POSIX_FADVISE, POSIX_FADV_WILLNEED), __darwin__)),
    allow(unused_variables)
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FilePrefetch(
    file: File,
    offset: pgoff_t,
    amount: pgoff_t,
    wait_event_info: uint32,
) -> c_int {
    pg_func!(FilePrefetch);
    Assert!(FileIsValid(file));

    DO_DB!(elog!(
        LOG,
        "FilePrefetch: %d (%s) %lld %lld",
        file,
        (*vfd(file)).fileName,
        offset as int64,
        amount as int64
    ));

    /* #if defined(USE_POSIX_FADVISE) && defined(POSIX_FADV_WILLNEED) */
    #[cfg(all(USE_POSIX_FADVISE, POSIX_FADV_WILLNEED))]
    {
        let mut returnCode: c_int;

        returnCode = FileAccess(file);
        if returnCode < 0 {
            return *errno();
        }

        /* retry: */
        loop {
            pgstat_report_wait_start(wait_event_info);
            returnCode = posix_fadvise(
                (*vfd(file)).fd,
                offset as _,
                amount as _,
                POSIX_FADV_WILLNEED,
            );
            pgstat_report_wait_end();

            if returnCode == EINTR {
                continue; /* goto retry */
            }

            return returnCode;
        }
    };
    /* #elif defined(__darwin__) */
    #[cfg(all(not(all(USE_POSIX_FADVISE, POSIX_FADV_WILLNEED)), __darwin__))]
    {
        #[repr(C)]
        struct radvisory {
            ra_offset: off_t, /* offset into the file */
            ra_count: c_int,  /* size of the read     */
        }
        let mut ra: MaybeUninit<radvisory> = MaybeUninit::uninit();
        let mut returnCode: c_int;

        returnCode = FileAccess(file);
        if returnCode < 0 {
            return *errno();
        }

        (*ra.as_mut_ptr()).ra_offset = offset;
        (*ra.as_mut_ptr()).ra_count = amount as c_int;
        pgstat_report_wait_start(wait_event_info);
        returnCode = fcntl((*vfd(file)).fd, F_RDADVISE, ra.as_mut_ptr());
        pgstat_report_wait_end();
        if returnCode != -1 {
            return 0;
        } else {
            return *errno();
        }
    };
    /* #else */
    #[cfg(not(any(all(USE_POSIX_FADVISE, POSIX_FADV_WILLNEED), __darwin__)))]
    {
        return 0;
    };
    /* #endif */
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileWriteback(
    file: File,
    offset: pgoff_t,
    nbytes: pgoff_t,
    wait_event_info: uint32,
) {
    pg_func!(FileWriteback);
    let returnCode: c_int;

    Assert!(FileIsValid(file));

    DO_DB!(elog!(
        LOG,
        "FileWriteback: %d (%s) %lld %lld",
        file,
        (*vfd(file)).fileName,
        offset as int64,
        nbytes as int64
    ));

    if nbytes <= 0 {
        return;
    }

    /*
     * int & PG_O_DIRECT: an unsigned int on macOS, where PG_O_DIRECT is
     * 0x80000000, an int elsewhere; only whether it is zero matters.
     */
    #[allow(clippy::unnecessary_cast)]
    if ((*vfd(file)).fileFlags as c_uint & PG_O_DIRECT as c_uint) != 0 {
        return;
    }

    returnCode = FileAccess(file);
    if returnCode < 0 {
        return;
    }

    pgstat_report_wait_start(wait_event_info);
    pg_flush_data((*vfd(file)).fd, offset, nbytes);
    pgstat_report_wait_end();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileReadV(
    file: File,
    iov: *const iovec,
    iovcnt: c_int,
    offset: pgoff_t,
    wait_event_info: uint32,
) -> isize {
    pg_func!(FileReadV);
    let mut returnCode: isize;
    let vfdP: *mut Vfd;

    Assert!(FileIsValid(file));

    DO_DB!(elog!(
        LOG,
        "FileReadV: %d (%s) %lld %d",
        file,
        (*vfd(file)).fileName,
        offset as int64,
        iovcnt
    ));

    returnCode = FileAccess(file) as isize;
    if returnCode < 0 {
        return returnCode;
    }

    vfdP = vfd(file);

    /* retry: */
    loop {
        pgstat_report_wait_start(wait_event_info);
        returnCode = pg_preadv((*vfdP).fd, iov, iovcnt, offset);
        pgstat_report_wait_end();

        if returnCode < 0 {
            /*
             * Windows may run out of kernel buffers and return "Insufficient
             * system resources" error.  Wait a bit and retry to solve it.
             *
             * It is rumored that EINTR is also possible on some Unix filesystems,
             * in which case immediate retry is indicated.
             */
            /* #ifdef WIN32 */
            #[cfg(windows)]
            {
                let error: DWORD = GetLastError();

                match error {
                    ERROR_NO_SYSTEM_RESOURCES => {
                        pg_usleep(1000);
                        *errno() = EINTR;
                    }
                    _ => {
                        _dosmaperr(error);
                    }
                }
            }
            /* #endif */
            /* OK to retry if interrupted */
            if *errno() == EINTR {
                continue; /* goto retry */
            }
        }

        return returnCode;
    }
}

#[allow(unused_variables)] /* wait_event_info, as in the C */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileStartReadV(
    ioh: *mut PgAioHandle,
    file: File,
    iovcnt: c_int,
    offset: pgoff_t,
    wait_event_info: uint32,
) -> c_int {
    pg_func!(FileStartReadV);
    let returnCode: c_int;
    let vfdP: *mut Vfd;

    Assert!(FileIsValid(file));

    DO_DB!(elog!(
        LOG,
        "FileStartReadV: %d (%s) %lld %d",
        file,
        (*vfd(file)).fileName,
        offset as int64,
        iovcnt
    ));

    returnCode = FileAccess(file);
    if returnCode < 0 {
        return returnCode;
    }

    vfdP = vfd(file);

    pgaio_io_start_readv(ioh, (*vfdP).fd, iovcnt, offset as uint64);

    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileWriteV(
    file: File,
    iov: *const iovec,
    iovcnt: c_int,
    offset: pgoff_t,
    wait_event_info: uint32,
) -> isize {
    pg_func!(FileWriteV);
    let mut returnCode: isize;
    let vfdP: *mut Vfd;

    Assert!(FileIsValid(file));

    DO_DB!(elog!(
        LOG,
        "FileWriteV: %d (%s) %lld %d",
        file,
        (*vfd(file)).fileName,
        offset as int64,
        iovcnt
    ));

    returnCode = FileAccess(file) as isize;
    if returnCode < 0 {
        return returnCode;
    }

    vfdP = vfd(file);

    /*
     * If enforcing temp_file_limit and it's a temp file, check to see if the
     * write would overrun temp_file_limit, and throw error if so.  Note: it's
     * really a modularity violation to throw error here; we should set errno
     * and return -1.  However, there's no way to report a suitable error
     * message if we do that.  All current callers would just throw error
     * immediately anyway, so this is safe at present.
     */
    if temp_file_limit >= 0 && ((*vfdP).fdstate as c_int & FD_TEMP_FILE_LIMIT) != 0 {
        let mut past_write: pgoff_t = offset;

        let mut i: c_int = 0;
        while i < iovcnt {
            /*
             * pgoff_t += size_t: computed in unsigned 64 bits and converted
             * back, which is a wrapping addition of the same bits.
             */
            past_write = past_write.wrapping_add((*iov.add(i as usize)).iov_len as pgoff_t);
            i += 1;
        }

        if past_write > (*vfdP).fileSize {
            let mut newTotal: uint64 = temporary_files_size;

            newTotal = newTotal.wrapping_add(past_write.wrapping_sub((*vfdP).fileSize) as uint64);
            if newTotal > (temp_file_limit as uint64).wrapping_mul(1024 as uint64) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CONFIGURATION_LIMIT_EXCEEDED),
                    errmsg!(
                        "temporary file size exceeds \"temp_file_limit\" (%dkB)",
                        temp_file_limit
                    )
                );
            }
        }
    }

    /* retry: */
    loop {
        pgstat_report_wait_start(wait_event_info);
        returnCode = pg_pwritev((*vfdP).fd, iov, iovcnt, offset);
        pgstat_report_wait_end();

        if returnCode >= 0 {
            /*
             * Some callers expect short writes to set errno, and traditionally we
             * have assumed that they imply disk space shortage.  We don't want to
             * waste CPU cycles adding up the total size here, so we'll just set
             * it for all successful writes in case such a caller determines that
             * the write was short and ereports "%m".
             */
            *errno() = ENOSPC;

            /*
             * Maintain fileSize and temporary_files_size if it's a temp file.
             */
            if ((*vfdP).fdstate as c_int & FD_TEMP_FILE_LIMIT) != 0 {
                let past_write: pgoff_t = offset.wrapping_add(returnCode as pgoff_t);

                if past_write > (*vfdP).fileSize {
                    temporary_files_size = temporary_files_size
                        .wrapping_add(past_write.wrapping_sub((*vfdP).fileSize) as uint64);
                    (*vfdP).fileSize = past_write;
                }
            }
        } else {
            /*
             * See comments in FileReadV()
             */
            /* #ifdef WIN32 */
            #[cfg(windows)]
            {
                let error: DWORD = GetLastError();

                match error {
                    ERROR_NO_SYSTEM_RESOURCES => {
                        pg_usleep(1000);
                        *errno() = EINTR;
                    }
                    _ => {
                        _dosmaperr(error);
                    }
                }
            }
            /* #endif */
            /* OK to retry if interrupted */
            if *errno() == EINTR {
                continue; /* goto retry */
            }
        }

        return returnCode;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileSync(file: File, wait_event_info: uint32) -> c_int {
    pg_func!(FileSync);
    let mut returnCode: c_int;

    Assert!(FileIsValid(file));

    DO_DB!(elog!(LOG, "FileSync: %d (%s)", file, (*vfd(file)).fileName));

    returnCode = FileAccess(file);
    if returnCode < 0 {
        return returnCode;
    }

    pgstat_report_wait_start(wait_event_info);
    returnCode = pg_fsync((*vfd(file)).fd);
    pgstat_report_wait_end();

    returnCode
}

/*
 * Zero a region of the file.
 *
 * Returns 0 on success, -1 otherwise. In the latter case errno is set to the
 * appropriate error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileZero(
    file: File,
    offset: pgoff_t,
    amount: pgoff_t,
    wait_event_info: uint32,
) -> c_int {
    pg_func!(FileZero);
    let returnCode: c_int;
    let written: isize;

    Assert!(FileIsValid(file));

    DO_DB!(elog!(
        LOG,
        "FileZero: %d (%s) %lld %lld",
        file,
        (*vfd(file)).fileName,
        offset as int64,
        amount as int64
    ));

    returnCode = FileAccess(file);
    if returnCode < 0 {
        return returnCode;
    }

    pgstat_report_wait_start(wait_event_info);
    written = pg_pwrite_zeros((*vfd(file)).fd, amount as usize, offset);
    pgstat_report_wait_end();

    if written < 0 {
        return -1;
    } else if written as pgoff_t != amount {
        /* if errno is unset, assume problem is no disk space */
        if *errno() == 0 {
            *errno() = ENOSPC;
        }
        return -1;
    }

    0
}

/*
 * Try to reserve file space with posix_fallocate(). If posix_fallocate() is
 * not implemented on the operating system or fails with EINVAL / EOPNOTSUPP,
 * use FileZero() instead.
 *
 * Note that at least glibc() implements posix_fallocate() in userspace if not
 * implemented by the filesystem. That's not the case for all environments
 * though.
 *
 * Returns 0 on success, -1 otherwise. In the latter case errno is set to the
 * appropriate error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileFallocate(
    file: File,
    offset: pgoff_t,
    amount: pgoff_t,
    wait_event_info: uint32,
) -> c_int {
    /* #ifdef HAVE_POSIX_FALLOCATE */
    #[cfg(HAVE_POSIX_FALLOCATE)]
    {
        pg_func!(FileFallocate);
        let mut returnCode: c_int;

        Assert!(FileIsValid(file));

        DO_DB!(elog!(
            LOG,
            "FileFallocate: %d (%s) %lld %lld",
            file,
            (*vfd(file)).fileName,
            offset as int64,
            amount as int64
        ));

        returnCode = FileAccess(file);
        if returnCode < 0 {
            return -1;
        }

        /* retry: */
        loop {
            pgstat_report_wait_start(wait_event_info);
            returnCode = posix_fallocate((*vfd(file)).fd, offset as _, amount as _);
            pgstat_report_wait_end();

            if returnCode == 0 {
                return 0;
            } else if returnCode == EINTR {
                continue; /* goto retry */
            }
            break;
        }

        /* for compatibility with %m printing etc */
        *errno() = returnCode;

        /*
         * Return in cases of a "real" failure, if fallocate is not supported,
         * fall through to the FileZero() backed implementation.
         */
        if returnCode != EINVAL && returnCode != EOPNOTSUPP {
            return -1;
        }
    }
    /* #endif */

    FileZero(file, offset, amount, wait_event_info)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileSize(file: File) -> pgoff_t {
    pg_func!(FileSize);
    Assert!(FileIsValid(file));

    DO_DB!(elog!(LOG, "FileSize %d (%s)", file, (*vfd(file)).fileName));

    if FileIsNotOpen(file) {
        if FileAccess(file) < 0 {
            return -1; /* (pgoff_t) -1 */
        }
    }

    lseek((*vfd(file)).fd, 0, SEEK_END)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileTruncate(
    file: File,
    offset: pgoff_t,
    wait_event_info: uint32,
) -> c_int {
    pg_func!(FileTruncate);
    let mut returnCode: c_int;

    Assert!(FileIsValid(file));

    DO_DB!(elog!(
        LOG,
        "FileTruncate %d (%s)",
        file,
        (*vfd(file)).fileName
    ));

    returnCode = FileAccess(file);
    if returnCode < 0 {
        return returnCode;
    }

    pgstat_report_wait_start(wait_event_info);
    returnCode = pg_ftruncate((*vfd(file)).fd, offset);
    pgstat_report_wait_end();

    if returnCode == 0 && (*vfd(file)).fileSize > offset {
        /* adjust our state for truncation of a temp file */
        Assert!(((*vfd(file)).fdstate as c_int & FD_TEMP_FILE_LIMIT) != 0);
        temporary_files_size =
            temporary_files_size.wrapping_sub((*vfd(file)).fileSize.wrapping_sub(offset) as uint64);
        (*vfd(file)).fileSize = offset;
    }

    returnCode
}

/*
 * Return the pathname associated with an open file.
 *
 * The returned string points to an internal buffer, which is valid until
 * the file is closed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FilePathName(file: File) -> *mut c_char {
    Assert!(FileIsValid(file));

    (*vfd(file)).fileName
}

/*
 * Return the raw file descriptor of an opened file.
 *
 * The returned file descriptor will be valid until the file is closed, but
 * there are a lot of things that can make that happen.  So the caller should
 * be careful not to do much of anything else before it finishes using the
 * returned file descriptor.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileGetRawDesc(file: File) -> c_int {
    let returnCode: c_int;

    returnCode = FileAccess(file);
    if returnCode < 0 {
        return returnCode;
    }

    Assert!(FileIsValid(file));
    (*vfd(file)).fd
}

/*
 * FileGetRawFlags - returns the file flags on open(2)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileGetRawFlags(file: File) -> c_int {
    Assert!(FileIsValid(file));
    (*vfd(file)).fileFlags
}

/*
 * FileGetRawMode - returns the mode bitmask passed to open(2)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileGetRawMode(file: File) -> mode_t {
    Assert!(FileIsValid(file));
    (*vfd(file)).fileMode
}

/*
 * Make room for another allocatedDescs[] array entry if needed and possible.
 * Returns true if an array element is available.
 */
unsafe fn reserveAllocatedDesc() -> bool {
    pg_func!(reserveAllocatedDesc);
    let newDescs: *mut AllocateDesc;
    let newMax: c_int;

    /* Quick out if array already has a free slot. */
    if numAllocatedDescs < maxAllocatedDescs {
        return true;
    }

    /*
     * If the array hasn't yet been created in the current process, initialize
     * it with FD_MINFREE / 3 elements.  In many scenarios this is as many as
     * we will ever need, anyway.  We don't want to look at max_safe_fds
     * immediately because set_max_safe_fds() may not have run yet.
     */
    if allocatedDescs.is_null() {
        newMax = FD_MINFREE / 3;
        newDescs = malloc((newMax as Size).wrapping_mul(size_of::<AllocateDesc>()) as _)
            as *mut AllocateDesc;
        /* Out of memory already?  Treat as fatal error. */
        if newDescs.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of memory")
            );
        }
        allocatedDescs = newDescs;
        maxAllocatedDescs = newMax;
        return true;
    }

    /*
     * Consider enlarging the array beyond the initial allocation used above.
     * By the time this happens, max_safe_fds should be known accurately.
     *
     * We mustn't let allocated descriptors hog all the available FDs, and in
     * practice we'd better leave a reasonable number of FDs for VFD use.  So
     * set the maximum to max_safe_fds / 3.  (This should certainly be at
     * least as large as the initial size, FD_MINFREE / 3, so we aren't
     * tightening the restriction here.)  Recall that "external" FDs are
     * allowed to consume another third of max_safe_fds.
     */
    newMax = max_safe_fds / 3;
    if newMax > maxAllocatedDescs {
        newDescs = realloc(
            allocatedDescs as *mut c_void,
            (newMax as Size).wrapping_mul(size_of::<AllocateDesc>()) as _,
        ) as *mut AllocateDesc;
        /* Treat out-of-memory as a non-fatal error. */
        if newDescs.is_null() {
            return false;
        }
        allocatedDescs = newDescs;
        maxAllocatedDescs = newMax;
        return true;
    }

    /* Can't enlarge allocatedDescs[] any more. */
    false
}

/*
 * Routines that want to use stdio (ie, FILE*) should use AllocateFile
 * rather than plain fopen().  This lets fd.c deal with freeing FDs if
 * necessary to open the file.  When done, call FreeFile rather than fclose.
 *
 * Note that files that will be open for any significant length of time
 * should NOT be handled this way, since they cannot share kernel file
 * descriptors with other files; there is grave risk of running out of FDs
 * if anyone locks down too many FDs.  Most callers of this routine are
 * simply reading a config file that they will read and close immediately.
 *
 * fd.c will automatically close all files opened with AllocateFile at
 * transaction commit or abort; this prevents FD leakage if a routine
 * that calls AllocateFile is terminated prematurely by ereport(ERROR).
 *
 * Ideally this should be the *only* direct call of fopen() in the backend.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AllocateFile(name: *const c_char, mode: *const c_char) -> *mut FILE {
    pg_func!(AllocateFile);
    let mut file: *mut FILE;

    DO_DB!(elog!(
        LOG,
        "AllocateFile: Allocated %d (%s)",
        numAllocatedDescs,
        name
    ));

    /* Can we allocate another non-virtual FD? */
    if !reserveAllocatedDesc() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_RESOURCES),
            errmsg!(
                "exceeded maxAllocatedDescs (%d) while trying to open file \"%s\"",
                maxAllocatedDescs,
                name
            )
        );
    }

    /* Close excess kernel FDs. */
    ReleaseLruFiles();

    /* TryAgain: */
    loop {
        file = fopen(name, mode);
        if !file.is_null() {
            let desc: *mut AllocateDesc = allocatedDescs.add(numAllocatedDescs as usize);

            (*desc).kind = AllocateDescFile;
            (*desc).desc.file = file;
            (*desc).create_subid = GetCurrentSubTransactionId();
            numAllocatedDescs += 1;
            return (*desc).desc.file;
        }

        if *errno() == EMFILE || *errno() == ENFILE {
            let save_errno: c_int = *errno();

            ereport!(
                LOG,
                errcode(ERRCODE_INSUFFICIENT_RESOURCES),
                errmsg!("out of file descriptors: %m; release and retry")
            );
            *errno() = 0;
            if ReleaseLruFile() {
                continue; /* goto TryAgain */
            }
            *errno() = save_errno;
        }

        return null_mut();
    }
}

/*
 * Open a file with OpenTransientFilePerm() and pass default file mode for
 * the fileMode parameter.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OpenTransientFile(fileName: *const c_char, fileFlags: c_int) -> c_int {
    OpenTransientFilePerm(fileName, fileFlags, pg_file_create_mode as mode_t)
}

/*
 * Like AllocateFile, but returns an unbuffered fd like open(2)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OpenTransientFilePerm(
    fileName: *const c_char,
    fileFlags: c_int,
    fileMode: mode_t,
) -> c_int {
    pg_func!(OpenTransientFilePerm);
    let fd: c_int;

    DO_DB!(elog!(
        LOG,
        "OpenTransientFile: Allocated %d (%s)",
        numAllocatedDescs,
        fileName
    ));

    /* Can we allocate another non-virtual FD? */
    if !reserveAllocatedDesc() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_RESOURCES),
            errmsg!(
                "exceeded maxAllocatedDescs (%d) while trying to open file \"%s\"",
                maxAllocatedDescs,
                fileName
            )
        );
    }

    /* Close excess kernel FDs. */
    ReleaseLruFiles();

    fd = BasicOpenFilePerm(fileName, fileFlags, fileMode);

    if fd >= 0 {
        let desc: *mut AllocateDesc = allocatedDescs.add(numAllocatedDescs as usize);

        (*desc).kind = AllocateDescRawFD;
        (*desc).desc.fd = fd;
        (*desc).create_subid = GetCurrentSubTransactionId();
        numAllocatedDescs += 1;

        return fd;
    }

    -1 /* failure */
}

/*
 * Routines that want to initiate a pipe stream should use OpenPipeStream
 * rather than plain popen().  This lets fd.c deal with freeing FDs if
 * necessary.  When done, call ClosePipeStream rather than pclose.
 *
 * This function also ensures that the popen'd program is run with default
 * SIGPIPE processing, rather than the SIG_IGN setting the backend normally
 * uses.  This ensures desirable response to, eg, closing a read pipe early.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OpenPipeStream(command: *const c_char, mode: *const c_char) -> *mut FILE {
    pg_func!(OpenPipeStream);
    let mut file: *mut FILE;
    let mut save_errno: c_int;

    DO_DB!(elog!(
        LOG,
        "OpenPipeStream: Allocated %d (%s)",
        numAllocatedDescs,
        command
    ));

    /* Can we allocate another non-virtual FD? */
    if !reserveAllocatedDesc() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_RESOURCES),
            errmsg!(
                "exceeded maxAllocatedDescs (%d) while trying to execute command \"%s\"",
                maxAllocatedDescs,
                command
            )
        );
    }

    /* Close excess kernel FDs. */
    ReleaseLruFiles();

    /* TryAgain: */
    loop {
        fflush(null_mut());
        pqsignal(SIGPIPE, PG_SIG_DFL());
        *errno() = 0;
        file = popen(command, mode);
        save_errno = *errno();
        pqsignal(SIGPIPE, PG_SIG_IGN());
        *errno() = save_errno;
        if !file.is_null() {
            let desc: *mut AllocateDesc = allocatedDescs.add(numAllocatedDescs as usize);

            (*desc).kind = AllocateDescPipe;
            (*desc).desc.file = file;
            (*desc).create_subid = GetCurrentSubTransactionId();
            numAllocatedDescs += 1;
            return (*desc).desc.file;
        }

        if *errno() == EMFILE || *errno() == ENFILE {
            ereport!(
                LOG,
                errcode(ERRCODE_INSUFFICIENT_RESOURCES),
                errmsg!("out of file descriptors: %m; release and retry")
            );
            if ReleaseLruFile() {
                continue; /* goto TryAgain */
            }
            *errno() = save_errno;
        }

        return null_mut();
    }
}

/*
 * Free an AllocateDesc of any type.
 *
 * The argument *must* point into the allocatedDescs[] array.
 */
unsafe fn FreeDesc(desc: *mut AllocateDesc) -> c_int {
    pg_func!(FreeDesc);
    let result: c_int;

    /* Close the underlying object */
    match (*desc).kind {
        AllocateDescFile => {
            result = fclose((*desc).desc.file);
        }
        AllocateDescPipe => {
            result = pclose((*desc).desc.file);
        }
        AllocateDescDir => {
            result = closedir((*desc).desc.dir);
        }
        AllocateDescRawFD => {
            pgaio_closing_fd((*desc).desc.fd);
            result = close((*desc).desc.fd);
        }
        _ => {
            elog!(ERROR, "AllocateDesc kind not recognized");
            /* result = 0;			keep compiler quiet */
        }
    }

    /* Compact storage in the allocatedDescs array */
    numAllocatedDescs -= 1;
    *desc = *allocatedDescs.add(numAllocatedDescs as usize);

    result
}

/*
 * Close a file returned by AllocateFile.
 *
 * Note we do not check fclose's return value --- it is up to the caller
 * to handle close errors.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FreeFile(file: *mut FILE) -> c_int {
    pg_func!(FreeFile);
    let mut i: c_int;

    DO_DB!(elog!(LOG, "FreeFile: Allocated %d", numAllocatedDescs));

    /* Remove file from list of allocated files, if it's present */
    i = numAllocatedDescs;
    loop {
        i -= 1;
        if i < 0 {
            break;
        }
        let desc: *mut AllocateDesc = allocatedDescs.add(i as usize);

        if (*desc).kind == AllocateDescFile && (*desc).desc.file == file {
            return FreeDesc(desc);
        }
    }

    /* Only get here if someone passes us a file not in allocatedDescs */
    elog!(
        WARNING,
        "file passed to FreeFile was not obtained from AllocateFile"
    );

    fclose(file)
}

/*
 * Close a file returned by OpenTransientFile.
 *
 * Note we do not check close's return value --- it is up to the caller
 * to handle close errors.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CloseTransientFile(fd: c_int) -> c_int {
    pg_func!(CloseTransientFile);
    let mut i: c_int;

    DO_DB!(elog!(
        LOG,
        "CloseTransientFile: Allocated %d",
        numAllocatedDescs
    ));

    /* Remove fd from list of allocated files, if it's present */
    i = numAllocatedDescs;
    loop {
        i -= 1;
        if i < 0 {
            break;
        }
        let desc: *mut AllocateDesc = allocatedDescs.add(i as usize);

        if (*desc).kind == AllocateDescRawFD && (*desc).desc.fd == fd {
            return FreeDesc(desc);
        }
    }

    /* Only get here if someone passes us a file not in allocatedDescs */
    elog!(
        WARNING,
        "fd passed to CloseTransientFile was not obtained from OpenTransientFile"
    );

    pgaio_closing_fd(fd);

    close(fd)
}

/*
 * Routines that want to use <dirent.h> (ie, DIR*) should use AllocateDir
 * rather than plain opendir().  This lets fd.c deal with freeing FDs if
 * necessary to open the directory, and with closing it after an elog.
 * When done, call FreeDir rather than closedir.
 *
 * Returns NULL, with errno set, on failure.  Note that failure detection
 * is commonly left to the following call of ReadDir or ReadDirExtended;
 * see the comments for ReadDir.
 *
 * Ideally this should be the *only* direct call of opendir() in the backend.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AllocateDir(dirname: *const c_char) -> *mut DIR {
    pg_func!(AllocateDir);
    let mut dir: *mut DIR;

    DO_DB!(elog!(
        LOG,
        "AllocateDir: Allocated %d (%s)",
        numAllocatedDescs,
        dirname
    ));

    /* Can we allocate another non-virtual FD? */
    if !reserveAllocatedDesc() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_RESOURCES),
            errmsg!(
                "exceeded maxAllocatedDescs (%d) while trying to open directory \"%s\"",
                maxAllocatedDescs,
                dirname
            )
        );
    }

    /* Close excess kernel FDs. */
    ReleaseLruFiles();

    /* TryAgain: */
    loop {
        dir = opendir(dirname);
        if !dir.is_null() {
            let desc: *mut AllocateDesc = allocatedDescs.add(numAllocatedDescs as usize);

            (*desc).kind = AllocateDescDir;
            (*desc).desc.dir = dir;
            (*desc).create_subid = GetCurrentSubTransactionId();
            numAllocatedDescs += 1;
            return (*desc).desc.dir;
        }

        if *errno() == EMFILE || *errno() == ENFILE {
            let save_errno: c_int = *errno();

            ereport!(
                LOG,
                errcode(ERRCODE_INSUFFICIENT_RESOURCES),
                errmsg!("out of file descriptors: %m; release and retry")
            );
            *errno() = 0;
            if ReleaseLruFile() {
                continue; /* goto TryAgain */
            }
            *errno() = save_errno;
        }

        return null_mut();
    }
}

/*
 * Read a directory opened with AllocateDir, ereport'ing any error.
 *
 * This is easier to use than raw readdir() since it takes care of some
 * otherwise rather tedious and error-prone manipulation of errno.  Also,
 * if you are happy with a generic error message for AllocateDir failure,
 * you can just do
 *
 *		dir = AllocateDir(path);
 *		while ((dirent = ReadDir(dir, path)) != NULL)
 *			process dirent;
 *		FreeDir(dir);
 *
 * since a NULL dir parameter is taken as indicating AllocateDir failed.
 * (Make sure errno isn't changed between AllocateDir and ReadDir if you
 * use this shortcut.)
 *
 * The pathname passed to AllocateDir must be passed to this routine too,
 * but it is only used for error reporting.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReadDir(dir: *mut DIR, dirname: *const c_char) -> *mut dirent {
    ReadDirExtended(dir, dirname, ERROR)
}

/*
 * Alternate version of ReadDir that allows caller to specify the elevel
 * for any error report (whether it's reporting an initial failure of
 * AllocateDir or a subsequent directory read failure).
 *
 * If elevel < ERROR, returns NULL after any error.  With the normal coding
 * pattern, this will result in falling out of the loop immediately as
 * though the directory contained no (more) entries.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReadDirExtended(
    dir: *mut DIR,
    dirname: *const c_char,
    elevel: c_int,
) -> *mut dirent {
    pg_func!(ReadDirExtended);
    let dent: *mut dirent;

    /* Give a generic message for AllocateDir failure, if caller didn't */
    if dir.is_null() {
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!("could not open directory \"%s\": %m", dirname)
        );
        return null_mut();
    }

    *errno() = 0;
    dent = readdir(dir);
    if !dent.is_null() {
        return dent;
    }

    if *errno() != 0 {
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!("could not read directory \"%s\": %m", dirname)
        );
    }
    null_mut()
}

/*
 * Close a directory opened with AllocateDir.
 *
 * Returns closedir's return value (with errno set if it's not 0).
 * Note we do not check the return value --- it is up to the caller
 * to handle close errors if wanted.
 *
 * Does nothing if dir == NULL; we assume that directory open failure was
 * already reported if desired.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FreeDir(dir: *mut DIR) -> c_int {
    pg_func!(FreeDir);
    let mut i: c_int;

    /* Nothing to do if AllocateDir failed */
    if dir.is_null() {
        return 0;
    }

    DO_DB!(elog!(LOG, "FreeDir: Allocated %d", numAllocatedDescs));

    /* Remove dir from list of allocated dirs, if it's present */
    i = numAllocatedDescs;
    loop {
        i -= 1;
        if i < 0 {
            break;
        }
        let desc: *mut AllocateDesc = allocatedDescs.add(i as usize);

        if (*desc).kind == AllocateDescDir && (*desc).desc.dir == dir {
            return FreeDesc(desc);
        }
    }

    /* Only get here if someone passes us a dir not in allocatedDescs */
    elog!(
        WARNING,
        "dir passed to FreeDir was not obtained from AllocateDir"
    );

    closedir(dir)
}

/*
 * Close a pipe stream returned by OpenPipeStream.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ClosePipeStream(file: *mut FILE) -> c_int {
    pg_func!(ClosePipeStream);
    let mut i: c_int;

    DO_DB!(elog!(
        LOG,
        "ClosePipeStream: Allocated %d",
        numAllocatedDescs
    ));

    /* Remove file from list of allocated files, if it's present */
    i = numAllocatedDescs;
    loop {
        i -= 1;
        if i < 0 {
            break;
        }
        let desc: *mut AllocateDesc = allocatedDescs.add(i as usize);

        if (*desc).kind == AllocateDescPipe && (*desc).desc.file == file {
            return FreeDesc(desc);
        }
    }

    /* Only get here if someone passes us a file not in allocatedDescs */
    elog!(
        WARNING,
        "file passed to ClosePipeStream was not obtained from OpenPipeStream"
    );

    pclose(file)
}

/*
 * closeAllVfds
 *
 * Force all VFDs into the physically-closed state, so that the fewest
 * possible number of kernel file descriptors are in use.  There is no
 * change in the logical state of the VFDs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn closeAllVfds() {
    let mut i: Index;

    if SizeVfdCache > 0 {
        Assert!(FileIsNotOpen::<File>(0)); /* Make sure ring not corrupted */
        i = 1;
        while (i as Size) < SizeVfdCache {
            if !FileIsNotOpen(i) {
                LruDelete(i as File);
            }
            i += 1;
        }
    }
}

/*
 * SetTempTablespaces
 *
 * Define a list (actually an array) of OIDs of tablespaces to use for
 * temporary files.  This list will be used until end of transaction,
 * unless this function is called again before then.  It is caller's
 * responsibility that the passed-in array has adequate lifespan (typically
 * it'd be allocated in TopTransactionContext).
 *
 * Some entries of the array may be InvalidOid, indicating that the current
 * database's default tablespace should be used.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetTempTablespaces(tableSpaces: *mut Oid, numSpaces: c_int) {
    Assert!(numSpaces >= 0);
    tempTableSpaces = tableSpaces;
    numTempTableSpaces = numSpaces;

    /*
     * Select a random starting point in the list.  This is to minimize
     * conflicts between backends that are most likely sharing the same list
     * of temp tablespaces.  Note that if we create multiple temp files in the
     * same transaction, we'll advance circularly through the list --- this
     * ensures that large temporary sort files are nicely spread across all
     * available tablespaces.
     */
    if numSpaces > 1 {
        nextTempTableSpace =
            pg_prng_uint64_range(&raw mut pg_global_prng_state, 0, (numSpaces - 1) as uint64)
                as c_int;
    } else {
        nextTempTableSpace = 0;
    }
}

/*
 * TempTablespacesAreSet
 *
 * Returns true if SetTempTablespaces has been called in current transaction.
 * (This is just so that tablespaces.c doesn't need its own per-transaction
 * state.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TempTablespacesAreSet() -> bool {
    numTempTableSpaces >= 0
}

/*
 * GetTempTablespaces
 *
 * Populate an array with the OIDs of the tablespaces that should be used for
 * temporary files.  (Some entries may be InvalidOid, indicating that the
 * current database's default tablespace should be used.)  At most numSpaces
 * entries will be filled.
 * Returns the number of OIDs that were copied into the output array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetTempTablespaces(tableSpaces: *mut Oid, numSpaces: c_int) -> c_int {
    let mut i: c_int;

    Assert!(TempTablespacesAreSet());
    i = 0;
    while i < numTempTableSpaces && i < numSpaces {
        *tableSpaces.add(i as usize) = *tempTableSpaces.add(i as usize);
        i += 1;
    }

    i
}

/*
 * GetNextTempTableSpace
 *
 * Select the next temp tablespace to use.  A result of InvalidOid means
 * to use the current database's default tablespace.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetNextTempTableSpace() -> Oid {
    if numTempTableSpaces > 0 {
        /* Advance nextTempTableSpace counter with wraparound */
        nextTempTableSpace += 1;
        if nextTempTableSpace >= numTempTableSpaces {
            nextTempTableSpace = 0;
        }
        return *tempTableSpaces.add(nextTempTableSpace as usize);
    }
    InvalidOid
}

/*
 * AtEOSubXact_Files
 *
 * Take care of subtransaction commit/abort.  At abort, we close AllocateDescs
 * that the subtransaction may have opened.  At commit, we reassign them to
 * the parent subtransaction.  (Temporary files are tracked by ResourceOwners
 * instead.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOSubXact_Files(
    isCommit: bool,
    mySubid: SubTransactionId,
    parentSubid: SubTransactionId,
) {
    let mut i: Index;

    i = 0;
    /* i < numAllocatedDescs: the int is converted to unsigned int */
    while i < numAllocatedDescs as Index {
        if (*allocatedDescs.add(i as usize)).create_subid == mySubid {
            if isCommit {
                (*allocatedDescs.add(i as usize)).create_subid = parentSubid;
            } else {
                /* have to recheck the item after FreeDesc (ugly) */
                /* FreeDesc(&allocatedDescs[i--]): i wraps below zero, as
                 * the unsigned C does, and the i++ brings it back */
                let cur: Index = i;
                i = i.wrapping_sub(1);
                FreeDesc(allocatedDescs.add(cur as usize));
            }
        }
        i = i.wrapping_add(1);
    }
}

/*
 * AtEOXact_Files
 *
 * This routine is called during transaction commit or abort.  All still-open
 * per-transaction temporary file VFDs are closed, which also causes the
 * underlying files to be deleted (although they should've been closed already
 * by the ResourceOwner cleanup). Furthermore, all "allocated" stdio files are
 * closed. We also forget any transaction-local temp tablespace list.
 *
 * The isCommit flag is used only to decide whether to emit warnings about
 * unclosed files.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_Files(isCommit: bool) {
    CleanupTempFiles(isCommit, false);
    tempTableSpaces = null_mut();
    numTempTableSpaces = -1;
}

/*
 * BeforeShmemExit_Files
 *
 * before_shmem_exit hook to clean up temp files during backend shutdown.
 * Here, we want to clean up *all* temp files including interXact ones.
 */
#[allow(unused_variables)] /* code and arg, as in the C */
unsafe extern "C" fn BeforeShmemExit_Files(code: c_int, arg: Datum) {
    CleanupTempFiles(false, true);

    /* prevent further temp files from being created */
    /* #ifdef USE_ASSERT_CHECKING */
    if ASSERT_CHECKING {
        temporary_files_allowed = false;
    }
}

/*
 * Close temporary files and delete their underlying files.
 *
 * isCommit: if true, this is normal transaction commit, and we don't
 * expect any remaining files; warn if there are some.
 *
 * isProcExit: if true, this is being called as the backend process is
 * exiting. If that's the case, we should remove all temporary files; if
 * that's not the case, we are being called for transaction commit/abort
 * and should only remove transaction-local temp files.  In either case,
 * also clean up "allocated" stdio files, dirs and fds.
 */
unsafe fn CleanupTempFiles(isCommit: bool, isProcExit: bool) {
    pg_func!(CleanupTempFiles);
    let mut i: Index;

    /*
     * Careful here: at proc_exit we need extra cleanup, not just
     * xact_temporary files.
     */
    if isProcExit || have_xact_temporary_files {
        Assert!(FileIsNotOpen::<File>(0)); /* Make sure ring not corrupted */
        i = 1;
        while (i as Size) < SizeVfdCache {
            let fdstate: c_ushort = (*vfd(i)).fdstate;

            if ((fdstate as c_int & FD_DELETE_AT_CLOSE) != 0
                || (fdstate as c_int & FD_CLOSE_AT_EOXACT) != 0)
                && !(*vfd(i)).fileName.is_null()
            {
                /*
                 * If we're in the process of exiting a backend process, close
                 * all temporary files. Otherwise, only close temporary files
                 * local to the current transaction. They should be closed by
                 * the ResourceOwner mechanism already, so this is just a
                 * debugging cross-check.
                 */
                if isProcExit {
                    FileClose(i as File);
                } else if (fdstate as c_int & FD_CLOSE_AT_EOXACT) != 0 {
                    elog!(
                        WARNING,
                        "temporary file %s not closed at end-of-transaction",
                        (*vfd(i)).fileName
                    );
                    FileClose(i as File);
                }
            }
            i += 1;
        }

        have_xact_temporary_files = false;
    }

    /* Complain if any allocated files remain open at commit. */
    if isCommit && numAllocatedDescs > 0 {
        elog!(
            WARNING,
            "%d temporary files and directories not closed at end-of-transaction",
            numAllocatedDescs
        );
    }

    /* Clean up "allocated" stdio files, dirs and fds. */
    while numAllocatedDescs > 0 {
        FreeDesc(allocatedDescs);
    }
}

/*
 * Remove temporary and temporary relation files left over from a prior
 * postmaster session
 *
 * This should be called during postmaster startup.  It will forcibly
 * remove any leftover files created by OpenTemporaryFile and any leftover
 * temporary relation files created by mdcreate.
 *
 * During post-backend-crash restart cycle, this routine is called when
 * remove_temp_files_after_crash GUC is enabled. Multiple crashes while
 * queries are using temp files could result in useless storage usage that can
 * only be reclaimed by a service restart. The argument against enabling it is
 * that someone might want to examine the temporary files for debugging
 * purposes. This does however mean that OpenTemporaryFile had better allow for
 * collision with an existing temp file name.
 *
 * NOTE: this function and its subroutines generally report syscall failures
 * with ereport(LOG) and keep going.  Removing temp files is not so critical
 * that we should fail to start the database when we can't do it.
 */
/*
 * MAXPGPATH + sizeof(PG_TBLSPC_DIR) + sizeof(TABLESPACE_VERSION_DIRECTORY) +
 * sizeof(PG_TEMP_FILES_DIR): sizeof of each string literal counts its nul.
 */
const REMOVE_TEMP_PATH_SIZE: usize = MAXPGPATH as usize
    + PG_TBLSPC_DIR.to_bytes_with_nul().len()
    + TABLESPACE_VERSION_DIRECTORY.to_bytes_with_nul().len()
    + PG_TEMP_FILES_DIR.to_bytes_with_nul().len();

#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemovePgTempFiles() {
    /* uninitialized in the C */
    let mut temp_path: [c_char; REMOVE_TEMP_PATH_SIZE] = [0; REMOVE_TEMP_PATH_SIZE];
    let spc_dir: *mut DIR;
    let mut spc_de: *mut dirent;

    /*
     * First process temp files in pg_default ($PGDATA/base)
     */
    snprintf!(
        temp_path.as_mut_ptr(),
        size_of::<[c_char; REMOVE_TEMP_PATH_SIZE]>(),
        "base/%s",
        PG_TEMP_FILES_DIR.as_ptr()
    );
    RemovePgTempFilesInDir(temp_path.as_ptr(), true, false);
    RemovePgTempRelationFiles(c"base".as_ptr());

    /*
     * Cycle through temp directories for all non-default tablespaces.
     */
    spc_dir = AllocateDir(PG_TBLSPC_DIR.as_ptr());

    loop {
        spc_de = ReadDirExtended(spc_dir, PG_TBLSPC_DIR.as_ptr(), LOG);
        if spc_de.is_null() {
            break;
        }
        let d_name: *const c_char = (&raw const (*spc_de).d_name).cast::<c_char>();
        if strcmp(d_name, c".".as_ptr()) == 0 || strcmp(d_name, c"..".as_ptr()) == 0 {
            continue;
        }

        snprintf!(
            temp_path.as_mut_ptr(),
            size_of::<[c_char; REMOVE_TEMP_PATH_SIZE]>(),
            "%s/%s/%s/%s",
            PG_TBLSPC_DIR.as_ptr(),
            d_name,
            TABLESPACE_VERSION_DIRECTORY.as_ptr(),
            PG_TEMP_FILES_DIR.as_ptr()
        );
        RemovePgTempFilesInDir(temp_path.as_ptr(), true, false);

        snprintf!(
            temp_path.as_mut_ptr(),
            size_of::<[c_char; REMOVE_TEMP_PATH_SIZE]>(),
            "%s/%s/%s",
            PG_TBLSPC_DIR.as_ptr(),
            d_name,
            TABLESPACE_VERSION_DIRECTORY.as_ptr()
        );
        RemovePgTempRelationFiles(temp_path.as_ptr());
    }

    FreeDir(spc_dir);

    /*
     * In EXEC_BACKEND case there is a pgsql_tmp directory at the top level of
     * DataDir as well.  However, that is *not* cleaned here because doing so
     * would create a race condition.  It's done separately, earlier in
     * postmaster startup.
     */
}

/*
 * Process one pgsql_tmp directory for RemovePgTempFiles.
 *
 * If missing_ok is true, it's all right for the named directory to not exist.
 * Any other problem results in a LOG message.  (missing_ok should be true at
 * the top level, since pgsql_tmp directories are not created until needed.)
 *
 * At the top level, this should be called with unlink_all = false, so that
 * only files matching the temporary name prefix will be unlinked.  When
 * recursing it will be called with unlink_all = true to unlink everything
 * under a top-level temporary directory.
 *
 * (These two flags could be replaced by one, but it seems clearer to keep
 * them separate.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemovePgTempFilesInDir(
    tmpdirname: *const c_char,
    missing_ok: bool,
    unlink_all: bool,
) {
    pg_func!(RemovePgTempFilesInDir);
    let temp_dir: *mut DIR;
    let mut temp_de: *mut dirent;
    /* uninitialized in the C */
    let mut rm_path: [c_char; MAXPGPATH as usize * 2] = [0; MAXPGPATH as usize * 2];

    temp_dir = AllocateDir(tmpdirname);

    if temp_dir.is_null() && *errno() == ENOENT && missing_ok {
        return;
    }

    loop {
        temp_de = ReadDirExtended(temp_dir, tmpdirname, LOG);
        if temp_de.is_null() {
            break;
        }
        let d_name: *const c_char = (&raw const (*temp_de).d_name).cast::<c_char>();
        if strcmp(d_name, c".".as_ptr()) == 0 || strcmp(d_name, c"..".as_ptr()) == 0 {
            continue;
        }

        snprintf!(
            rm_path.as_mut_ptr(),
            size_of::<[c_char; MAXPGPATH as usize * 2]>(),
            "%s/%s",
            tmpdirname,
            d_name
        );

        if unlink_all
            || strncmp(
                d_name,
                PG_TEMP_FILE_PREFIX.as_ptr(),
                strlen(PG_TEMP_FILE_PREFIX.as_ptr()),
            ) == 0
        {
            let type_: PGFileType = get_dirent_type(rm_path.as_ptr(), temp_de, false, LOG);

            if type_ == PGFILETYPE_ERROR {
                continue;
            } else if type_ == PGFILETYPE_DIR {
                /* recursively remove contents, then directory itself */
                RemovePgTempFilesInDir(rm_path.as_ptr(), false, true);

                if rmdir(rm_path.as_ptr()) < 0 {
                    ereport!(
                        LOG,
                        errcode_for_file_access(),
                        errmsg!("could not remove directory \"%s\": %m", rm_path.as_ptr())
                    );
                }
            } else {
                if unlink(rm_path.as_ptr()) < 0 {
                    ereport!(
                        LOG,
                        errcode_for_file_access(),
                        errmsg!("could not remove file \"%s\": %m", rm_path.as_ptr())
                    );
                }
            }
        } else {
            ereport!(
                LOG,
                errmsg!(
                    "unexpected file found in temporary-files directory: \"%s\"",
                    rm_path.as_ptr()
                )
            );
        }
    }

    FreeDir(temp_dir);
}

/* Process one tablespace directory, look for per-DB subdirectories */
unsafe fn RemovePgTempRelationFiles(tsdirname: *const c_char) {
    let ts_dir: *mut DIR;
    let mut de: *mut dirent;
    /* uninitialized in the C */
    let mut dbspace_path: [c_char; MAXPGPATH as usize * 2] = [0; MAXPGPATH as usize * 2];

    ts_dir = AllocateDir(tsdirname);

    loop {
        de = ReadDirExtended(ts_dir, tsdirname, LOG);
        if de.is_null() {
            break;
        }
        let d_name: *const c_char = (&raw const (*de).d_name).cast::<c_char>();
        /*
         * We're only interested in the per-database directories, which have
         * numeric names.  Note that this code will also (properly) ignore "."
         * and "..".
         */
        if strspn(d_name, c"0123456789".as_ptr()) != strlen(d_name) {
            continue;
        }

        snprintf!(
            dbspace_path.as_mut_ptr(),
            size_of::<[c_char; MAXPGPATH as usize * 2]>(),
            "%s/%s",
            tsdirname,
            d_name
        );
        RemovePgTempRelationFilesInDbspace(dbspace_path.as_ptr());
    }

    FreeDir(ts_dir);
}

/* Process one per-dbspace directory for RemovePgTempRelationFiles */
unsafe fn RemovePgTempRelationFilesInDbspace(dbspacedirname: *const c_char) {
    pg_func!(RemovePgTempRelationFilesInDbspace);
    let dbspace_dir: *mut DIR;
    let mut de: *mut dirent;
    /* uninitialized in the C */
    let mut rm_path: [c_char; MAXPGPATH as usize * 2] = [0; MAXPGPATH as usize * 2];

    dbspace_dir = AllocateDir(dbspacedirname);

    loop {
        de = ReadDirExtended(dbspace_dir, dbspacedirname, LOG);
        if de.is_null() {
            break;
        }
        let d_name: *const c_char = (&raw const (*de).d_name).cast::<c_char>();
        if !looks_like_temp_rel_name(d_name) {
            continue;
        }

        snprintf!(
            rm_path.as_mut_ptr(),
            size_of::<[c_char; MAXPGPATH as usize * 2]>(),
            "%s/%s",
            dbspacedirname,
            d_name
        );

        if unlink(rm_path.as_ptr()) < 0 {
            ereport!(
                LOG,
                errcode_for_file_access(),
                errmsg!("could not remove file \"%s\": %m", rm_path.as_ptr())
            );
        }
    }

    FreeDir(dbspace_dir);
}

/* t<digits>_<digits>, or t<digits>_<digits>_<forkname> */
#[allow(clippy::needless_bool)] /* the C's shape */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn looks_like_temp_rel_name(name: *const c_char) -> bool {
    let mut pos: c_int;
    let savepos: c_int;

    /* Must start with "t". */
    if *name != b't' as c_char {
        return false;
    }

    /* Followed by a non-empty string of digits and then an underscore. */
    pos = 1;
    while isdigit(*name.add(pos as usize) as c_uchar as c_int) != 0 {
        pos += 1;
    }
    if pos == 1 || *name.add(pos as usize) != b'_' as c_char {
        return false;
    }

    /* Followed by another nonempty string of digits. */
    pos += 1;
    savepos = pos;
    while isdigit(*name.add(pos as usize) as c_uchar as c_int) != 0 {
        pos += 1;
    }
    if savepos == pos {
        return false;
    }

    /* We might have _forkname or .segment or both. */
    if *name.add(pos as usize) == b'_' as c_char {
        let forkchar: c_int = forkname_chars(name.add((pos + 1) as usize), null_mut());

        if forkchar <= 0 {
            return false;
        }
        /* bounded by the length of name, as pos is */
        pos += forkchar + 1;
    }
    if *name.add(pos as usize) == b'.' as c_char {
        let mut segchar: c_int;

        segchar = 1;
        while isdigit(*name.add((pos + segchar) as usize) as c_uchar as c_int) != 0 {
            segchar += 1;
        }
        if segchar <= 1 {
            return false;
        }
        pos += segchar;
    }

    /* Now we should be at the end. */
    if *name.add(pos as usize) != 0 {
        return false;
    }
    true
}

/* #ifdef HAVE_SYNCFS */
#[cfg(HAVE_SYNCFS)]
unsafe fn do_syncfs(path: *const c_char) {
    pg_func!(do_syncfs);
    let fd: c_int;

    ereport_startup_progress!(
        "syncing data directory (syncfs), elapsed time: %ld.%02d s, current path: %s",
        path
    );

    fd = OpenTransientFile(path, O_RDONLY);
    if fd < 0 {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", path)
        );
        return;
    }
    if syncfs(fd) < 0 {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not synchronize file system for file \"%s\": %m",
                path
            )
        );
    }
    CloseTransientFile(fd);
}
/* #endif */

/*
 * Issue fsync recursively on PGDATA and all its contents, or issue syncfs for
 * all potential filesystem, depending on recovery_init_sync_method setting.
 *
 * We fsync regular files and directories wherever they are, but we
 * follow symlinks only for pg_wal and immediately under pg_tblspc.
 * Other symlinks are presumed to point at files we're not responsible
 * for fsyncing, and might not have privileges to write at all.
 *
 * Errors are logged but not considered fatal; that's because this is used
 * only during database startup, to deal with the possibility that there are
 * issued-but-unsynced writes pending against the data directory.  We want to
 * ensure that such writes reach disk before anything that's done in the new
 * run.  However, aborting on error would result in failure to start for
 * harmless cases such as read-only files in the data directory, and that's
 * not good either.
 *
 * Note that if we previously crashed due to a PANIC on fsync(), we'll be
 * rewriting all changes again during recovery.
 *
 * Note we assume we're chdir'd into PGDATA to begin with.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SyncDataDirectory() {
    pg_func!(SyncDataDirectory);
    let mut xlog_is_symlink: bool;

    /* We can skip this whole thing if fsync is disabled. */
    if !enableFsync {
        return;
    }

    /*
     * If pg_wal is a symlink, we'll need to recurse into it separately,
     * because the first walkdir below will ignore it.
     */
    xlog_is_symlink = false;

    {
        let mut st: MaybeUninit<stat> = MaybeUninit::uninit();

        if lstat(c"pg_wal".as_ptr(), st.as_mut_ptr()) < 0 {
            ereport!(
                LOG,
                errcode_for_file_access(),
                errmsg!("could not stat file \"%s\": %m", c"pg_wal".as_ptr())
            );
        } else if S_ISLNK((*st.as_ptr()).st_mode) != 0 {
            xlog_is_symlink = true;
        }
    }

    /* #ifdef HAVE_SYNCFS */
    #[cfg(HAVE_SYNCFS)]
    if recovery_init_sync_method == DATA_DIR_SYNC_METHOD_SYNCFS as c_int {
        let dir: *mut DIR;
        let mut de: *mut dirent;

        /*
         * On Linux, we don't have to open every single file one by one.  We
         * can use syncfs() to sync whole filesystems.  We only expect
         * filesystem boundaries to exist where we tolerate symlinks, namely
         * pg_wal and the tablespaces, so we call syncfs() for each of those
         * directories.
         */

        /* Prepare to report progress syncing the data directory via syncfs. */
        begin_startup_progress_phase();

        /* Sync the top level pgdata directory. */
        do_syncfs(c".".as_ptr());
        /* If any tablespaces are configured, sync each of those. */
        dir = AllocateDir(PG_TBLSPC_DIR.as_ptr());
        loop {
            de = ReadDirExtended(dir, PG_TBLSPC_DIR.as_ptr(), LOG);
            if de.is_null() {
                break;
            }
            /* uninitialized in the C */
            let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
            let d_name: *const c_char = (&raw const (*de).d_name).cast::<c_char>();

            if strcmp(d_name, c".".as_ptr()) == 0 || strcmp(d_name, c"..".as_ptr()) == 0 {
                continue;
            }

            snprintf!(
                path.as_mut_ptr(),
                MAXPGPATH as usize,
                "%s/%s",
                PG_TBLSPC_DIR.as_ptr(),
                d_name
            );
            do_syncfs(path.as_ptr());
        }
        FreeDir(dir);
        /* If pg_wal is a symlink, process that too. */
        if xlog_is_symlink {
            do_syncfs(c"pg_wal".as_ptr());
        }
        return;
    }
    /* #endif !HAVE_SYNCFS */

    /* #ifdef PG_FLUSH_DATA_WORKS */
    #[cfg(any(
        HAVE_SYNC_FILE_RANGE,
        all(not(windows), MS_ASYNC),
        all(USE_POSIX_FADVISE, POSIX_FADV_DONTNEED)
    ))]
    {
        /* Prepare to report progress of the pre-fsync phase. */
        begin_startup_progress_phase();

        /*
         * If possible, hint to the kernel that we're soon going to fsync the data
         * directory and its contents.  Errors in this step are even less
         * interesting than normal, so log them only at DEBUG1.
         */
        walkdir(c".".as_ptr(), pre_sync_fname, false, DEBUG1);
        if xlog_is_symlink {
            walkdir(c"pg_wal".as_ptr(), pre_sync_fname, false, DEBUG1);
        }
        walkdir(PG_TBLSPC_DIR.as_ptr(), pre_sync_fname, true, DEBUG1);
    }
    /* #endif */

    /* Prepare to report progress syncing the data directory via fsync. */
    begin_startup_progress_phase();

    /*
     * Now we do the fsync()s in the same order.
     *
     * The main call ignores symlinks, so in addition to specially processing
     * pg_wal if it's a symlink, pg_tblspc has to be visited separately with
     * process_symlinks = true.  Note that if there are any plain directories
     * in pg_tblspc, they'll get fsync'd twice.  That's not an expected case
     * so we don't worry about optimizing it.
     */
    walkdir(c".".as_ptr(), datadir_fsync_fname, false, LOG);
    if xlog_is_symlink {
        walkdir(c"pg_wal".as_ptr(), datadir_fsync_fname, false, LOG);
    }
    walkdir(PG_TBLSPC_DIR.as_ptr(), datadir_fsync_fname, true, LOG);
}

/*
 * walkdir: recursively walk a directory, applying the action to each
 * regular file and directory (including the named directory itself).
 *
 * If process_symlinks is true, the action and recursion are also applied
 * to regular files and directories that are pointed to by symlinks in the
 * given directory; otherwise symlinks are ignored.  Symlinks are always
 * ignored in subdirectories, ie we intentionally don't pass down the
 * process_symlinks flag to recursive calls.
 *
 * Errors are reported at level elevel, which might be ERROR or less.
 *
 * See also walkdir in file_utils.c, which is a frontend version of this
 * logic.
 */
unsafe fn walkdir(
    path: *const c_char,
    action: unsafe extern "C" fn(fname: *const c_char, isdir: bool, elevel: c_int),
    process_symlinks: bool,
    elevel: c_int,
) {
    let dir: *mut DIR;
    let mut de: *mut dirent;

    dir = AllocateDir(path);

    loop {
        de = ReadDirExtended(dir, path, elevel);
        if de.is_null() {
            break;
        }
        /* uninitialized in the C */
        let mut subpath: [c_char; MAXPGPATH as usize * 2] = [0; MAXPGPATH as usize * 2];
        let d_name: *const c_char = (&raw const (*de).d_name).cast::<c_char>();

        CHECK_FOR_INTERRUPTS();

        if strcmp(d_name, c".".as_ptr()) == 0 || strcmp(d_name, c"..".as_ptr()) == 0 {
            continue;
        }

        snprintf!(
            subpath.as_mut_ptr(),
            size_of::<[c_char; MAXPGPATH as usize * 2]>(),
            "%s/%s",
            path,
            d_name
        );

        match get_dirent_type(subpath.as_ptr(), de, process_symlinks, elevel) {
            PGFILETYPE_REG => {
                action(subpath.as_ptr(), false, elevel);
            }
            PGFILETYPE_DIR => {
                walkdir(subpath.as_ptr(), action, false, elevel);
            }
            _ => {
                /*
                 * Errors are already reported directly by get_dirent_type(),
                 * and any remaining symlinks and unknown file types are
                 * ignored.
                 */
            }
        }
    }

    FreeDir(dir); /* we ignore any error here */

    /*
     * It's important to fsync the destination directory itself as individual
     * file fsyncs don't guarantee that the directory entry for the file is
     * synced.  However, skip this if AllocateDir failed; the action function
     * might not be robust against that.
     */
    if !dir.is_null() {
        action(path, true, elevel);
    }
}

/*
 * Hint to the OS that it should get ready to fsync() this file.
 *
 * Ignores errors trying to open unreadable files, and logs other errors at a
 * caller-specified level.
 */
/* #ifdef PG_FLUSH_DATA_WORKS */
#[cfg(any(
    HAVE_SYNC_FILE_RANGE,
    all(not(windows), MS_ASYNC),
    all(USE_POSIX_FADVISE, POSIX_FADV_DONTNEED)
))]
unsafe extern "C" fn pre_sync_fname(fname: *const c_char, isdir: bool, elevel: c_int) {
    pg_func!(pre_sync_fname);
    let fd: c_int;

    /* Don't try to flush directories, it'll likely just fail */
    if isdir {
        return;
    }

    ereport_startup_progress!(
        "syncing data directory (pre-fsync), elapsed time: %ld.%02d s, current path: %s",
        fname
    );

    fd = OpenTransientFile(fname, O_RDONLY | PG_BINARY);

    if fd < 0 {
        if *errno() == EACCES {
            return;
        }
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", fname)
        );
        return;
    }

    /*
     * pg_flush_data() ignores errors, which is ok because this is only a
     * hint.
     */
    pg_flush_data(fd, 0, 0);

    if CloseTransientFile(fd) != 0 {
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", fname)
        );
    }
}
/* #endif PG_FLUSH_DATA_WORKS */

unsafe extern "C" fn datadir_fsync_fname(fname: *const c_char, isdir: bool, elevel: c_int) {
    pg_func!(datadir_fsync_fname);
    ereport_startup_progress!(
        "syncing data directory (fsync), elapsed time: %ld.%02d s, current path: %s",
        fname
    );

    /*
     * We want to silently ignoring errors about unreadable files.  Pass that
     * desire on to fsync_fname_ext().
     */
    fsync_fname_ext(fname, isdir, true, elevel);
}

unsafe extern "C" fn unlink_if_exists_fname(fname: *const c_char, isdir: bool, elevel: c_int) {
    pg_func!(unlink_if_exists_fname);
    if isdir {
        if rmdir(fname) != 0 && *errno() != ENOENT {
            ereport!(
                elevel,
                errcode_for_file_access(),
                errmsg!("could not remove directory \"%s\": %m", fname)
            );
        }
    } else {
        /* Use PathNameDeleteTemporaryFile to report filesize */
        PathNameDeleteTemporaryFile(fname, false);
    }
}

/*
 * fsync_fname_ext -- Try to fsync a file or directory
 *
 * If ignore_perm is true, ignore errors upon trying to open unreadable
 * files. Logs other errors at a caller-specified level.
 *
 * Returns 0 if the operation succeeded, -1 otherwise.
 */
#[allow(clippy::if_same_then_else)] /* the C's shape */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fsync_fname_ext(
    fname: *const c_char,
    isdir: bool,
    ignore_perm: bool,
    elevel: c_int,
) -> c_int {
    pg_func!(fsync_fname_ext);
    let fd: c_int;
    let mut flags: c_int;
    let returncode: c_int;

    /*
     * Some OSs require directories to be opened read-only whereas other
     * systems don't allow us to fsync files opened read-only; so we need both
     * cases here.  Using O_RDWR will cause us to fail to fsync files that are
     * not writable by our userid, but we assume that's OK.
     */
    flags = PG_BINARY;
    if !isdir {
        flags |= O_RDWR;
    } else {
        flags |= O_RDONLY;
    }

    fd = OpenTransientFile(fname, flags);

    /*
     * Some OSs don't allow us to open directories at all (Windows returns
     * EACCES), just ignore the error in that case.  If desired also silently
     * ignoring errors about unreadable files. Log others.
     */
    if fd < 0 && isdir && (*errno() == EISDIR || *errno() == EACCES) {
        return 0;
    } else if fd < 0 && ignore_perm && *errno() == EACCES {
        return 0;
    } else if fd < 0 {
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", fname)
        );
        return -1;
    }

    returncode = pg_fsync(fd);

    /*
     * Some OSes don't allow us to fsync directories at all, so we can ignore
     * those errors. Anything else needs to be logged.
     */
    if returncode != 0 && !(isdir && (*errno() == EBADF || *errno() == EINVAL)) {
        let save_errno: c_int;

        /* close file upon error, might not be in transaction context */
        save_errno = *errno();
        let _ = CloseTransientFile(fd);
        *errno() = save_errno;

        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!("could not fsync file \"%s\": %m", fname)
        );
        return -1;
    }

    if CloseTransientFile(fd) != 0 {
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", fname)
        );
        return -1;
    }

    0
}

/*
 * fsync_parent_path -- fsync the parent path of a file or directory
 *
 * This is aimed at making file operations persistent on disk in case of
 * an OS crash or power failure.
 */
unsafe fn fsync_parent_path(fname: *const c_char, elevel: c_int) -> c_int {
    /* uninitialized in the C */
    let mut parentpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    strlcpy(parentpath.as_mut_ptr(), fname, MAXPGPATH as _);
    get_parent_directory(parentpath.as_mut_ptr());

    /*
     * get_parent_directory() returns an empty string if the input argument is
     * just a file name (see comments in path.c), so handle that as being the
     * current directory.
     */
    if strlen(parentpath.as_ptr()) == 0 {
        strlcpy(parentpath.as_mut_ptr(), c".".as_ptr(), MAXPGPATH as _);
    }

    if fsync_fname_ext(parentpath.as_ptr(), true, false, elevel) != 0 {
        return -1;
    }

    0
}

/*
 * Create a PostgreSQL data sub-directory
 *
 * The data directory itself, and most of its sub-directories, are created at
 * initdb time, but we do have some occasions when we create directories in
 * the backend (CREATE TABLESPACE, for example).  In those cases, we want to
 * make sure that those directories are created consistently.  Today, that means
 * making sure that the created directory has the correct permissions, which is
 * what pg_dir_create_mode tracks for us.
 *
 * Note that we also set the umask() based on what we understand the correct
 * permissions to be (see file_perm.c).
 *
 * For permissions other than the default, mkdir() can be used directly, but
 * be sure to consider carefully such cases -- a sub-directory with incorrect
 * permissions in a PostgreSQL data directory could cause backups and other
 * processes to fail.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MakePGDirectory(directoryName: *const c_char) -> c_int {
    mkdir(directoryName, pg_dir_create_mode as mode_t)
}

/*
 * Return the passed-in error level, or PANIC if data_sync_retry is off.
 *
 * Failure to fsync any data file is cause for immediate panic, unless
 * data_sync_retry is enabled.  Data may have been written to the operating
 * system and removed from our buffer pool already, and if we are running on
 * an operating system that forgets dirty data on write-back failure, there
 * may be only one copy of the data remaining: in the WAL.  A later attempt to
 * fsync again might falsely report success.  Therefore we must not allow any
 * further checkpoints to be attempted.  data_sync_retry can in theory be
 * enabled on systems known not to drop dirty buffered data on write-back
 * failure (with the likely outcome that checkpoints will continue to fail
 * until the underlying problem is fixed).
 *
 * Any code that reports a failure from fsync() or related functions should
 * filter the error level with this function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn data_sync_elevel(elevel: c_int) -> c_int {
    if data_sync_retry { elevel } else { PANIC }
}

#[allow(unused_variables)] /* source, as in the C */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_debug_io_direct(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    let mut result: bool = true;
    let mut flags: c_int;

    /* #if PG_O_DIRECT == 0 (a test of a value: both branches are compiled) */
    if PG_O_DIRECT == 0 {
        if strcmp(*newval, c"".as_ptr()) != 0 {
            GUC_check_errdetail!(
                "\"%s\" is not supported on this platform.",
                c"debug_io_direct".as_ptr()
            );
            result = false;
        }
        flags = 0;
    } else {
        /* #else */
        /* set by SplitGUCList() before it is read */
        let mut elemlist: *mut List = null_mut();
        let mut l: *mut ListCell;
        let rawstring: *mut c_char;

        /* Need a modifiable copy of string */
        rawstring = pstrdup(*newval);

        if !SplitGUCList(rawstring, b',' as c_char, &raw mut elemlist) {
            GUC_check_errdetail!(
                "Invalid list syntax in parameter \"%s\".",
                c"debug_io_direct".as_ptr()
            );
            pfree(rawstring as *mut c_void);
            list_free(elemlist);
            return false;
        }

        flags = 0;
        foreach!(l, elemlist, {
            let item: *mut c_char = *lfirst(l) as *mut c_char;

            if pg_strcasecmp(item, c"data".as_ptr()) == 0 {
                flags |= IO_DIRECT_DATA;
            } else if pg_strcasecmp(item, c"wal".as_ptr()) == 0 {
                flags |= IO_DIRECT_WAL;
            } else if pg_strcasecmp(item, c"wal_init".as_ptr()) == 0 {
                flags |= IO_DIRECT_WAL_INIT;
            } else {
                GUC_check_errdetail!("Invalid option \"%s\".", item);
                result = false;
                break;
            }
        });

        /*
         * It's possible to configure block sizes smaller than our assumed I/O
         * alignment size, which could result in invalid I/O requests.
         */
        /* #if XLOG_BLCKSZ < PG_IO_ALIGN_SIZE */
        #[allow(clippy::absurd_extreme_comparisons)]
        if XLOG_BLCKSZ < PG_IO_ALIGN_SIZE
            && result
            && (flags & (IO_DIRECT_WAL | IO_DIRECT_WAL_INIT)) != 0
        {
            GUC_check_errdetail!(
                "\"%s\" is not supported for WAL because %s is too small.",
                c"debug_io_direct".as_ptr(),
                c"XLOG_BLCKSZ".as_ptr()
            );
            result = false;
        }
        /* #endif */
        /* #if BLCKSZ < PG_IO_ALIGN_SIZE */
        #[allow(clippy::absurd_extreme_comparisons)]
        if BLCKSZ < PG_IO_ALIGN_SIZE && result && (flags & IO_DIRECT_DATA) != 0 {
            GUC_check_errdetail!(
                "\"%s\" is not supported for data because %s is too small.",
                c"debug_io_direct".as_ptr(),
                c"BLCKSZ".as_ptr()
            );
            result = false;
        }
        /* #endif */

        pfree(rawstring as *mut c_void);
        list_free(elemlist);
    }
    /* #endif */

    if !result {
        return result;
    }

    /* Save the flags in *extra, for use by assign_debug_io_direct */
    *extra = guc_malloc(LOG, size_of::<c_int>());
    if (*extra).is_null() {
        return false;
    }
    *(*extra as *mut c_int) = flags;

    result
}

#[allow(unused_variables)] /* newval, as in the C */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_debug_io_direct(newval: *const c_char, extra: *mut c_void) {
    let flags: *mut c_int = extra as *mut c_int;

    io_direct_flags = *flags;
}

/* ResourceOwner callbacks */

unsafe extern "C" fn ResOwnerReleaseFile(res: Datum) {
    let file: File = DatumGetInt32(res) as File;
    let vfdP: *mut Vfd;

    Assert!(FileIsValid(file));

    vfdP = vfd(file);
    (*vfdP).resowner = null_mut();

    FileClose(file);
}

unsafe extern "C" fn ResOwnerPrintFile(res: Datum) -> *mut c_char {
    psprintf!("File %d", DatumGetInt32(res))
}

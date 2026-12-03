/*-------------------------------------------------------------------------
 *
 * be-fsstubs.rs
 *	  Builtin functions for open/close/read/write operations on large objects
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/libpq/be-fsstubs.rs
 *
 * Ported from be-fsstubs.c.
 *
 * NOTES
 *	  This should be moved to a more appropriate place.  It is here
 *	  for lack of a better place.
 *
 *	  These functions store LargeObjectDesc structs in a private MemoryContext,
 *	  which means that large object descriptors hang around until we destroy
 *	  the context at transaction end.  It'd be possible to prolong the lifetime
 *	  of the context so that LO FDs are good across transactions (for example,
 *	  we could release the context only if we see that no FDs remain open).
 *	  But we'd need additional state in order to do the right thing at the
 *	  end of an aborted transaction.  FDs opened during an aborted xact would
 *	  still need to be closed, since they might not be pointing at valid
 *	  relations at all.  Locking semantics are also an interesting problem
 *	  if LOs stay open across transactions.  For now, we'll stick with the
 *	  existing documented semantics of LO FDs: they're only good within a
 *	  transaction.
 *
 *	  As of PostgreSQL 8.0, much of the angst expressed above is no longer
 *	  relevant, and in fact it'd be pretty easy to allow LO FDs to stay
 *	  open across transactions.  (Snapshot relevancy would still be an issue.)
 *	  However backwards compatibility suggests that we should stick to the
 *	  status quo.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(be_lo_open(_));
pg_check_decl!(be_lo_close(_));
pg_check_decl!(lo_read(_, _, _));
pg_check_decl!(lo_write(_, _, _));
pg_check_decl!(be_lo_lseek(_));
pg_check_decl!(be_lo_lseek64(_));
pg_check_decl!(be_lo_creat(_));
pg_check_decl!(be_lo_create(_));
pg_check_decl!(be_lo_tell(_));
pg_check_decl!(be_lo_tell64(_));
pg_check_decl!(be_lo_unlink(_));
pg_check_decl!(be_loread(_));
pg_check_decl!(be_lowrite(_));
pg_check_decl!(be_lo_import(_));
pg_check_decl!(be_lo_import_with_oid(_));
pg_check_decl!(be_lo_export(_));
pg_check_decl!(be_lo_truncate(_));
pg_check_decl!(be_lo_truncate64(_));
pg_check_decl!(AtEOXact_LargeObject(_));
pg_check_decl!(AtEOSubXact_LargeObject(_, _, _));
pg_check_decl!(be_lo_get(_));
pg_check_decl!(be_lo_get_fragment(_));
pg_check_decl!(be_lo_from_bytea(_));
pg_check_decl!(be_lo_put(_));

/* define this to enable debug logging */
/* #define FSDB 1 */
/* (the debug logging is under #[cfg(FSDB)], registered in the root Cargo.toml) */
/* chunk size for lo_import/lo_export transfers */
const BUFSIZE: c_int = 8192;

/*
 * LO "FD"s are indexes into the cookies array.
 *
 * A non-null entry is a pointer to a LargeObjectDesc allocated in the
 * LO private memory context "fscxt".  The cookies array itself is also
 * dynamically allocated in that context.  Its current allocated size is
 * cookies_size entries, of which any unused entries will be NULL.
 */
static mut cookies: *mut *mut LargeObjectDesc = null_mut();
static mut cookies_size: c_int = 0;

static mut lo_cleanup_needed: bool = false;
static mut fscxt: MemoryContext = null_mut();

/*
 * static int	newLOfd(void);
 * static void closeLOfd(int fd);
 * static Oid	lo_import_internal(text *filename, Oid lobjOid);
 *
 * Forward declarations, which Rust does not need.
 */

/*****************************************************************************
 *	File Interfaces for Large Objects
 *****************************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_open(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(be_lo_open);
    let lobjId: Oid = PG_GETARG_OID(fcinfo, 0);
    let mode: int32 = PG_GETARG_INT32(fcinfo, 1);
    let lobjDesc: *mut LargeObjectDesc;
    let fd: c_int;

    #[cfg(FSDB)]
    elog!(DEBUG4, "lo_open(%u,%d)", lobjId, mode);

    if mode & INV_WRITE != 0 {
        PreventCommandIfReadOnly(c"lo_open(INV_WRITE)".as_ptr());
    }

    /*
     * Allocate a large object descriptor first.  This will also create
     * 'fscxt' if this is the first LO opened in this transaction.
     */
    fd = newLOfd();

    lobjDesc = inv_open(lobjId, mode, fscxt);
    (*lobjDesc).subid = GetCurrentSubTransactionId();

    /*
     * We must register the snapshot in TopTransaction's resowner so that it
     * stays alive until the LO is closed rather than until the current portal
     * shuts down.
     */
    if !(*lobjDesc).snapshot.is_null() {
        (*lobjDesc).snapshot =
            RegisterSnapshotOnOwner((*lobjDesc).snapshot, TopTransactionResourceOwner);
    }

    Assert!((*cookies.offset(fd as isize)).is_null());
    *cookies.offset(fd as isize) = lobjDesc;

    Int32GetDatum(fd)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_close(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(be_lo_close);
    let fd: int32 = PG_GETARG_INT32(fcinfo, 0);

    if fd < 0 || fd >= cookies_size || (*cookies.offset(fd as isize)).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("invalid large-object descriptor: %d", fd)
        );
    }

    #[cfg(FSDB)]
    elog!(DEBUG4, "lo_close(%d)", fd);

    closeLOfd(fd);

    Int32GetDatum(0)
}

/*****************************************************************************
 *	Bare Read/Write operations --- these are not fmgr-callable!
 *
 *	We assume the large object supports byte oriented reads and seeks so
 *	that our work is easier.
 *
 *****************************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lo_read(fd: c_int, buf: *mut c_char, len: c_int) -> c_int {
    pg_func!(lo_read);
    let status: c_int;
    let lobj: *mut LargeObjectDesc;

    if fd < 0 || fd >= cookies_size || (*cookies.offset(fd as isize)).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("invalid large-object descriptor: %d", fd)
        );
    }
    lobj = *cookies.offset(fd as isize);

    /*
     * Check state.  inv_read() would throw an error anyway, but we want the
     * error to be about the FD's state not the underlying privilege; it might
     * be that the privilege exists but user forgot to ask for read mode.
     */
    if ((*lobj).flags & IFS_RDLOCK) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("large object descriptor %d was not opened for reading", fd)
        );
    }

    status = inv_read(lobj, buf, len);

    status
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lo_write(fd: c_int, buf: *const c_char, len: c_int) -> c_int {
    pg_func!(lo_write);
    let status: c_int;
    let lobj: *mut LargeObjectDesc;

    if fd < 0 || fd >= cookies_size || (*cookies.offset(fd as isize)).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("invalid large-object descriptor: %d", fd)
        );
    }
    lobj = *cookies.offset(fd as isize);

    /* see comment in lo_read() */
    if ((*lobj).flags & IFS_WRLOCK) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("large object descriptor %d was not opened for writing", fd)
        );
    }

    status = inv_write(lobj, buf, len);

    status
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_lseek(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(be_lo_lseek);
    let fd: int32 = PG_GETARG_INT32(fcinfo, 0);
    let offset: int32 = PG_GETARG_INT32(fcinfo, 1);
    let whence: int32 = PG_GETARG_INT32(fcinfo, 2);
    let status: int64;

    if fd < 0 || fd >= cookies_size || (*cookies.offset(fd as isize)).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("invalid large-object descriptor: %d", fd)
        );
    }

    status = inv_seek(*cookies.offset(fd as isize), offset as int64, whence);

    /* guard against result overflow */
    if status != (status as int32) as int64 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!(
                "lo_lseek result out of range for large-object descriptor %d",
                fd
            )
        );
    }

    Int32GetDatum(status as int32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_lseek64(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(be_lo_lseek64);
    let fd: int32 = PG_GETARG_INT32(fcinfo, 0);
    let offset: int64 = PG_GETARG_INT64(fcinfo, 1);
    let whence: int32 = PG_GETARG_INT32(fcinfo, 2);
    let status: int64;

    if fd < 0 || fd >= cookies_size || (*cookies.offset(fd as isize)).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("invalid large-object descriptor: %d", fd)
        );
    }

    status = inv_seek(*cookies.offset(fd as isize), offset, whence);

    Int64GetDatum(status)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_creat(_fcinfo: FunctionCallInfo) -> Datum {
    let lobjId: Oid;

    PreventCommandIfReadOnly(c"lo_creat()".as_ptr());

    lo_cleanup_needed = true;
    lobjId = inv_create(InvalidOid);

    ObjectIdGetDatum(lobjId)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_create(fcinfo: FunctionCallInfo) -> Datum {
    let mut lobjId: Oid = PG_GETARG_OID(fcinfo, 0);

    PreventCommandIfReadOnly(c"lo_create()".as_ptr());

    lo_cleanup_needed = true;
    lobjId = inv_create(lobjId);

    ObjectIdGetDatum(lobjId)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_tell(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(be_lo_tell);
    let fd: int32 = PG_GETARG_INT32(fcinfo, 0);
    let offset: int64;

    if fd < 0 || fd >= cookies_size || (*cookies.offset(fd as isize)).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("invalid large-object descriptor: %d", fd)
        );
    }

    offset = inv_tell(*cookies.offset(fd as isize));

    /* guard against result overflow */
    if offset != (offset as int32) as int64 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!(
                "lo_tell result out of range for large-object descriptor %d",
                fd
            )
        );
    }

    Int32GetDatum(offset as int32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_tell64(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(be_lo_tell64);
    let fd: int32 = PG_GETARG_INT32(fcinfo, 0);
    let offset: int64;

    if fd < 0 || fd >= cookies_size || (*cookies.offset(fd as isize)).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("invalid large-object descriptor: %d", fd)
        );
    }

    offset = inv_tell(*cookies.offset(fd as isize));

    Int64GetDatum(offset)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_unlink(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(be_lo_unlink);
    let lobjId: Oid = PG_GETARG_OID(fcinfo, 0);

    PreventCommandIfReadOnly(c"lo_unlink()".as_ptr());

    if !LargeObjectExists(lobjId) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("large object %u does not exist", lobjId)
        );
    }

    /*
     * Must be owner of the large object.  It would be cleaner to check this
     * in inv_drop(), but we want to throw the error before not after closing
     * relevant FDs.
     */
    if !lo_compat_privileges
        && !object_ownercheck(LargeObjectRelationId as Oid, lobjId, GetUserId())
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("must be owner of large object %u", lobjId)
        );
    }

    /*
     * If there are any open LO FDs referencing that ID, close 'em.
     */
    if !fscxt.is_null() {
        let mut i: c_int;

        i = 0;
        while i < cookies_size {
            if !(*cookies.offset(i as isize)).is_null()
                && (**cookies.offset(i as isize)).id == lobjId
            {
                closeLOfd(i);
            }
            i += 1;
        }
    }

    /*
     * inv_drop does not create a need for end-of-transaction cleanup and
     * hence we don't need to set lo_cleanup_needed.
     */
    Int32GetDatum(inv_drop(lobjId))
}

/*****************************************************************************
 *	Read/Write using bytea
 *****************************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_loread(fcinfo: FunctionCallInfo) -> Datum {
    let fd: int32 = PG_GETARG_INT32(fcinfo, 0);
    let mut len: int32 = PG_GETARG_INT32(fcinfo, 1);
    let retval: *mut bytea;
    let totalread: c_int;

    if len < 0 {
        len = 0;
    }

    /* int + int: wraps for a len near INT_MAX, and palloc rejects the size */
    retval = palloc(VARHDRSZ.wrapping_add(len) as Size) as *mut bytea;
    totalread = lo_read(fd, VARDATA(retval), len);
    SET_VARSIZE(retval, totalread.wrapping_add(VARHDRSZ) as Size);

    PointerGetDatum(retval)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lowrite(fcinfo: FunctionCallInfo) -> Datum {
    let fd: int32 = PG_GETARG_INT32(fcinfo, 0);
    let wbuf: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let bytestowrite: c_int;
    let totalwritten: c_int;

    PreventCommandIfReadOnly(c"lowrite()".as_ptr());

    bytestowrite = VARSIZE_ANY_EXHDR(wbuf) as c_int;
    totalwritten = lo_write(fd, VARDATA_ANY(wbuf), bytestowrite);
    Int32GetDatum(totalwritten)
}

/*****************************************************************************
 *	 Import/Export of Large Object
 *****************************************************************************/

/*
 * lo_import -
 *	  imports a file as an (inversion) large object.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_import(fcinfo: FunctionCallInfo) -> Datum {
    let filename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);

    ObjectIdGetDatum(lo_import_internal(filename, InvalidOid))
}

/*
 * lo_import_with_oid -
 *	  imports a file as an (inversion) large object specifying oid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_import_with_oid(fcinfo: FunctionCallInfo) -> Datum {
    let filename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let oid: Oid = PG_GETARG_OID(fcinfo, 1);

    ObjectIdGetDatum(lo_import_internal(filename, oid))
}

unsafe fn lo_import_internal(filename: *mut text, lobjOid: Oid) -> Oid {
    pg_func!(lo_import_internal);
    let fd: c_int;
    let mut nbytes: c_int;
    #[allow(unused_assignments)]
    let mut tmp: c_int; /* PG_USED_FOR_ASSERTS_ONLY */
    let mut buf: [c_char; BUFSIZE as usize] = [0; BUFSIZE as usize]; /* uninitialized in the C */
    let mut fnamebuf: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* uninitialized in the C */
    let lobj: *mut LargeObjectDesc;
    let oid: Oid;

    PreventCommandIfReadOnly(c"lo_import()".as_ptr());

    /*
     * open the file to be read in
     */
    text_to_cstring_buffer(
        filename,
        fnamebuf.as_mut_ptr(),
        size_of::<[c_char; MAXPGPATH as usize]>(),
    );
    fd = OpenTransientFile(fnamebuf.as_ptr(), O_RDONLY | PG_BINARY);
    if fd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open server file \"%s\": %m", fnamebuf.as_ptr())
        );
    }

    /*
     * create an inversion object
     */
    lo_cleanup_needed = true;
    oid = inv_create(lobjOid);

    /*
     * read in from the filesystem and write to the inversion object
     */
    lobj = inv_open(oid, INV_WRITE, CurrentMemoryContext);

    loop {
        /* ssize_t assigned to the int nbytes */
        nbytes = read(fd, buf.as_mut_ptr() as *mut c_void, BUFSIZE as usize) as c_int;
        if !(nbytes > 0) {
            break;
        }
        tmp = inv_write(lobj, buf.as_ptr(), nbytes);
        Assert!(tmp == nbytes);
    }

    if nbytes < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not read server file \"%s\": %m", fnamebuf.as_ptr())
        );
    }

    inv_close(lobj);

    if CloseTransientFile(fd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", fnamebuf.as_ptr())
        );
    }

    oid
}

/*
 * lo_export -
 *	  exports an (inversion) large object.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_export(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(be_lo_export);
    let lobjId: Oid = PG_GETARG_OID(fcinfo, 0);
    let filename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let mut fd: c_int = 0; /* uninitialized in the C; assigned in the PG_TRY body */
    let mut nbytes: c_int;
    let mut tmp: c_int;
    let mut buf: [c_char; BUFSIZE as usize] = [0; BUFSIZE as usize]; /* uninitialized in the C */
    let mut fnamebuf: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* uninitialized in the C */
    let lobj: *mut LargeObjectDesc;
    let oumask: mode_t;

    /*
     * open the inversion object (no need to test for failure)
     */
    lo_cleanup_needed = true;
    lobj = inv_open(lobjId, INV_READ, CurrentMemoryContext);

    /*
     * open the file to be written to
     *
     * Note: we reduce backend's normal 077 umask to the slightly friendlier
     * 022. This code used to drop it all the way to 0, but creating
     * world-writable export files doesn't seem wise.
     */
    text_to_cstring_buffer(
        filename,
        fnamebuf.as_mut_ptr(),
        size_of::<[c_char; MAXPGPATH as usize]>(),
    );
    /* int | int, converted to mode_t by the argument passing */
    oumask = umask((S_IWGRP | S_IWOTH) as mode_t);
    let mut pg_try = PG_TRY(|| {
        /* int | int for the mode, converted to mode_t by the argument passing */
        fd = OpenTransientFilePerm(
            fnamebuf.as_ptr(),
            O_CREAT | O_WRONLY | O_TRUNC | PG_BINARY,
            (S_IRUSR | S_IWUSR | S_IRGRP | S_IROTH) as mode_t,
        );
    });
    PG_FINALLY(&mut pg_try);
    {
        umask(oumask);
    }
    PG_END_TRY(pg_try);
    if fd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not create server file \"%s\": %m", fnamebuf.as_ptr())
        );
    }

    /*
     * read in from the inversion file and write to the filesystem
     */
    loop {
        nbytes = inv_read(lobj, buf.as_mut_ptr(), BUFSIZE);
        if !(nbytes > 0) {
            break;
        }
        /* int converted to size_t for write(); its ssize_t result assigned to the int tmp */
        tmp = write(fd, buf.as_ptr() as *const c_void, nbytes as usize) as c_int;
        if tmp != nbytes {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not write server file \"%s\": %m", fnamebuf.as_ptr())
            );
        }
    }

    if CloseTransientFile(fd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", fnamebuf.as_ptr())
        );
    }

    inv_close(lobj);

    Int32GetDatum(1)
}

/*
 * lo_truncate -
 *	  truncate a large object to a specified length
 */
unsafe fn lo_truncate_internal(fd: int32, len: int64) {
    pg_func!(lo_truncate_internal);
    let lobj: *mut LargeObjectDesc;

    if fd < 0 || fd >= cookies_size || (*cookies.offset(fd as isize)).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("invalid large-object descriptor: %d", fd)
        );
    }
    lobj = *cookies.offset(fd as isize);

    /* see comment in lo_read() */
    if ((*lobj).flags & IFS_WRLOCK) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("large object descriptor %d was not opened for writing", fd)
        );
    }

    inv_truncate(lobj, len);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_truncate(fcinfo: FunctionCallInfo) -> Datum {
    let fd: int32 = PG_GETARG_INT32(fcinfo, 0);
    let len: int32 = PG_GETARG_INT32(fcinfo, 1);

    PreventCommandIfReadOnly(c"lo_truncate()".as_ptr());

    lo_truncate_internal(fd, len as int64);
    Int32GetDatum(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_truncate64(fcinfo: FunctionCallInfo) -> Datum {
    let fd: int32 = PG_GETARG_INT32(fcinfo, 0);
    let len: int64 = PG_GETARG_INT64(fcinfo, 1);

    PreventCommandIfReadOnly(c"lo_truncate64()".as_ptr());

    lo_truncate_internal(fd, len);
    Int32GetDatum(0)
}

/*
 * AtEOXact_LargeObject -
 *		 prepares large objects for transaction commit
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_LargeObject(isCommit: bool) {
    let mut i: c_int;

    if !lo_cleanup_needed {
        return; /* no LO operations in this xact */
    }

    /*
     * Close LO fds and clear cookies array so that LO fds are no longer good.
     * The memory context and resource owner holding them are going away at
     * the end-of-transaction anyway, but on commit, we need to close them to
     * avoid warnings about leaked resources at commit.  On abort we can skip
     * this step.
     */
    if isCommit {
        i = 0;
        while i < cookies_size {
            if !(*cookies.offset(i as isize)).is_null() {
                closeLOfd(i);
            }
            i += 1;
        }
    }

    /* Needn't actually pfree since we're about to zap context */
    cookies = null_mut();
    cookies_size = 0;

    /* Release the LO memory context to prevent permanent memory leaks. */
    if !fscxt.is_null() {
        MemoryContextDelete(fscxt);
    }
    fscxt = null_mut();

    /* Give inv_api.c a chance to clean up, too */
    close_lo_relation(isCommit);

    lo_cleanup_needed = false;
}

/*
 * AtEOSubXact_LargeObject
 *		Take care of large objects at subtransaction commit/abort
 *
 * Reassign LOs created/opened during a committing subtransaction
 * to the parent subtransaction.  On abort, just close them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOSubXact_LargeObject(
    isCommit: bool,
    mySubid: SubTransactionId,
    parentSubid: SubTransactionId,
) {
    let mut i: c_int;

    if fscxt.is_null() {
        /* no LO operations in this xact */
        return;
    }

    i = 0;
    while i < cookies_size {
        let lo: *mut LargeObjectDesc = *cookies.offset(i as isize);

        if !lo.is_null() && (*lo).subid == mySubid {
            if isCommit {
                (*lo).subid = parentSubid;
            } else {
                closeLOfd(i);
            }
        }
        i += 1;
    }
}

/*****************************************************************************
 *	Support routines for this file
 *****************************************************************************/

unsafe fn newLOfd() -> c_int {
    let mut i: c_int;
    let newsize: c_int;

    lo_cleanup_needed = true;
    if fscxt.is_null() {
        fscxt = AllocSetContextCreate(
            TopMemoryContext,
            c"Filesystem",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    }

    /* Try to find a free slot */
    i = 0;
    while i < cookies_size {
        if (*cookies.offset(i as isize)).is_null() {
            return i;
        }
        i += 1;
    }

    /* No free slot, so make the array bigger */
    if cookies_size <= 0 {
        /* First time through, arbitrarily make 64-element array */
        i = 0;
        newsize = 64;
        /* int * size_t, computed in size_t */
        cookies =
            MemoryContextAllocZero(fscxt, (newsize as Size) * size_of::<*mut LargeObjectDesc>())
                as *mut *mut LargeObjectDesc;
    } else {
        /* Double size of array */
        i = cookies_size;
        /*
         * int * int; repalloc0 rejects the array long before the size could
         * wrap, but the multiplication is written as the C computes it.
         */
        newsize = cookies_size.wrapping_mul(2);
        cookies = repalloc0_array(cookies, cookies_size as Size, newsize as Size);
    }
    cookies_size = newsize;

    i
}

unsafe fn closeLOfd(fd: c_int) {
    let lobj: *mut LargeObjectDesc;

    /*
     * Make sure we do not try to free twice if this errors out for some
     * reason.  Better a leak than a crash.
     */
    lobj = *cookies.offset(fd as isize);
    *cookies.offset(fd as isize) = null_mut();

    if !(*lobj).snapshot.is_null() {
        UnregisterSnapshotFromOwner((*lobj).snapshot, TopTransactionResourceOwner);
    }
    inv_close(lobj);
}

/*****************************************************************************
 *	Wrappers oriented toward SQL callers
 *****************************************************************************/

/*
 * Read [offset, offset+nbytes) within LO; when nbytes is -1, read to end.
 */
unsafe fn lo_get_fragment_internal(loOid: Oid, offset: int64, nbytes: int32) -> *mut bytea {
    pg_func!(lo_get_fragment_internal);
    let loDesc: *mut LargeObjectDesc;
    let loSize: int64;
    let result_length: int64;
    #[allow(unused_assignments)]
    let total_read: c_int; /* PG_USED_FOR_ASSERTS_ONLY */
    #[allow(unused_assignments)]
    let mut result: *mut bytea = null_mut();

    lo_cleanup_needed = true;
    loDesc = inv_open(loOid, INV_READ, CurrentMemoryContext);

    /*
     * Compute number of bytes we'll actually read, accommodating nbytes == -1
     * and reads beyond the end of the LO.
     */
    loSize = inv_seek(loDesc, 0, SEEK_END);
    if loSize > offset {
        /* int64 - int64: wraps for an offset far below zero, as in the C */
        if nbytes >= 0 && nbytes as int64 <= loSize.wrapping_sub(offset) {
            result_length = nbytes as int64; /* request is wholly inside LO */
        } else {
            result_length = loSize.wrapping_sub(offset); /* adjust to end of LO */
        }
    } else {
        result_length = 0; /* request is wholly outside LO */
    }

    /*
     * A result_length calculated from loSize may not fit in a size_t.  Check
     * that the size will satisfy this and subsequently-enforced size limits.
     */
    /* int64 against Size: both converted to Size (unsigned long) */
    if result_length as Size > MaxAllocSize - VARHDRSZ as Size {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("large object read request is too large")
        );
    }

    /* result_length is between 0 and MaxAllocSize - VARHDRSZ here */
    result = palloc((VARHDRSZ as int64 + result_length) as Size) as *mut bytea;

    inv_seek(loDesc, offset, SEEK_SET);
    total_read = inv_read(loDesc, VARDATA(result), result_length as c_int);
    Assert!(total_read as int64 == result_length);
    SET_VARSIZE(result, (result_length + VARHDRSZ as int64) as Size);

    inv_close(loDesc);

    result
}

/*
 * Read entire LO
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_get(fcinfo: FunctionCallInfo) -> Datum {
    let loOid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: *mut bytea;

    result = lo_get_fragment_internal(loOid, 0, -1);

    PointerGetDatum(result)
}

/*
 * Read range within LO
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_get_fragment(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(be_lo_get_fragment);
    let loOid: Oid = PG_GETARG_OID(fcinfo, 0);
    let offset: int64 = PG_GETARG_INT64(fcinfo, 1);
    let nbytes: int32 = PG_GETARG_INT32(fcinfo, 2);
    let result: *mut bytea;

    if nbytes < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("requested length cannot be negative")
        );
    }

    result = lo_get_fragment_internal(loOid, offset, nbytes);

    PointerGetDatum(result)
}

/*
 * Create LO with initial contents given by a bytea argument
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_from_bytea(fcinfo: FunctionCallInfo) -> Datum {
    let mut loOid: Oid = PG_GETARG_OID(fcinfo, 0);
    let str: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let loDesc: *mut LargeObjectDesc;
    #[allow(unused_assignments)]
    let written: c_int; /* PG_USED_FOR_ASSERTS_ONLY */

    PreventCommandIfReadOnly(c"lo_from_bytea()".as_ptr());

    lo_cleanup_needed = true;
    loOid = inv_create(loOid);
    loDesc = inv_open(loOid, INV_WRITE, CurrentMemoryContext);
    /* the Size length converted to int by the argument passing */
    written = inv_write(loDesc, VARDATA_ANY(str), VARSIZE_ANY_EXHDR(str) as c_int);
    Assert!(written as Size == VARSIZE_ANY_EXHDR(str));
    inv_close(loDesc);

    ObjectIdGetDatum(loOid)
}

/*
 * Update range within LO
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_lo_put(fcinfo: FunctionCallInfo) -> Datum {
    let loOid: Oid = PG_GETARG_OID(fcinfo, 0);
    let offset: int64 = PG_GETARG_INT64(fcinfo, 1);
    let str: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 2);
    let loDesc: *mut LargeObjectDesc;
    #[allow(unused_assignments)]
    let written: c_int; /* PG_USED_FOR_ASSERTS_ONLY */

    PreventCommandIfReadOnly(c"lo_put()".as_ptr());

    lo_cleanup_needed = true;
    loDesc = inv_open(loOid, INV_WRITE, CurrentMemoryContext);
    inv_seek(loDesc, offset, SEEK_SET);
    /* the Size length converted to int by the argument passing */
    written = inv_write(loDesc, VARDATA_ANY(str), VARSIZE_ANY_EXHDR(str) as c_int);
    Assert!(written as Size == VARSIZE_ANY_EXHDR(str));
    inv_close(loDesc);

    0 as Datum /* PG_RETURN_VOID() */
}

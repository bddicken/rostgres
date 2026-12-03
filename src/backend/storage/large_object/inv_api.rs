/*-------------------------------------------------------------------------
 *
 * inv_api.rs
 *	  routines for manipulating inversion fs large objects. This file
 *	  contains the user-level large object application interface routines.
 *
 *
 * Note: we access pg_largeobject.data using its C struct declaration.
 * This is safe because it immediately follows pageno which is an int4 field,
 * and therefore the data field will always be 4-byte aligned, even if it
 * is in the short 1-byte-header format.  We have to detoast it since it's
 * quite likely to be in compressed or short format.  We also need to check
 * for NULLs, since initdb will mark loid and pageno but not data as NOT NULL.
 *
 * Note: many of these routines leak memory in CurrentMemoryContext, as indeed
 * does most of the backend code.  We expect that CurrentMemoryContext will
 * be a short-lived context.  Data that must persist across function calls
 * is kept either in CacheMemoryContext (the Relation structs) or in the
 * memory context given to inv_open (for LargeObjectDesc structs).
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/large_object/inv_api.rs
 *
 * Ported from inv_api.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{ManuallyDrop, MaybeUninit, align_of, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(close_lo_relation(_));
pg_check_decl!(inv_create(_));
pg_check_decl!(inv_open(_, _, _));
pg_check_decl!(inv_close(_));
pg_check_decl!(inv_drop(_));
pg_check_decl!(inv_seek(_, _, _));
pg_check_decl!(inv_tell(_));
pg_check_decl!(inv_read(_, _, _));
pg_check_decl!(inv_write(_, _, _));
pg_check_decl!(inv_truncate(_, _));

/*
 * GUC: backwards-compatibility flag to suppress LO permission checks
 */
#[unsafe(no_mangle)]
pub static mut lo_compat_privileges: bool = false;

/*
 * All accesses to pg_largeobject and its index make use of a single
 * Relation reference.  To guarantee that the relcache entry remains
 * in the cache, on the first reference inside a subtransaction, we
 * execute a slightly klugy maneuver to assign ownership of the
 * Relation reference to TopTransactionResourceOwner.
 */
static mut lo_heap_r: Relation = null_mut();
static mut lo_index_r: Relation = null_mut();

/*
 * The local of inv_write() and inv_truncate():
 *
 *	union
 *	{
 *		alignas(int32) bytea hdr;
 *		/* this is to make the union big enough for a LO data chunk: */
 *		char		data[LOBLKSIZE + VARHDRSZ];
 *	}			workbuf = {0};
 */
#[repr(C, align(4))]
union workbuf_union {
    hdr: ManuallyDrop<bytea>,
    /* this is to make the union big enough for a LO data chunk: */
    data: [c_char; (LOBLKSIZE + VARHDRSZ) as usize],
}

/* sizeof and alignof as the C compiler gives them (oracle headers) */
const _: () = {
    assert!(size_of::<workbuf_union>() == 2052);
    assert!(align_of::<workbuf_union>() == 4);
};

/*
 * Open pg_largeobject and its index, if not already done in current xact
 */
unsafe fn open_lo_relation() {
    let currentOwner: ResourceOwner;

    if !lo_heap_r.is_null() && !lo_index_r.is_null() {
        return; /* already open in current xact */
    }

    /* Arrange for the top xact to own these relation references */
    currentOwner = CurrentResourceOwner;
    CurrentResourceOwner = TopTransactionResourceOwner;

    /* Use RowExclusiveLock since we might either read or write */
    if lo_heap_r.is_null() {
        lo_heap_r = table_open(LargeObjectRelationId as Oid, RowExclusiveLock);
    }
    if lo_index_r.is_null() {
        lo_index_r = index_open(LargeObjectLOidPNIndexId as Oid, RowExclusiveLock);
    }

    CurrentResourceOwner = currentOwner;
}

/*
 * Clean up at main transaction end
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn close_lo_relation(isCommit: bool) {
    if !lo_heap_r.is_null() || !lo_index_r.is_null() {
        /*
         * Only bother to close if committing; else abort cleanup will handle
         * it
         */
        if isCommit {
            let currentOwner: ResourceOwner;

            currentOwner = CurrentResourceOwner;
            CurrentResourceOwner = TopTransactionResourceOwner;

            if !lo_index_r.is_null() {
                index_close(lo_index_r, NoLock);
            }
            if !lo_heap_r.is_null() {
                table_close(lo_heap_r, NoLock);
            }

            CurrentResourceOwner = currentOwner;
        }
        lo_heap_r = null_mut();
        lo_index_r = null_mut();
    }
}

/*
 * Extract data field from a pg_largeobject tuple, detoasting if needed
 * and verifying that the length is sane.  Returns data pointer (a bytea *),
 * data length, and an indication of whether to pfree the data pointer.
 */
unsafe fn getdatafield(
    tuple: Form_pg_largeobject,
    pdatafield: *mut *mut bytea,
    plen: *mut c_int,
    pfreeit: *mut bool,
) {
    pg_func!(getdatafield);

    let mut datafield: *mut bytea;
    let len: c_int;
    let mut freeit: bool;

    datafield = &raw mut (*tuple).data; /* see note at top of file */
    freeit = false;
    if VARATT_IS_EXTENDED(datafield) {
        datafield = detoast_attr(datafield) as *mut bytea;
        freeit = true;
    }
    len = VARSIZE(datafield).wrapping_sub(VARHDRSZ as Size) as c_int;
    if len < 0 || len > LOBLKSIZE {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "pg_largeobject entry for OID %u, page %d has invalid data field size %d",
                (*tuple).loid,
                (*tuple).pageno,
                len
            )
        );
    }
    *pdatafield = datafield;
    *plen = len;
    *pfreeit = freeit;
}

/*
 *	inv_create -- create a new large object
 *
 *	Arguments:
 *	  lobjId - OID to use for new large object, or InvalidOid to pick one
 *
 *	Returns:
 *	  OID of new object
 *
 * If lobjId is not InvalidOid, then an error occurs if the OID is already
 * in use.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inv_create(lobjId: Oid) -> Oid {
    let lobjId_new: Oid;

    /*
     * Create a new largeobject with empty data pages
     */
    lobjId_new = LargeObjectCreate(lobjId);

    /*
     * dependency on the owner of largeobject
     *
     * Note that LO dependencies are recorded using classId
     * LargeObjectRelationId for backwards-compatibility reasons.  Using
     * LargeObjectMetadataRelationId instead would simplify matters for the
     * backend, but it'd complicate pg_dump and possibly break other clients.
     */
    recordDependencyOnOwner(LargeObjectRelationId as Oid, lobjId_new, GetUserId());

    /* Post creation hook for new large object */
    InvokeObjectPostCreateHook(LargeObjectRelationId as Oid, lobjId_new, 0);

    /*
     * Advance command counter to make new tuple visible to later operations.
     */
    CommandCounterIncrement();

    lobjId_new
}

/*
 *	inv_open -- access an existing large object.
 *
 * Returns a large object descriptor, appropriately filled in.
 * The descriptor and subsidiary data are allocated in the specified
 * memory context, which must be suitably long-lived for the caller's
 * purposes.  If the returned descriptor has a snapshot associated
 * with it, the caller must ensure that it also lives long enough,
 * e.g. by calling RegisterSnapshotOnOwner
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inv_open(
    lobjId: Oid,
    flags: c_int,
    mcxt: MemoryContext,
) -> *mut LargeObjectDesc {
    pg_func!(inv_open);

    let retval: *mut LargeObjectDesc;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut snapshot: Snapshot = null_mut();
    let mut descflags: c_int = 0;

    /*
     * Historically, no difference is made between (INV_WRITE) and (INV_WRITE
     * | INV_READ), the caller being allowed to read the large object
     * descriptor in either case.
     */
    if (flags & INV_WRITE) != 0 {
        descflags |= IFS_WRLOCK | IFS_RDLOCK;
    }
    if (flags & INV_READ) != 0 {
        descflags |= IFS_RDLOCK;
    }

    if descflags == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid flags for opening a large object: %d", flags)
        );
    }

    /* Get snapshot.  If write is requested, use an instantaneous snapshot. */
    if (descflags & IFS_WRLOCK) != 0 {
        snapshot = null_mut();
    } else {
        snapshot = GetActiveSnapshot();
    }

    /* Can't use LargeObjectExists here because we need to specify snapshot */
    if !LargeObjectExistsWithSnapshot(lobjId, snapshot) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("large object %u does not exist", lobjId)
        );
    }

    /* Apply permission checks, again specifying snapshot */
    if (descflags & IFS_RDLOCK) != 0 {
        if !lo_compat_privileges
            && pg_largeobject_aclcheck_snapshot(
                lobjId,
                GetUserId(),
                ACL_SELECT as AclMode,
                snapshot,
            ) != ACLCHECK_OK
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied for large object %u", lobjId)
            );
        }
    }
    if (descflags & IFS_WRLOCK) != 0 {
        if !lo_compat_privileges
            && pg_largeobject_aclcheck_snapshot(
                lobjId,
                GetUserId(),
                ACL_UPDATE as AclMode,
                snapshot,
            ) != ACLCHECK_OK
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied for large object %u", lobjId)
            );
        }
    }

    /* OK to create a descriptor */
    retval = MemoryContextAlloc(mcxt, size_of::<LargeObjectDesc>()) as *mut LargeObjectDesc;
    (*retval).id = lobjId;
    (*retval).offset = 0;
    (*retval).flags = descflags;

    /* caller sets if needed, not used by the functions in this file */
    (*retval).subid = InvalidSubTransactionId;

    /*
     * The snapshot (if any) is just the currently active snapshot.  The
     * caller will replace it with a longer-lived copy if needed.
     */
    (*retval).snapshot = snapshot;

    retval
}

/*
 * Closes a large object descriptor previously made by inv_open(), and
 * releases the long-term memory used by it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inv_close(obj_desc: *mut LargeObjectDesc) {
    Assert!(!obj_desc.is_null());
    pfree(obj_desc as *mut c_void);
}

/*
 * Destroys an existing large object (not to be confused with a descriptor!)
 *
 * Note we expect caller to have done any required permissions check.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inv_drop(lobjId: Oid) -> c_int {
    let mut object = MaybeUninit::<ObjectAddress>::uninit();

    /*
     * Delete any comments and dependencies on the large object
     */
    (*object.as_mut_ptr()).classId = LargeObjectRelationId as Oid;
    (*object.as_mut_ptr()).objectId = lobjId;
    (*object.as_mut_ptr()).objectSubId = 0;
    performDeletion(object.as_ptr(), DROP_CASCADE, 0);

    /*
     * Advance command counter so that tuple removal will be seen by later
     * large-object operations in this transaction.
     */
    CommandCounterIncrement();

    /* For historical reasons, we always return 1 on success. */
    1
}

/*
 * Determine size of a large object
 *
 * NOTE: LOs can contain gaps, just like Unix files.  We actually return
 * the offset of the last byte + 1.
 */
unsafe fn inv_getsize(obj_desc: *mut LargeObjectDesc) -> uint64 {
    pg_func!(inv_getsize);

    let mut lastbyte: uint64 = 0;
    let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let sd: SysScanDesc;
    let tuple: HeapTuple;

    Assert!(!obj_desc.is_null());

    open_lo_relation();

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_largeobject_loid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*obj_desc).id),
    );

    sd = systable_beginscan_ordered(
        lo_heap_r,
        lo_index_r,
        (*obj_desc).snapshot,
        1,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /*
     * Because the pg_largeobject index is on both loid and pageno, but we
     * constrain only loid, a backwards scan should visit all pages of the
     * large object in reverse pageno order.  So, it's sufficient to examine
     * the first valid tuple (== last valid page).
     */
    tuple = systable_getnext_ordered(sd, BackwardScanDirection);
    if HeapTupleIsValid(tuple) {
        let data: Form_pg_largeobject;
        let mut datafield: *mut bytea = null_mut();
        let mut len: c_int = 0;
        let mut pfreeit: bool = false;

        if HeapTupleHasNulls(tuple) {
            /* paranoia */
            elog!(ERROR, "null field found in pg_largeobject");
        }
        data = GETSTRUCT(tuple) as Form_pg_largeobject;
        getdatafield(data, &raw mut datafield, &raw mut len, &raw mut pfreeit);
        lastbyte = ((*data).pageno as uint64)
            .wrapping_mul(LOBLKSIZE as uint64)
            .wrapping_add(len as uint64);
        if pfreeit {
            pfree(datafield as *mut c_void);
        }
    }

    systable_endscan_ordered(sd);

    lastbyte
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inv_seek(
    obj_desc: *mut LargeObjectDesc,
    offset: int64,
    whence: c_int,
) -> int64 {
    pg_func!(inv_seek);

    let newoffset: int64;

    Assert!(!obj_desc.is_null());

    /*
     * We allow seek/tell if you have either read or write permission, so no
     * need for a permission check here.
     */

    /*
     * Note: overflow in the additions is possible, but since we will reject
     * negative results, we don't need any extra test for that.
     */
    match whence {
        SEEK_SET => {
            newoffset = offset;
        }
        SEEK_CUR => {
            /* uint64 + int64 is computed in uint64 */
            newoffset = (*obj_desc).offset.wrapping_add(offset as uint64) as int64;
        }
        SEEK_END => {
            /* uint64 + int64 is computed in uint64 */
            newoffset = inv_getsize(obj_desc).wrapping_add(offset as uint64) as int64;
        }
        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("invalid whence setting: %d", whence)
            );
            /* newoffset = 0;		/* keep compiler quiet */ */
        }
    }

    /*
     * use errmsg_internal here because we don't want to expose INT64_FORMAT
     * in translatable strings; doing better is not worth the trouble
     */
    if newoffset < 0 || newoffset > MAX_LARGE_OBJECT_SIZE {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg_internal!("invalid large object seek target: %lld", newoffset)
        );
    }

    (*obj_desc).offset = newoffset as uint64;
    newoffset
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inv_tell(obj_desc: *mut LargeObjectDesc) -> int64 {
    Assert!(!obj_desc.is_null());

    /*
     * We allow seek/tell if you have either read or write permission, so no
     * need for a permission check here.
     */

    (*obj_desc).offset as int64
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inv_read(
    obj_desc: *mut LargeObjectDesc,
    buf: *mut c_char,
    nbytes: c_int,
) -> c_int {
    pg_func!(inv_read);

    let mut nread: c_int = 0;
    let mut n: int64;
    let mut off: int64;
    let mut len: c_int = 0;
    let pageno: int32 = ((*obj_desc).offset / LOBLKSIZE as uint64) as int32;
    let mut pageoff: uint64;
    let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let sd: SysScanDesc;
    let mut tuple: HeapTuple;

    Assert!(!obj_desc.is_null());
    Assert!(!buf.is_null());

    if ((*obj_desc).flags & IFS_RDLOCK) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied for large object %u", (*obj_desc).id)
        );
    }

    if nbytes <= 0 {
        return 0;
    }

    open_lo_relation();

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_largeobject_loid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*obj_desc).id),
    );

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_largeobject_pageno as AttrNumber,
        BTGreaterEqualStrategyNumber as StrategyNumber,
        F_INT4GE as RegProcedure,
        Int32GetDatum(pageno),
    );

    sd = systable_beginscan_ordered(
        lo_heap_r,
        lo_index_r,
        (*obj_desc).snapshot,
        2,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tuple = systable_getnext_ordered(sd, ForwardScanDirection);
        if tuple.is_null() {
            break;
        }

        let data: Form_pg_largeobject;
        let mut datafield: *mut bytea = null_mut();
        let mut pfreeit: bool = false;

        if HeapTupleHasNulls(tuple) {
            /* paranoia */
            elog!(ERROR, "null field found in pg_largeobject");
        }
        data = GETSTRUCT(tuple) as Form_pg_largeobject;

        /*
         * We expect the indexscan will deliver pages in order.  However,
         * there may be missing pages if the LO contains unwritten "holes". We
         * want missing sections to read out as zeroes.
         */
        pageoff = ((*data).pageno as uint64).wrapping_mul(LOBLKSIZE as uint64);
        if pageoff > (*obj_desc).offset {
            /* uint64 - uint64, converted to int64 */
            n = pageoff.wrapping_sub((*obj_desc).offset) as int64;
            /* int - int, converted to int64 for the comparison */
            n = if n <= nbytes.wrapping_sub(nread) as int64 {
                n
            } else {
                nbytes.wrapping_sub(nread) as int64
            };
            MemSet(buf.offset(nread as isize), 0, n as Size);
            /* int + int64 is computed in int64, then narrowed to int */
            nread = (nread as int64).wrapping_add(n) as c_int;
            /* uint64 += int64 is computed in uint64 */
            (*obj_desc).offset = (*obj_desc).offset.wrapping_add(n as uint64);
        }

        if nread < nbytes {
            Assert!((*obj_desc).offset >= pageoff);
            off = (*obj_desc).offset.wrapping_sub(pageoff) as c_int as int64;
            Assert!(off >= 0 && off < LOBLKSIZE as int64);

            getdatafield(data, &raw mut datafield, &raw mut len, &raw mut pfreeit);
            if len as int64 > off {
                /* int - int64 is computed in int64 */
                n = (len as int64).wrapping_sub(off);
                n = if n <= nbytes.wrapping_sub(nread) as int64 {
                    n
                } else {
                    nbytes.wrapping_sub(nread) as int64
                };
                memcpy(
                    buf.offset(nread as isize) as *mut c_void,
                    VARDATA(datafield).offset(off as isize) as *const c_void,
                    n as usize,
                );
                nread = (nread as int64).wrapping_add(n) as c_int;
                (*obj_desc).offset = (*obj_desc).offset.wrapping_add(n as uint64);
            }
            if pfreeit {
                pfree(datafield as *mut c_void);
            }
        }

        if nread >= nbytes {
            break;
        }
    }

    systable_endscan_ordered(sd);

    nread
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inv_write(
    obj_desc: *mut LargeObjectDesc,
    buf: *const c_char,
    nbytes: c_int,
) -> c_int {
    pg_func!(inv_write);

    let mut nwritten: c_int = 0;
    let mut n: c_int;
    let mut off: c_int;
    let mut len: c_int = 0;
    let mut pageno: int32 = ((*obj_desc).offset / LOBLKSIZE as uint64) as int32;
    let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let sd: SysScanDesc;
    let mut oldtuple: HeapTuple;
    let mut olddata: Form_pg_largeobject;
    let mut neednextpage: bool;
    let mut datafield: *mut bytea = null_mut();
    let mut pfreeit: bool = false;
    let mut workbuf: workbuf_union = MaybeUninit::zeroed().assume_init();
    let workb: *mut c_char = VARDATA(&raw mut workbuf.hdr);
    let mut newtup: HeapTuple;
    let mut values: [Datum; Natts_pg_largeobject as usize] = [0; Natts_pg_largeobject as usize];
    let mut nulls: [bool; Natts_pg_largeobject as usize] = [false; Natts_pg_largeobject as usize];
    let mut replace: [bool; Natts_pg_largeobject as usize] = [false; Natts_pg_largeobject as usize];
    let indstate: CatalogIndexState;

    Assert!(!obj_desc.is_null());
    Assert!(!buf.is_null());

    /* enforce writability because snapshot is probably wrong otherwise */
    if ((*obj_desc).flags & IFS_WRLOCK) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied for large object %u", (*obj_desc).id)
        );
    }

    if nbytes <= 0 {
        return 0;
    }

    /* this addition can't overflow because nbytes is only int32 */
    /* int + uint64 is computed in uint64, and compared with (uint64) int64 */
    if (nbytes as uint64).wrapping_add((*obj_desc).offset) > MAX_LARGE_OBJECT_SIZE as uint64 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid large object write request size: %d", nbytes)
        );
    }

    open_lo_relation();

    indstate = CatalogOpenIndexes(lo_heap_r);

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_largeobject_loid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*obj_desc).id),
    );

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_largeobject_pageno as AttrNumber,
        BTGreaterEqualStrategyNumber as StrategyNumber,
        F_INT4GE as RegProcedure,
        Int32GetDatum(pageno),
    );

    sd = systable_beginscan_ordered(
        lo_heap_r,
        lo_index_r,
        (*obj_desc).snapshot,
        2,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    oldtuple = null_mut();
    olddata = null_mut();
    neednextpage = true;

    while nwritten < nbytes {
        /*
         * If possible, get next pre-existing page of the LO.  We expect the
         * indexscan will deliver these in order --- but there may be holes.
         */
        if neednextpage {
            oldtuple = systable_getnext_ordered(sd, ForwardScanDirection);
            if !oldtuple.is_null() {
                if HeapTupleHasNulls(oldtuple) {
                    /* paranoia */
                    elog!(ERROR, "null field found in pg_largeobject");
                }
                olddata = GETSTRUCT(oldtuple) as Form_pg_largeobject;
                Assert!((*olddata).pageno >= pageno);
            }
            neednextpage = false;
        }

        /*
         * If we have a pre-existing page, see if it is the page we want to
         * write, or a later one.
         */
        if !olddata.is_null() && (*olddata).pageno == pageno {
            /*
             * Update an existing page with fresh data.
             *
             * First, load old data into workbuf
             */
            getdatafield(olddata, &raw mut datafield, &raw mut len, &raw mut pfreeit);
            memcpy(
                workb as *mut c_void,
                VARDATA(datafield) as *const c_void,
                len as usize,
            );
            if pfreeit {
                pfree(datafield as *mut c_void);
            }

            /*
             * Fill any hole
             */
            off = ((*obj_desc).offset % LOBLKSIZE as uint64) as c_int;
            if off > len {
                MemSet(workb.offset(len as isize), 0, (off - len) as Size);
            }

            /*
             * Insert appropriate portion of new data
             */
            n = LOBLKSIZE - off;
            n = if n <= (nbytes - nwritten) {
                n
            } else {
                nbytes - nwritten
            };
            memcpy(
                workb.offset(off as isize) as *mut c_void,
                buf.offset(nwritten as isize) as *const c_void,
                n as usize,
            );
            nwritten += n;
            /* uint64 += int is computed in uint64 */
            (*obj_desc).offset = (*obj_desc).offset.wrapping_add(n as uint64);
            off += n;
            /* compute valid length of new page */
            len = if len >= off { len } else { off };
            SET_VARSIZE(&raw mut workbuf.hdr, (len + VARHDRSZ) as Size);

            /*
             * Form and insert updated tuple
             */
            memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
            memset(
                nulls.as_mut_ptr() as *mut c_void,
                false as c_int,
                size_of_val(&nulls),
            );
            memset(
                replace.as_mut_ptr() as *mut c_void,
                false as c_int,
                size_of_val(&replace),
            );
            values[(Anum_pg_largeobject_data - 1) as usize] = PointerGetDatum(&raw const workbuf);
            replace[(Anum_pg_largeobject_data - 1) as usize] = true;
            newtup = heap_modify_tuple(
                oldtuple,
                RelationGetDescr(lo_heap_r),
                values.as_ptr(),
                nulls.as_ptr(),
                replace.as_ptr(),
            );
            CatalogTupleUpdateWithInfo(lo_heap_r, &raw mut (*newtup).t_self, newtup, indstate);
            heap_freetuple(newtup);

            /*
             * We're done with this old page.
             */
            oldtuple = null_mut();
            olddata = null_mut();
            neednextpage = true;
        } else {
            /*
             * Write a brand new page.
             *
             * First, fill any hole
             */
            off = ((*obj_desc).offset % LOBLKSIZE as uint64) as c_int;
            if off > 0 {
                MemSet(workb, 0, off as Size);
            }

            /*
             * Insert appropriate portion of new data
             */
            n = LOBLKSIZE - off;
            n = if n <= (nbytes - nwritten) {
                n
            } else {
                nbytes - nwritten
            };
            memcpy(
                workb.offset(off as isize) as *mut c_void,
                buf.offset(nwritten as isize) as *const c_void,
                n as usize,
            );
            nwritten += n;
            (*obj_desc).offset = (*obj_desc).offset.wrapping_add(n as uint64);
            /* compute valid length of new page */
            len = off + n;
            SET_VARSIZE(&raw mut workbuf.hdr, (len + VARHDRSZ) as Size);

            /*
             * Form and insert updated tuple
             */
            memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
            memset(
                nulls.as_mut_ptr() as *mut c_void,
                false as c_int,
                size_of_val(&nulls),
            );
            values[(Anum_pg_largeobject_loid - 1) as usize] = ObjectIdGetDatum((*obj_desc).id);
            values[(Anum_pg_largeobject_pageno - 1) as usize] = Int32GetDatum(pageno);
            values[(Anum_pg_largeobject_data - 1) as usize] = PointerGetDatum(&raw const workbuf);
            newtup = heap_form_tuple((*lo_heap_r).rd_att, values.as_ptr(), nulls.as_ptr());
            CatalogTupleInsertWithInfo(lo_heap_r, newtup, indstate);
            heap_freetuple(newtup);
        }
        pageno = pageno.wrapping_add(1);
    }

    systable_endscan_ordered(sd);

    CatalogCloseIndexes(indstate);

    /*
     * Advance command counter so that my tuple updates will be seen by later
     * large-object operations in this transaction.
     */
    CommandCounterIncrement();

    nwritten
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inv_truncate(obj_desc: *mut LargeObjectDesc, len: int64) {
    pg_func!(inv_truncate);

    let pageno: int32 = (len / LOBLKSIZE as int64) as int32;
    let off: int32;
    let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let sd: SysScanDesc;
    let mut oldtuple: HeapTuple;
    let mut olddata: Form_pg_largeobject;
    let mut workbuf: workbuf_union = MaybeUninit::zeroed().assume_init();
    let workb: *mut c_char = VARDATA(&raw mut workbuf.hdr);
    let newtup: HeapTuple;
    let mut values: [Datum; Natts_pg_largeobject as usize] = [0; Natts_pg_largeobject as usize];
    let mut nulls: [bool; Natts_pg_largeobject as usize] = [false; Natts_pg_largeobject as usize];
    let mut replace: [bool; Natts_pg_largeobject as usize] = [false; Natts_pg_largeobject as usize];
    let indstate: CatalogIndexState;

    Assert!(!obj_desc.is_null());

    /* enforce writability because snapshot is probably wrong otherwise */
    if ((*obj_desc).flags & IFS_WRLOCK) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied for large object %u", (*obj_desc).id)
        );
    }

    /*
     * use errmsg_internal here because we don't want to expose INT64_FORMAT
     * in translatable strings; doing better is not worth the trouble
     */
    if len < 0 || len > MAX_LARGE_OBJECT_SIZE {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg_internal!("invalid large object truncation target: %lld", len)
        );
    }

    open_lo_relation();

    indstate = CatalogOpenIndexes(lo_heap_r);

    /*
     * Set up to find all pages with desired loid and pageno >= target
     */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_largeobject_loid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*obj_desc).id),
    );

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_largeobject_pageno as AttrNumber,
        BTGreaterEqualStrategyNumber as StrategyNumber,
        F_INT4GE as RegProcedure,
        Int32GetDatum(pageno),
    );

    sd = systable_beginscan_ordered(
        lo_heap_r,
        lo_index_r,
        (*obj_desc).snapshot,
        2,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /*
     * If possible, get the page the truncation point is in. The truncation
     * point may be beyond the end of the LO or in a hole.
     */
    olddata = null_mut();
    oldtuple = systable_getnext_ordered(sd, ForwardScanDirection);
    if !oldtuple.is_null() {
        if HeapTupleHasNulls(oldtuple) {
            /* paranoia */
            elog!(ERROR, "null field found in pg_largeobject");
        }
        olddata = GETSTRUCT(oldtuple) as Form_pg_largeobject;
        Assert!((*olddata).pageno >= pageno);
    }

    /*
     * If we found the page of the truncation point we need to truncate the
     * data in it.  Otherwise if we're in a hole, we need to create a page to
     * mark the end of data.
     */
    if !olddata.is_null() && (*olddata).pageno == pageno {
        /* First, load old data into workbuf */
        let mut datafield: *mut bytea = null_mut();
        let mut pagelen: c_int = 0;
        let mut pfreeit: bool = false;

        getdatafield(
            olddata,
            &raw mut datafield,
            &raw mut pagelen,
            &raw mut pfreeit,
        );
        memcpy(
            workb as *mut c_void,
            VARDATA(datafield) as *const c_void,
            pagelen as usize,
        );
        if pfreeit {
            pfree(datafield as *mut c_void);
        }

        /*
         * Fill any hole
         */
        off = (len % LOBLKSIZE as int64) as int32;
        if off > pagelen {
            MemSet(workb.offset(pagelen as isize), 0, (off - pagelen) as Size);
        }

        /* compute length of new page */
        SET_VARSIZE(&raw mut workbuf.hdr, (off + VARHDRSZ) as Size);

        /*
         * Form and insert updated tuple
         */
        memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
        memset(
            nulls.as_mut_ptr() as *mut c_void,
            false as c_int,
            size_of_val(&nulls),
        );
        memset(
            replace.as_mut_ptr() as *mut c_void,
            false as c_int,
            size_of_val(&replace),
        );
        values[(Anum_pg_largeobject_data - 1) as usize] = PointerGetDatum(&raw const workbuf);
        replace[(Anum_pg_largeobject_data - 1) as usize] = true;
        newtup = heap_modify_tuple(
            oldtuple,
            RelationGetDescr(lo_heap_r),
            values.as_ptr(),
            nulls.as_ptr(),
            replace.as_ptr(),
        );
        CatalogTupleUpdateWithInfo(lo_heap_r, &raw mut (*newtup).t_self, newtup, indstate);
        heap_freetuple(newtup);
    } else {
        /*
         * If the first page we found was after the truncation point, we're in
         * a hole that we'll fill, but we need to delete the later page
         * because the loop below won't visit it again.
         */
        if !olddata.is_null() {
            Assert!((*olddata).pageno > pageno);
            CatalogTupleDelete(lo_heap_r, &raw mut (*oldtuple).t_self);
        }

        /*
         * Write a brand new page.
         *
         * Fill the hole up to the truncation point
         */
        off = (len % LOBLKSIZE as int64) as int32;
        if off > 0 {
            MemSet(workb, 0, off as Size);
        }

        /* compute length of new page */
        SET_VARSIZE(&raw mut workbuf.hdr, (off + VARHDRSZ) as Size);

        /*
         * Form and insert new tuple
         */
        memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
        memset(
            nulls.as_mut_ptr() as *mut c_void,
            false as c_int,
            size_of_val(&nulls),
        );
        values[(Anum_pg_largeobject_loid - 1) as usize] = ObjectIdGetDatum((*obj_desc).id);
        values[(Anum_pg_largeobject_pageno - 1) as usize] = Int32GetDatum(pageno);
        values[(Anum_pg_largeobject_data - 1) as usize] = PointerGetDatum(&raw const workbuf);
        newtup = heap_form_tuple((*lo_heap_r).rd_att, values.as_ptr(), nulls.as_ptr());
        CatalogTupleInsertWithInfo(lo_heap_r, newtup, indstate);
        heap_freetuple(newtup);
    }

    /*
     * Delete any pages after the truncation point.  If the initial search
     * didn't find a page, then of course there's nothing more to do.
     */
    if !olddata.is_null() {
        loop {
            oldtuple = systable_getnext_ordered(sd, ForwardScanDirection);
            if oldtuple.is_null() {
                break;
            }
            CatalogTupleDelete(lo_heap_r, &raw mut (*oldtuple).t_self);
        }
    }

    systable_endscan_ordered(sd);

    CatalogCloseIndexes(indstate);

    /*
     * Advance command counter so that tuple updates will be seen by later
     * large-object operations in this transaction.
     */
    CommandCounterIncrement();
}

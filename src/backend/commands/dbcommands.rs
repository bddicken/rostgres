/*-------------------------------------------------------------------------
 *
 * dbcommands.rs
 *		Database management commands (create/drop database).
 *
 * Note: database creation/destruction commands use exclusive locks on
 * the database objects (as expressed by LockSharedObject()) to avoid
 * stepping on each others' toes.  Formerly we used table-level locks
 * on pg_database, but that's too coarse-grained.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/dbcommands.rs
 *
 * Ported from dbcommands.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use core::mem::{MaybeUninit, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{EEXIST, ENOENT, ENOSPC, S_ISDIR, errno, strcmp, strlen, strpbrk, strstr};
use pg_sys::*;

pg_check_decl!(createdb(_, _));
pg_check_decl!(dropdb(_, _, _));
pg_check_decl!(DropDatabase(_, _));
pg_check_decl!(RenameDatabase(_, _));
pg_check_decl!(AlterDatabase(_, _, _));
pg_check_decl!(AlterDatabaseRefreshColl(_));
pg_check_decl!(AlterDatabaseSet(_));
pg_check_decl!(AlterDatabaseOwner(_, _));
pg_check_decl!(have_createdb_privilege());
pg_check_decl!(check_encoding_locale_matches(_, _, _));
pg_check_decl!(pg_database_collation_actual_version(_));
pg_check_decl!(get_database_oid(_, _));
pg_check_decl!(database_is_invalid_form(_));
pg_check_decl!(database_is_invalid_oid(_));
pg_check_decl!(dbase_redo(_));

/*
 * Create database strategy.
 *
 * CREATEDB_WAL_LOG will copy the database at the block level and WAL log each
 * copied block.
 *
 * CREATEDB_FILE_COPY will simply perform a file system level copy of the
 * database and log a single record for each tablespace copied. To make this
 * safe, it also triggers checkpoints before and after the operation.
 */
/* typedef enum CreateDBStrategy: an enum, unsigned int as bindgen gives one */
type CreateDBStrategy = c_uint;
const CREATEDB_WAL_LOG: CreateDBStrategy = 0;
const CREATEDB_FILE_COPY: CreateDBStrategy = 1;

#[repr(C)]
#[derive(Copy, Clone)]
struct createdb_failure_params {
    src_dboid: Oid,             /* source (template) DB */
    dest_dboid: Oid,            /* DB we are trying to create */
    strategy: CreateDBStrategy, /* create db strategy */
}

#[repr(C)]
#[derive(Copy, Clone)]
struct movedb_failure_params {
    dest_dboid: Oid, /* DB we are trying to move */
    dest_tsoid: Oid, /* tablespace we are trying to move to */
}

/*
 * Information about a relation to be copied when creating a database.
 */
#[repr(C)]
#[derive(Copy, Clone)]
struct CreateDBRelInfo {
    rlocator: RelFileLocator, /* physical relation identifier */
    reloid: Oid,              /* relation oid */
    permanent: bool,          /* relation is permanent or unlogged */
}

/* Layouts, from the C compiled against the oracle's headers */
const _: () = {
    use core::mem::{align_of, offset_of};
    assert!(size_of::<createdb_failure_params>() == 12);
    assert!(align_of::<createdb_failure_params>() == 4);
    assert!(offset_of!(createdb_failure_params, src_dboid) == 0);
    assert!(offset_of!(createdb_failure_params, dest_dboid) == 4);
    assert!(offset_of!(createdb_failure_params, strategy) == 8);
    assert!(size_of::<movedb_failure_params>() == 8);
    assert!(align_of::<movedb_failure_params>() == 4);
    assert!(offset_of!(movedb_failure_params, dest_dboid) == 0);
    assert!(offset_of!(movedb_failure_params, dest_tsoid) == 4);
    assert!(size_of::<CreateDBRelInfo>() == 20);
    assert!(align_of::<CreateDBRelInfo>() == 4);
    assert!(offset_of!(CreateDBRelInfo, rlocator) == 0);
    assert!(offset_of!(CreateDBRelInfo, reloid) == 12);
    assert!(offset_of!(CreateDBRelInfo, permanent) == 16);
    /* the WAL records of commands/dbcommands_xlog.h */
    assert!(size_of::<xl_dbase_create_file_copy_rec>() == 16);
    assert!(offset_of!(xl_dbase_create_file_copy_rec, db_id) == 0);
    assert!(offset_of!(xl_dbase_create_file_copy_rec, tablespace_id) == 4);
    assert!(offset_of!(xl_dbase_create_file_copy_rec, src_db_id) == 8);
    assert!(offset_of!(xl_dbase_create_file_copy_rec, src_tablespace_id) == 12);
    assert!(size_of::<xl_dbase_create_wal_log_rec>() == 8);
    assert!(offset_of!(xl_dbase_create_wal_log_rec, db_id) == 0);
    assert!(offset_of!(xl_dbase_create_wal_log_rec, tablespace_id) == 4);
    assert!(size_of::<xl_dbase_drop_rec>() == 8);
    assert!(offset_of!(xl_dbase_drop_rec, db_id) == 0);
    assert!(offset_of!(xl_dbase_drop_rec, ntablespaces) == 4);
    assert!(offset_of!(xl_dbase_drop_rec, tablespace_ids) == 8);
    assert!(MinSizeOfDbaseDropRec == 8);
    assert!(XLOG_DBASE_CREATE_FILE_COPY == 0x00);
    assert!(XLOG_DBASE_CREATE_WAL_LOG == 0x10);
    assert!(XLOG_DBASE_DROP == 0x20);
};

/* non-export function prototypes (the C declares them here) */

/*
 * Create a new database using the WAL_LOG strategy.
 *
 * Each copied block is separately written to the write-ahead log.
 */
unsafe fn CreateDatabaseUsingWalLog(src_dboid: Oid, dst_dboid: Oid, src_tsid: Oid, dst_tsid: Oid) {
    let srcpath: *mut c_char;
    let dstpath: *mut c_char;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut rlocatorlist: *mut List = null_mut();
    let mut cell: *mut ListCell;
    let mut srcrelid: LockRelId = zeroed(); /* uninitialized in the C */
    let mut dstrelid: LockRelId = zeroed(); /* uninitialized in the C */
    let mut srcrlocator: RelFileLocator;
    let mut dstrlocator: RelFileLocator = zeroed(); /* uninitialized in the C */
    let mut relinfo: *mut CreateDBRelInfo;

    /* Get source and destination database paths. */
    srcpath = GetDatabasePath(src_dboid, src_tsid);
    dstpath = GetDatabasePath(dst_dboid, dst_tsid);

    /* Create database directory and write PG_VERSION file. */
    CreateDirAndVersionFile(dstpath, dst_dboid, dst_tsid, false);

    /* Copy relmap file from source database to the destination database. */
    RelationMapCopy(dst_dboid, dst_tsid, srcpath, dstpath);

    /* Get list of relfilelocators to copy from the source database. */
    rlocatorlist = ScanSourceDatabasePgClass(src_tsid, src_dboid, srcpath);
    Assert!(rlocatorlist != NIL);

    /*
     * Database IDs will be the same for all relations so set them before
     * entering the loop.
     */
    srcrelid.dbId = src_dboid;
    dstrelid.dbId = dst_dboid;

    /* Loop over our list of relfilelocators and copy each one. */
    foreach!(cell, rlocatorlist, {
        relinfo = *lfirst(cell) as *mut CreateDBRelInfo;
        srcrlocator = (*relinfo).rlocator;

        /*
         * If the relation is from the source db's default tablespace then we
         * need to create it in the destination db's default tablespace.
         * Otherwise, we need to create in the same tablespace as it is in the
         * source database.
         */
        if srcrlocator.spcOid == src_tsid {
            dstrlocator.spcOid = dst_tsid;
        } else {
            dstrlocator.spcOid = srcrlocator.spcOid;
        }

        dstrlocator.dbOid = dst_dboid;
        dstrlocator.relNumber = srcrlocator.relNumber;

        /*
         * Acquire locks on source and target relations before copying.
         *
         * We typically do not read relation data into shared_buffers without
         * holding a relation lock. It's unclear what could go wrong if we
         * skipped it in this case, because nobody can be modifying either the
         * source or destination database at this point, and we have locks on
         * both databases, too, but let's take the conservative route.
         */
        /* dstrelid.relId = srcrelid.relId = relinfo->reloid; */
        srcrelid.relId = (*relinfo).reloid;
        dstrelid.relId = srcrelid.relId;
        LockRelationId(&raw mut srcrelid, AccessShareLock as LOCKMODE);
        LockRelationId(&raw mut dstrelid, AccessShareLock as LOCKMODE);

        /* Copy relation storage from source to the destination. */
        CreateAndCopyRelationData(srcrlocator, dstrlocator, (*relinfo).permanent);

        /* Release the relation locks. */
        UnlockRelationId(&raw mut srcrelid, AccessShareLock as LOCKMODE);
        UnlockRelationId(&raw mut dstrelid, AccessShareLock as LOCKMODE);
    });

    pfree(srcpath as *mut c_void);
    pfree(dstpath as *mut c_void);
    list_free_deep(rlocatorlist);
}

/*
 * Scan the pg_class table in the source database to identify the relations
 * that need to be copied to the destination database.
 *
 * This is an exception to the usual rule that cross-database access is
 * not possible. We can make it work here because we know that there are no
 * connections to the source database and (since there can't be prepared
 * transactions touching that database) no in-doubt tuples either. This
 * means that we don't need to worry about pruning removing anything from
 * under us, and we don't need to be too picky about our snapshot either.
 * As long as it sees all previously-committed XIDs as committed and all
 * aborted XIDs as aborted, we should be fine: nothing else is possible
 * here.
 *
 * We can't rely on the relcache for anything here, because that only knows
 * about the database to which we are connected, and can't handle access to
 * other databases. That also means we can't rely on the heap scan
 * infrastructure, which would be a bad idea anyway since it might try
 * to do things like HOT pruning which we definitely can't do safely in
 * a database to which we're not even connected.
 */
unsafe fn ScanSourceDatabasePgClass(tbid: Oid, dbid: Oid, srcpath: *mut c_char) -> *mut List {
    let mut rlocator: RelFileLocator = zeroed(); /* uninitialized in the C */
    let nblocks: BlockNumber;
    let mut blkno: BlockNumber;
    let mut buf: Buffer;
    let relfilenumber: RelFileNumber;
    let mut page: Page;
    let mut rlocatorlist: *mut List = NIL;
    let mut relid: LockRelId = zeroed(); /* uninitialized in the C */
    let snapshot: Snapshot;
    let smgr: SMgrRelation;
    let bstrategy: BufferAccessStrategy;

    /* Get pg_class relfilenumber. */
    relfilenumber = RelationMapOidToFilenumberForDatabase(srcpath, RelationRelationId as Oid);

    /* Don't read data into shared_buffers without holding a relation lock. */
    relid.dbId = dbid;
    relid.relId = RelationRelationId as Oid;
    LockRelationId(&raw mut relid, AccessShareLock as LOCKMODE);

    /* Prepare a RelFileLocator for the pg_class relation. */
    rlocator.spcOid = tbid;
    rlocator.dbOid = dbid;
    rlocator.relNumber = relfilenumber;

    smgr = smgropen(rlocator, INVALID_PROC_NUMBER as ProcNumber);
    nblocks = smgrnblocks(smgr, MAIN_FORKNUM);
    smgrclose(smgr);

    /* Use a buffer access strategy since this is a bulk read operation. */
    bstrategy = GetAccessStrategy(BAS_BULKREAD);

    /*
     * As explained in the function header comments, we need a snapshot that
     * will see all committed transactions as committed, and our transaction
     * snapshot - or the active snapshot - might not be new enough for that,
     * but the return value of GetLatestSnapshot() should work fine.
     */
    snapshot = RegisterSnapshot(GetLatestSnapshot());

    /* Process the relation block by block. */
    blkno = 0;
    while blkno < nblocks {
        CHECK_FOR_INTERRUPTS();

        buf = ReadBufferWithoutRelcache(rlocator, MAIN_FORKNUM, blkno, RBM_NORMAL, bstrategy, true);

        LockBuffer(buf, BUFFER_LOCK_SHARE);
        page = BufferGetPage(buf);
        if PageIsNew(page) || PageIsEmpty(page) {
            UnlockReleaseBuffer(buf);
            blkno += 1;
            continue;
        }

        /* Append relevant pg_class tuples for current page to rlocatorlist. */
        rlocatorlist =
            ScanSourceDatabasePgClassPage(page, buf, tbid, dbid, srcpath, rlocatorlist, snapshot);

        UnlockReleaseBuffer(buf);
        blkno += 1;
    }
    UnregisterSnapshot(snapshot);

    /* Release relation lock. */
    UnlockRelationId(&raw mut relid, AccessShareLock as LOCKMODE);

    rlocatorlist
}

/*
 * Scan one page of the source database's pg_class relation and add relevant
 * entries to rlocatorlist. The return value is the updated list.
 */
unsafe fn ScanSourceDatabasePgClassPage(
    page: Page,
    buf: Buffer,
    tbid: Oid,
    dbid: Oid,
    srcpath: *mut c_char,
    mut rlocatorlist: *mut List,
    snapshot: Snapshot,
) -> *mut List {
    let blkno: BlockNumber = BufferGetBlockNumber(buf);
    let mut offnum: OffsetNumber;
    let maxoff: OffsetNumber;
    let mut tuple: HeapTupleData = zeroed(); /* uninitialized in the C */

    maxoff = PageGetMaxOffsetNumber(page);

    /* Loop over offsets. */
    offnum = FirstOffsetNumber;
    while offnum <= maxoff {
        let itemid: ItemId;

        itemid = PageGetItemId(page, offnum);

        /* Nothing to do if slot is empty or already dead. */
        if !ItemIdIsUsed(itemid) || ItemIdIsDead(itemid) || ItemIdIsRedirected(itemid) {
            offnum = OffsetNumberNext(offnum);
            continue;
        }

        Assert!(ItemIdIsNormal(itemid));
        ItemPointerSet(&raw mut tuple.t_self, blkno, offnum);

        /* Initialize a HeapTupleData structure. */
        tuple.t_data = PageGetItem(page, itemid) as HeapTupleHeader;
        tuple.t_len = ItemIdGetLength(itemid) as uint32;
        tuple.t_tableOid = RelationRelationId as Oid;

        /* Skip tuples that are not visible to this snapshot. */
        if HeapTupleSatisfiesVisibility(&raw mut tuple, snapshot, buf) {
            let relinfo: *mut CreateDBRelInfo;

            /*
             * ScanSourceDatabasePgClassTuple is in charge of constructing a
             * CreateDBRelInfo object for this tuple, but can also decide that
             * this tuple isn't something we need to copy. If we do need to
             * copy the relation, add it to the list.
             */
            relinfo = ScanSourceDatabasePgClassTuple(&raw mut tuple, tbid, dbid, srcpath);
            if !relinfo.is_null() {
                rlocatorlist = lappend(rlocatorlist, relinfo as *mut c_void);
            }
        }
        offnum = OffsetNumberNext(offnum);
    }

    rlocatorlist
}

/*
 * Decide whether a certain pg_class tuple represents something that
 * needs to be copied from the source database to the destination database,
 * and if so, construct a CreateDBRelInfo for it.
 *
 * Visibility checks are handled by the caller, so our job here is just
 * to assess the data stored in the tuple.
 */
unsafe fn ScanSourceDatabasePgClassTuple(
    tuple: *mut HeapTupleData,
    tbid: Oid,
    dbid: Oid,
    srcpath: *mut c_char,
) -> *mut CreateDBRelInfo {
    pg_func!(ScanSourceDatabasePgClassTuple);

    let relinfo: *mut CreateDBRelInfo;
    let classForm: Form_pg_class;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut relfilenumber: RelFileNumber = InvalidRelFileNumber;

    classForm = GETSTRUCT(tuple) as Form_pg_class;

    /*
     * Return NULL if this object does not need to be copied.
     *
     * Shared objects don't need to be copied, because they are shared.
     * Objects without storage can't be copied, because there's nothing to
     * copy. Temporary relations don't need to be copied either, because they
     * are inaccessible outside of the session that created them, which must
     * be gone already, and couldn't connect to a different database if it
     * still existed. autovacuum will eventually remove the pg_class entries
     * as well.
     */
    if (*classForm).reltablespace == GLOBALTABLESPACE_OID as Oid
        || !RELKIND_HAS_STORAGE((*classForm).relkind)
        || (*classForm).relpersistence as c_int == RELPERSISTENCE_TEMP as c_int
    {
        return null_mut();
    }

    /*
     * If relfilenumber is valid then directly use it.  Otherwise, consult the
     * relmap.
     */
    if RelFileNumberIsValid((*classForm).relfilenode) {
        relfilenumber = (*classForm).relfilenode;
    } else {
        relfilenumber = RelationMapOidToFilenumberForDatabase(srcpath, (*classForm).oid);
    }

    /* We must have a valid relfilenumber. */
    if !RelFileNumberIsValid(relfilenumber) {
        elog!(
            ERROR,
            "relation with OID %u does not have a valid relfilenumber",
            (*classForm).oid
        );
    }

    /* Prepare a rel info element and add it to the list. */
    relinfo = palloc_object::<CreateDBRelInfo>();
    if OidIsValid((*classForm).reltablespace) {
        (*relinfo).rlocator.spcOid = (*classForm).reltablespace;
    } else {
        (*relinfo).rlocator.spcOid = tbid;
    }

    (*relinfo).rlocator.dbOid = dbid;
    (*relinfo).rlocator.relNumber = relfilenumber;
    (*relinfo).reloid = (*classForm).oid;

    /* Temporary relations were rejected above. */
    Assert!((*classForm).relpersistence as c_int != RELPERSISTENCE_TEMP as c_int);
    (*relinfo).permanent =
        (*classForm).relpersistence as c_int == RELPERSISTENCE_PERMANENT as c_int;

    relinfo
}

/*
 * Create database directory and write out the PG_VERSION file in the database
 * path.  If isRedo is true, it's okay for the database directory to exist
 * already.
 */
unsafe fn CreateDirAndVersionFile(dbpath: *mut c_char, dbid: Oid, tsid: Oid, isRedo: bool) {
    pg_func!(CreateDirAndVersionFile);

    let mut fd: c_int;
    let nbytes: c_int;
    /* uninitialized in the C */
    let mut versionfile: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    /* uninitialized in the C */
    let mut buf: [c_char; 16] = [0; 16];

    /*
     * Note that we don't have to copy version data from the source database;
     * there's only one legal value.
     */
    sprintf!(buf.as_mut_ptr(), "%s\n", PG_MAJORVERSION.as_ptr());
    /* size_t + int is computed in size_t, then assigned to int */
    nbytes = strlen(PG_MAJORVERSION.as_ptr()).wrapping_add(1) as c_int;

    /* Create database directory. */
    if MakePGDirectory(dbpath) < 0 {
        /* Failure other than already exists or not in WAL replay? */
        if *errno() != EEXIST || !isRedo {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not create directory \"%s\": %m", dbpath)
            );
        }
    }

    /*
     * Create PG_VERSION file in the database path.  If the file already
     * exists and we are in WAL replay then try again to open it in write
     * mode.
     */
    snprintf!(
        versionfile.as_mut_ptr(),
        size_of::<[c_char; MAXPGPATH as usize]>(),
        "%s/%s",
        dbpath,
        c"PG_VERSION".as_ptr()
    );

    fd = OpenTransientFile(
        versionfile.as_ptr(),
        O_WRONLY | O_CREAT | O_EXCL | PG_BINARY,
    );
    if fd < 0 && *errno() == EEXIST && isRedo {
        fd = OpenTransientFile(versionfile.as_ptr(), O_WRONLY | O_TRUNC | PG_BINARY);
    }

    if fd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not create file \"%s\": %m", versionfile.as_ptr())
        );
    }

    /* Write PG_MAJORVERSION in the PG_VERSION file. */
    pgstat_report_wait_start(WAIT_EVENT_VERSION_FILE_WRITE);
    *errno() = 0;
    /* nbytes, an int, is converted to the size_t parameter */
    if write(fd, buf.as_ptr() as *const c_void, nbytes as usize) as c_int != nbytes {
        /* If write didn't set errno, assume problem is no disk space. */
        if *errno() == 0 {
            *errno() = ENOSPC;
        }
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not write to file \"%s\": %m", versionfile.as_ptr())
        );
    }
    pgstat_report_wait_end();

    pgstat_report_wait_start(WAIT_EVENT_VERSION_FILE_SYNC);
    if pg_fsync(fd) != 0 {
        ereport!(
            data_sync_elevel(ERROR),
            errcode_for_file_access(),
            errmsg!("could not fsync file \"%s\": %m", versionfile.as_ptr())
        );
    }
    fsync_fname(dbpath, true);
    pgstat_report_wait_end();

    /* Close the version file. */
    CloseTransientFile(fd);

    /* If we are not in WAL replay then write the WAL. */
    if !isRedo {
        let mut xlrec = MaybeUninit::<xl_dbase_create_wal_log_rec>::uninit();

        START_CRIT_SECTION();

        (*xlrec.as_mut_ptr()).db_id = dbid;
        (*xlrec.as_mut_ptr()).tablespace_id = tsid;

        XLogBeginInsert();
        XLogRegisterData(
            xlrec.as_ptr() as *const c_void,
            size_of::<xl_dbase_create_wal_log_rec>() as uint32,
        );

        let _ = XLogInsert(RM_DBASE_ID as RmgrId, XLOG_DBASE_CREATE_WAL_LOG as uint8);

        END_CRIT_SECTION();
    }
}

/*
 * Create a new database using the FILE_COPY strategy.
 *
 * Copy each tablespace at the filesystem level, and log a single WAL record
 * for each tablespace copied.  This requires a checkpoint before and after the
 * copy, which may be expensive, but it does greatly reduce WAL generation
 * if the copied database is large.
 */
unsafe fn CreateDatabaseUsingFileCopy(
    src_dboid: Oid,
    dst_dboid: Oid,
    src_tsid: Oid,
    dst_tsid: Oid,
) {
    let scan: TableScanDesc;
    let rel: Relation;
    let mut tuple: HeapTuple;

    /*
     * Force a checkpoint before starting the copy. This will force all dirty
     * buffers, including those of unlogged tables, out to disk, to ensure
     * source database is up-to-date on disk for the copy.
     * FlushDatabaseBuffers() would suffice for that, but we also want to
     * process any pending unlink requests. Otherwise, if a checkpoint
     * happened while we're copying files, a file might be deleted just when
     * we're about to copy it, causing the lstat() call in copydir() to fail
     * with ENOENT.
     *
     * In binary upgrade mode, we can skip this checkpoint because pg_upgrade
     * is careful to ensure that template0 is fully written to disk prior to
     * any CREATE DATABASE commands.
     */
    if !IsBinaryUpgrade {
        RequestCheckpoint(
            CHECKPOINT_FAST | CHECKPOINT_FORCE | CHECKPOINT_WAIT | CHECKPOINT_FLUSH_UNLOGGED,
        );
    }

    /*
     * Iterate through all tablespaces of the template database, and copy each
     * one to the new database.
     */
    rel = table_open(TableSpaceRelationId as Oid, AccessShareLock as LOCKMODE);
    scan = table_beginscan_catalog(rel, 0, null_mut());
    loop {
        tuple = heap_getnext(scan, ForwardScanDirection);
        if tuple.is_null() {
            break;
        }
        let spaceform: Form_pg_tablespace = GETSTRUCT(tuple) as Form_pg_tablespace;
        let srctablespace: Oid = (*spaceform).oid;
        let dsttablespace: Oid;
        let srcpath: *mut c_char;
        let dstpath: *mut c_char;
        let mut st = MaybeUninit::<stat>::uninit();

        /* No need to copy global tablespace */
        if srctablespace == GLOBALTABLESPACE_OID as Oid {
            continue;
        }

        srcpath = GetDatabasePath(src_dboid, srctablespace);

        if stat(srcpath, st.as_mut_ptr()) < 0
            || S_ISDIR((*st.as_ptr()).st_mode) == 0
            || directory_is_empty(srcpath)
        {
            /* Assume we can ignore it */
            pfree(srcpath as *mut c_void);
            continue;
        }

        if srctablespace == src_tsid {
            dsttablespace = dst_tsid;
        } else {
            dsttablespace = srctablespace;
        }

        dstpath = GetDatabasePath(dst_dboid, dsttablespace);

        /*
         * Copy this subdirectory to the new location
         *
         * We don't need to copy subdirectories
         */
        copydir(srcpath, dstpath, false);

        /* Record the filesystem change in XLOG */
        {
            let mut xlrec = MaybeUninit::<xl_dbase_create_file_copy_rec>::uninit();

            (*xlrec.as_mut_ptr()).db_id = dst_dboid;
            (*xlrec.as_mut_ptr()).tablespace_id = dsttablespace;
            (*xlrec.as_mut_ptr()).src_db_id = src_dboid;
            (*xlrec.as_mut_ptr()).src_tablespace_id = srctablespace;

            XLogBeginInsert();
            XLogRegisterData(
                xlrec.as_ptr() as *const c_void,
                size_of::<xl_dbase_create_file_copy_rec>() as uint32,
            );

            let _ = XLogInsert(
                RM_DBASE_ID as RmgrId,
                (XLOG_DBASE_CREATE_FILE_COPY | XLR_SPECIAL_REL_UPDATE) as uint8,
            );
        }
        pfree(srcpath as *mut c_void);
        pfree(dstpath as *mut c_void);
    }
    table_endscan(scan);
    table_close(rel, AccessShareLock as LOCKMODE);

    /*
     * We force a checkpoint before committing.  This effectively means that
     * committed XLOG_DBASE_CREATE_FILE_COPY operations will never need to be
     * replayed (at least not in ordinary crash recovery; we still have to
     * make the XLOG entry for the benefit of PITR operations). This avoids
     * two nasty scenarios:
     *
     * #1: At wal_level=minimal, we don't XLOG the contents of newly created
     * relfilenodes; therefore the drop-and-recreate-whole-directory behavior
     * of DBASE_CREATE replay would lose such files created in the new
     * database between our commit and the next checkpoint.
     *
     * #2: Since we have to recopy the source database during DBASE_CREATE
     * replay, we run the risk of copying changes in it that were committed
     * after the original CREATE DATABASE command but before the system crash
     * that led to the replay.  This is at least unexpected and at worst could
     * lead to inconsistencies, eg duplicate table names.
     *
     * (Both of these were real bugs in releases 8.0 through 8.0.3.)
     *
     * In PITR replay, the first of these isn't an issue, and the second is
     * only a risk if the CREATE DATABASE and subsequent template database
     * change both occur while a base backup is being taken. There doesn't
     * seem to be much we can do about that except document it as a
     * limitation.
     *
     * In binary upgrade mode, we can skip this checkpoint because neither of
     * these problems applies: we don't ever replay the WAL generated during
     * pg_upgrade, and we don't support taking base backups during pg_upgrade
     * (not to mention that we don't concurrently modify template0, either).
     *
     * See CreateDatabaseUsingWalLog() for a less cheesy CREATE DATABASE
     * strategy that avoids these problems.
     */
    if !IsBinaryUpgrade {
        RequestCheckpoint(CHECKPOINT_FAST | CHECKPOINT_FORCE | CHECKPOINT_WAIT);
    }
}

/*
 * CREATE DATABASE
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn createdb(pstate: *mut ParseState, stmt: *const CreatedbStmt) -> Oid {
    pg_func!(createdb);

    /* uninitialized in the C; filled in by get_db_info */
    let mut src_dboid: Oid = InvalidOid;
    /* uninitialized in the C; filled in by get_db_info */
    let mut src_owner: Oid = InvalidOid;
    let mut src_encoding: c_int = -1;
    let mut src_collate: *mut c_char = null_mut();
    let mut src_ctype: *mut c_char = null_mut();
    let mut src_locale: *mut c_char = null_mut();
    let mut src_icurules: *mut c_char = null_mut();
    let mut src_locprovider: c_char = b'\0' as c_char;
    let mut src_collversion: *mut c_char = null_mut();
    /* uninitialized in the C; filled in by get_db_info */
    let mut src_istemplate: bool = false;
    let mut src_hasloginevt: bool = false;
    /* uninitialized in the C; filled in by get_db_info */
    let mut src_allowconn: bool = false;
    let mut src_frozenxid: TransactionId = InvalidTransactionId;
    let mut src_minmxid: MultiXactId = InvalidMultiXactId;
    /* uninitialized in the C; filled in by get_db_info */
    let mut src_deftablespace: Oid = InvalidOid;
    /* volatile in the C */
    let dst_deftablespace: Oid;
    let pg_database_rel: Relation;
    let tuple: HeapTuple;
    let mut new_record: [Datum; Natts_pg_database as usize] = [0; Natts_pg_database as usize];
    let mut new_record_nulls: [bool; Natts_pg_database as usize] =
        [false; Natts_pg_database as usize];
    let mut dboid: Oid = InvalidOid;
    let datdba: Oid;
    let mut option: *mut ListCell;
    let mut tablespacenameEl: *mut DefElem = null_mut();
    let mut ownerEl: *mut DefElem = null_mut();
    let mut templateEl: *mut DefElem = null_mut();
    let mut encodingEl: *mut DefElem = null_mut();
    let mut localeEl: *mut DefElem = null_mut();
    let mut builtinlocaleEl: *mut DefElem = null_mut();
    let mut collateEl: *mut DefElem = null_mut();
    let mut ctypeEl: *mut DefElem = null_mut();
    let mut iculocaleEl: *mut DefElem = null_mut();
    let mut icurulesEl: *mut DefElem = null_mut();
    let mut locproviderEl: *mut DefElem = null_mut();
    let mut istemplateEl: *mut DefElem = null_mut();
    let mut allowconnectionsEl: *mut DefElem = null_mut();
    let mut connlimitEl: *mut DefElem = null_mut();
    let mut collversionEl: *mut DefElem = null_mut();
    let mut strategyEl: *mut DefElem = null_mut();
    let dbname: *mut c_char = (*stmt).dbname;
    let mut dbowner: *mut c_char = null_mut();
    let mut dbtemplate: *const c_char = null_mut();
    let mut dbcollate: *mut c_char = null_mut();
    let mut dbctype: *mut c_char = null_mut();
    let mut dblocale: *const c_char = null_mut();
    let mut dbicurules: *mut c_char = null_mut();
    let mut dblocprovider: c_char = b'\0' as c_char;
    /* uninitialized in the C; filled in by check_locale */
    let mut canonname: *mut c_char = null_mut();
    let mut encoding: c_int = -1;
    let mut dbistemplate: bool = false;
    let mut dballowconnections: bool = true;
    let mut dbconnlimit: c_int = DATCONNLIMIT_UNLIMITED;
    let mut dbcollversion: *mut c_char = null_mut();
    /* uninitialized in the C; filled in by CountOtherDBBackends */
    let mut notherbackends: c_int = 0;
    /* uninitialized in the C; filled in by CountOtherDBBackends */
    let mut npreparedxacts: c_int = 0;
    let mut dbstrategy: CreateDBStrategy = CREATEDB_WAL_LOG;
    let mut fparms: createdb_failure_params = zeroed(); /* uninitialized in the C */

    /* Report error if name has \n or \r character. */
    if !strpbrk(dbname, c"\n\r".as_ptr()).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "database name \"%s\" contains a newline or carriage return character",
                dbname
            )
        );
    }

    /* Extract options from the statement node tree */
    foreach!(option, (*stmt).options, {
        let defel: *mut DefElem = *lfirst(option) as *mut DefElem;

        if strcmp((*defel).defname, c"tablespace".as_ptr()) == 0 {
            if !tablespacenameEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            tablespacenameEl = defel;
        } else if strcmp((*defel).defname, c"owner".as_ptr()) == 0 {
            if !ownerEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            ownerEl = defel;
        } else if strcmp((*defel).defname, c"template".as_ptr()) == 0 {
            if !templateEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            templateEl = defel;
        } else if strcmp((*defel).defname, c"encoding".as_ptr()) == 0 {
            if !encodingEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            encodingEl = defel;
        } else if strcmp((*defel).defname, c"locale".as_ptr()) == 0 {
            if !localeEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            localeEl = defel;
        } else if strcmp((*defel).defname, c"builtin_locale".as_ptr()) == 0 {
            if !builtinlocaleEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            builtinlocaleEl = defel;
        } else if strcmp((*defel).defname, c"lc_collate".as_ptr()) == 0 {
            if !collateEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            collateEl = defel;
        } else if strcmp((*defel).defname, c"lc_ctype".as_ptr()) == 0 {
            if !ctypeEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            ctypeEl = defel;
        } else if strcmp((*defel).defname, c"icu_locale".as_ptr()) == 0 {
            if !iculocaleEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            iculocaleEl = defel;
        } else if strcmp((*defel).defname, c"icu_rules".as_ptr()) == 0 {
            if !icurulesEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            icurulesEl = defel;
        } else if strcmp((*defel).defname, c"locale_provider".as_ptr()) == 0 {
            if !locproviderEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            locproviderEl = defel;
        } else if strcmp((*defel).defname, c"is_template".as_ptr()) == 0 {
            if !istemplateEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            istemplateEl = defel;
        } else if strcmp((*defel).defname, c"allow_connections".as_ptr()) == 0 {
            if !allowconnectionsEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            allowconnectionsEl = defel;
        } else if strcmp((*defel).defname, c"connection_limit".as_ptr()) == 0 {
            if !connlimitEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            connlimitEl = defel;
        } else if strcmp((*defel).defname, c"collation_version".as_ptr()) == 0 {
            if !collversionEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            collversionEl = defel;
        } else if strcmp((*defel).defname, c"location".as_ptr()) == 0 {
            ereport!(
                WARNING,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("LOCATION is not supported anymore"),
                errhint!("Consider using tablespaces instead."),
                parser_errposition(pstate, (*defel).location)
            );
        } else if strcmp((*defel).defname, c"oid".as_ptr()) == 0 {
            dboid = defGetObjectId(defel);

            /*
             * We don't normally permit new databases to be created with
             * system-assigned OIDs. pg_upgrade tries to preserve database
             * OIDs, so we can't allow any database to be created with an OID
             * that might be in use in a freshly-initialized cluster created
             * by some future version. We assume all such OIDs will be from
             * the system-managed OID range.
             *
             * As an exception, however, we permit any OID to be assigned when
             * allow_system_table_mods=on (so that initdb can assign system
             * OIDs to template0 and postgres) or when performing a binary
             * upgrade (so that pg_upgrade can preserve whatever OIDs it finds
             * in the source cluster).
             */
            if dboid < FirstNormalObjectId as Oid && !allowSystemTableMods && !IsBinaryUpgrade {
                /* FirstNormalObjectId, an int, is passed for %u */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "OIDs less than %u are reserved for system objects",
                        FirstNormalObjectId as c_uint
                    )
                );
            }
        } else if strcmp((*defel).defname, c"strategy".as_ptr()) == 0 {
            if !strategyEl.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            strategyEl = defel;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("option \"%s\" not recognized", (*defel).defname),
                parser_errposition(pstate, (*defel).location)
            );
        }
    });

    if !ownerEl.is_null() && !(*ownerEl).arg.is_null() {
        dbowner = defGetString(ownerEl);
    }
    if !templateEl.is_null() && !(*templateEl).arg.is_null() {
        dbtemplate = defGetString(templateEl);
    }
    if !encodingEl.is_null() && !(*encodingEl).arg.is_null() {
        let encoding_name: *const c_char;

        if IsA((*encodingEl).arg, T_Integer) {
            encoding = defGetInt32(encodingEl);
            encoding_name = pg_encoding_to_char(encoding);
            if strcmp(encoding_name, c"".as_ptr()) == 0
                || pg_valid_server_encoding(encoding_name) < 0
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("%d is not a valid encoding code", encoding),
                    parser_errposition(pstate, (*encodingEl).location)
                );
            }
        } else {
            encoding_name = defGetString(encodingEl);
            encoding = pg_valid_server_encoding(encoding_name);
            if encoding < 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("%s is not a valid encoding name", encoding_name),
                    parser_errposition(pstate, (*encodingEl).location)
                );
            }
        }
    }
    if !localeEl.is_null() && !(*localeEl).arg.is_null() {
        dbcollate = defGetString(localeEl);
        dbctype = defGetString(localeEl);
        dblocale = defGetString(localeEl);
    }
    if !builtinlocaleEl.is_null() && !(*builtinlocaleEl).arg.is_null() {
        dblocale = defGetString(builtinlocaleEl);
    }
    if !collateEl.is_null() && !(*collateEl).arg.is_null() {
        dbcollate = defGetString(collateEl);
    }
    if !ctypeEl.is_null() && !(*ctypeEl).arg.is_null() {
        dbctype = defGetString(ctypeEl);
    }
    if !iculocaleEl.is_null() && !(*iculocaleEl).arg.is_null() {
        dblocale = defGetString(iculocaleEl);
    }
    if !icurulesEl.is_null() && !(*icurulesEl).arg.is_null() {
        dbicurules = defGetString(icurulesEl);
    }
    if !locproviderEl.is_null() && !(*locproviderEl).arg.is_null() {
        let locproviderstr: *mut c_char = defGetString(locproviderEl);

        if pg_strcasecmp(locproviderstr, c"builtin".as_ptr()) == 0 {
            dblocprovider = COLLPROVIDER_BUILTIN as c_char;
        } else if pg_strcasecmp(locproviderstr, c"icu".as_ptr()) == 0 {
            dblocprovider = COLLPROVIDER_ICU as c_char;
        } else if pg_strcasecmp(locproviderstr, c"libc".as_ptr()) == 0 {
            dblocprovider = COLLPROVIDER_LIBC as c_char;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("unrecognized locale provider: %s", locproviderstr)
            );
        }
    }
    if !istemplateEl.is_null() && !(*istemplateEl).arg.is_null() {
        dbistemplate = defGetBoolean(istemplateEl);
    }
    if !allowconnectionsEl.is_null() && !(*allowconnectionsEl).arg.is_null() {
        dballowconnections = defGetBoolean(allowconnectionsEl);
    }
    if !connlimitEl.is_null() && !(*connlimitEl).arg.is_null() {
        dbconnlimit = defGetInt32(connlimitEl);
        if dbconnlimit < DATCONNLIMIT_UNLIMITED {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("invalid connection limit: %d", dbconnlimit)
            );
        }
    }
    if !collversionEl.is_null() {
        dbcollversion = defGetString(collversionEl);
    }

    /* obtain OID of proposed owner */
    if !dbowner.is_null() {
        datdba = get_role_oid(dbowner, false);
    } else {
        datdba = GetUserId();
    }

    /*
     * To create a database, must have createdb privilege and must be able to
     * become the target role (this does not imply that the target role itself
     * must have createdb privilege).  The latter provision guards against
     * "giveaway" attacks.  Note that a superuser will always have both of
     * these privileges a fortiori.
     */
    if !have_createdb_privilege() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied to create database")
        );
    }

    check_can_set_role(GetUserId(), datdba);

    /*
     * Lookup database (template) to be cloned, and obtain share lock on it.
     * ShareLock allows two CREATE DATABASEs to work from the same template
     * concurrently, while ensuring no one is busy dropping it in parallel
     * (which would be Very Bad since we'd likely get an incomplete copy
     * without knowing it).  This also prevents any new connections from being
     * made to the source until we finish copying it, so we can be sure it
     * won't change underneath us.
     */
    if dbtemplate.is_null() {
        dbtemplate = c"template1".as_ptr(); /* Default template database name */
    }

    if !get_db_info(
        dbtemplate,
        ShareLock as LOCKMODE,
        &raw mut src_dboid,
        &raw mut src_owner,
        &raw mut src_encoding,
        &raw mut src_istemplate,
        &raw mut src_allowconn,
        &raw mut src_hasloginevt,
        &raw mut src_frozenxid,
        &raw mut src_minmxid,
        &raw mut src_deftablespace,
        &raw mut src_collate,
        &raw mut src_ctype,
        &raw mut src_locale,
        &raw mut src_icurules,
        &raw mut src_locprovider,
        &raw mut src_collversion,
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_DATABASE),
            errmsg!("template database \"%s\" does not exist", dbtemplate)
        );
    }

    /*
     * If the source database was in the process of being dropped, we can't
     * use it as a template.
     */
    if database_is_invalid_oid(src_dboid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("cannot use invalid database \"%s\" as template", dbtemplate),
            errhint!("Use DROP DATABASE to drop invalid databases.")
        );
    }

    /*
     * Permission check: to copy a DB that's not marked datistemplate, you
     * must be superuser or the owner thereof.
     */
    if !src_istemplate {
        if !object_ownercheck(DatabaseRelationId as Oid, src_dboid, GetUserId()) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to copy database \"%s\"", dbtemplate)
            );
        }
    }

    /* Validate the database creation strategy. */
    if !strategyEl.is_null() && !(*strategyEl).arg.is_null() {
        let strategy: *mut c_char;

        strategy = defGetString(strategyEl);
        if pg_strcasecmp(strategy, c"wal_log".as_ptr()) == 0 {
            dbstrategy = CREATEDB_WAL_LOG;
        } else if pg_strcasecmp(strategy, c"file_copy".as_ptr()) == 0 {
            dbstrategy = CREATEDB_FILE_COPY;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("invalid create database strategy \"%s\"", strategy),
                errhint!("Valid strategies are \"wal_log\" and \"file_copy\".")
            );
        }
    }

    /* If encoding or locales are defaulted, use source's setting */
    if encoding < 0 {
        encoding = src_encoding;
    }
    if dbcollate.is_null() {
        dbcollate = src_collate;
    }
    if dbctype.is_null() {
        dbctype = src_ctype;
    }
    if dblocprovider as c_int == b'\0' as c_int {
        dblocprovider = src_locprovider;
    }
    if dblocale.is_null() && dblocprovider as c_int == src_locprovider as c_int {
        dblocale = src_locale;
    }
    if dbicurules.is_null() {
        dbicurules = src_icurules;
    }

    /* Some encodings are client only */
    if !PG_VALID_BE_ENCODING(encoding) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("invalid server encoding %d", encoding)
        );
    }

    /* Check that the chosen locales are valid, and get canonical spellings */
    if !check_locale(LC_COLLATE, dbcollate, &raw mut canonname) {
        if dblocprovider as c_int == COLLPROVIDER_BUILTIN as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("invalid LC_COLLATE locale name: \"%s\"", dbcollate),
                errhint!(
                    "If the locale name is specific to the builtin provider, use BUILTIN_LOCALE."
                )
            );
        } else if dblocprovider as c_int == COLLPROVIDER_ICU as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("invalid LC_COLLATE locale name: \"%s\"", dbcollate),
                errhint!("If the locale name is specific to the ICU provider, use ICU_LOCALE.")
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("invalid LC_COLLATE locale name: \"%s\"", dbcollate)
            );
        }
    }
    dbcollate = canonname;
    if !check_locale(LC_CTYPE, dbctype, &raw mut canonname) {
        if dblocprovider as c_int == COLLPROVIDER_BUILTIN as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("invalid LC_CTYPE locale name: \"%s\"", dbctype),
                errhint!(
                    "If the locale name is specific to the builtin provider, use BUILTIN_LOCALE."
                )
            );
        } else if dblocprovider as c_int == COLLPROVIDER_ICU as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("invalid LC_CTYPE locale name: \"%s\"", dbctype),
                errhint!("If the locale name is specific to the ICU provider, use ICU_LOCALE.")
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("invalid LC_CTYPE locale name: \"%s\"", dbctype)
            );
        }
    }

    dbctype = canonname;

    check_encoding_locale_matches(encoding, dbcollate, dbctype);

    /* validate provider-specific parameters */
    if dblocprovider as c_int != COLLPROVIDER_BUILTIN as c_int {
        if !builtinlocaleEl.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("BUILTIN_LOCALE cannot be specified unless locale provider is builtin")
            );
        }
    }

    if dblocprovider as c_int != COLLPROVIDER_ICU as c_int {
        if !iculocaleEl.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("ICU locale cannot be specified unless locale provider is ICU")
            );
        }

        if !dbicurules.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("ICU rules cannot be specified unless locale provider is ICU")
            );
        }
    }

    /* validate and canonicalize locale for the provider */
    if dblocprovider as c_int == COLLPROVIDER_BUILTIN as c_int {
        /*
         * This would happen if template0 uses the libc provider but the new
         * database uses builtin.
         */
        if dblocale.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("LOCALE or BUILTIN_LOCALE must be specified")
            );
        }

        dblocale = builtin_validate_locale(encoding, dblocale);
    } else if dblocprovider as c_int == COLLPROVIDER_ICU as c_int {
        if !is_encoding_supported_by_icu(encoding) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "encoding \"%s\" is not supported with ICU provider",
                    pg_encoding_to_char(encoding)
                )
            );
        }

        /*
         * This would happen if template0 uses the libc provider but the new
         * database uses icu.
         */
        if dblocale.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("LOCALE or ICU_LOCALE must be specified")
            );
        }

        /*
         * During binary upgrade, or when the locale came from the template
         * database, preserve locale string. Otherwise, canonicalize to a
         * language tag.
         */
        /* dblocale != src_locale: a pointer comparison */
        if !IsBinaryUpgrade && !core::ptr::eq(dblocale, src_locale) {
            let langtag: *mut c_char = icu_language_tag(dblocale, icu_validation_level);

            if !langtag.is_null() && strcmp(dblocale, langtag) != 0 {
                ereport!(
                    NOTICE,
                    errmsg!(
                        "using standard form \"%s\" for ICU locale \"%s\"",
                        langtag,
                        dblocale
                    )
                );

                dblocale = langtag;
            }
        }

        icu_validate_locale(dblocale);
    }

    /* for libc, locale comes from datcollate and datctype */
    if dblocprovider as c_int == COLLPROVIDER_LIBC as c_int {
        dblocale = null_mut();
    }

    /*
     * Check that the new encoding and locale settings match the source
     * database.  We insist on this because we simply copy the source data ---
     * any non-ASCII data would be wrongly encoded, and any indexes sorted
     * according to the source locale would be wrong.
     *
     * However, we assume that template0 doesn't contain any non-ASCII data
     * nor any indexes that depend on collation or ctype, so template0 can be
     * used as template for creating a database with any encoding or locale.
     */
    if strcmp(dbtemplate, c"template0".as_ptr()) != 0 {
        if encoding != src_encoding {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "new encoding (%s) is incompatible with the encoding of the template database (%s)",
                    pg_encoding_to_char(encoding),
                    pg_encoding_to_char(src_encoding)
                ),
                errhint!(
                    "Use the same encoding as in the template database, or use template0 as template."
                )
            );
        }

        if strcmp(dbcollate, src_collate) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "new collation (%s) is incompatible with the collation of the template database (%s)",
                    dbcollate,
                    src_collate
                ),
                errhint!(
                    "Use the same collation as in the template database, or use template0 as template."
                )
            );
        }

        if strcmp(dbctype, src_ctype) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "new LC_CTYPE (%s) is incompatible with the LC_CTYPE of the template database (%s)",
                    dbctype,
                    src_ctype
                ),
                errhint!(
                    "Use the same LC_CTYPE as in the template database, or use template0 as template."
                )
            );
        }

        if dblocprovider as c_int != src_locprovider as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "new locale provider (%s) does not match locale provider of the template database (%s)",
                    collprovider_name(dblocprovider),
                    collprovider_name(src_locprovider)
                ),
                errhint!(
                    "Use the same locale provider as in the template database, or use template0 as template."
                )
            );
        }

        if dblocprovider as c_int == COLLPROVIDER_ICU as c_int {
            let mut val1: *const c_char;
            let mut val2: *const c_char;

            Assert!(!dblocale.is_null());
            Assert!(!src_locale.is_null());
            if strcmp(dblocale, src_locale) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "new ICU locale (%s) is incompatible with the ICU locale of the template database (%s)",
                        dblocale,
                        src_locale
                    ),
                    errhint!(
                        "Use the same ICU locale as in the template database, or use template0 as template."
                    )
                );
            }

            val1 = dbicurules;
            if val1.is_null() {
                val1 = c"".as_ptr();
            }
            val2 = src_icurules;
            if val2.is_null() {
                val2 = c"".as_ptr();
            }
            if strcmp(val1, val2) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "new ICU collation rules (%s) are incompatible with the ICU collation rules of the template database (%s)",
                        val1,
                        val2
                    ),
                    errhint!(
                        "Use the same ICU collation rules as in the template database, or use template0 as template."
                    )
                );
            }
        }
    }

    /*
     * If we got a collation version for the template database, check that it
     * matches the actual OS collation version.  Otherwise error; the user
     * needs to fix the template database first.  Don't complain if a
     * collation version was specified explicitly as a statement option; that
     * is used by pg_upgrade to reproduce the old state exactly.
     *
     * (If the template database has no collation version, then either the
     * platform/provider does not support collation versioning, or it's
     * template0, for which we stipulate that it does not contain
     * collation-using objects.)
     */
    if !src_collversion.is_null() && collversionEl.is_null() {
        let actual_versionstr: *mut c_char;
        let locale: *const c_char;

        if dblocprovider as c_int == COLLPROVIDER_LIBC as c_int {
            locale = dbcollate;
        } else {
            locale = dblocale;
        }

        actual_versionstr = get_collation_actual_version(dblocprovider, locale);
        if actual_versionstr.is_null() {
            ereport!(
                ERROR,
                errmsg!(
                    "template database \"%s\" has a collation version, but no actual collation version could be determined",
                    dbtemplate
                )
            );
        }

        if strcmp(actual_versionstr, src_collversion) != 0 {
            ereport!(
                ERROR,
                errmsg!(
                    "template database \"%s\" has a collation version mismatch",
                    dbtemplate
                ),
                errdetail!(
                    "The template database was created using collation version %s, but the operating system provides version %s.",
                    src_collversion,
                    actual_versionstr
                ),
                errhint!(
                    "Rebuild all objects in the template database that use the default collation and run ALTER DATABASE %s REFRESH COLLATION VERSION, or build PostgreSQL with the right library version.",
                    quote_identifier(dbtemplate)
                )
            );
        }
    }

    if dbcollversion.is_null() {
        dbcollversion = src_collversion;
    }

    /*
     * Normally, we copy the collation version from the template database.
     * This last resort only applies if the template database does not have a
     * collation version, which is normally only the case for template0.
     */
    if dbcollversion.is_null() {
        let locale: *const c_char;

        if dblocprovider as c_int == COLLPROVIDER_LIBC as c_int {
            locale = dbcollate;
        } else {
            locale = dblocale;
        }

        dbcollversion = get_collation_actual_version(dblocprovider, locale);
    }

    /* Resolve default tablespace for new database */
    if !tablespacenameEl.is_null() && !(*tablespacenameEl).arg.is_null() {
        let tablespacename: *mut c_char;
        let aclresult: AclResult;

        tablespacename = defGetString(tablespacenameEl);
        dst_deftablespace = get_tablespace_oid(tablespacename, false);
        /* check permissions */
        aclresult = object_aclcheck(
            TableSpaceRelationId as Oid,
            dst_deftablespace,
            GetUserId(),
            ACL_CREATE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(aclresult, OBJECT_TABLESPACE, tablespacename);
        }

        /* pg_global must never be the default tablespace */
        if dst_deftablespace == GLOBALTABLESPACE_OID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("pg_global cannot be used as default tablespace")
            );
        }

        /*
         * If we are trying to change the default tablespace of the template,
         * we require that the template not have any files in the new default
         * tablespace.  This is necessary because otherwise the copied
         * database would contain pg_class rows that refer to its default
         * tablespace both explicitly (by OID) and implicitly (as zero), which
         * would cause problems.  For example another CREATE DATABASE using
         * the copied database as template, and trying to change its default
         * tablespace again, would yield outright incorrect results (it would
         * improperly move tables to the new default tablespace that should
         * stay in the same tablespace).
         */
        if dst_deftablespace != src_deftablespace {
            let srcpath: *mut c_char;
            let mut st = MaybeUninit::<stat>::uninit();

            srcpath = GetDatabasePath(src_dboid, dst_deftablespace);

            if stat(srcpath, st.as_mut_ptr()) == 0
                && S_ISDIR((*st.as_ptr()).st_mode) != 0
                && !directory_is_empty(srcpath)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "cannot assign new default tablespace \"%s\"",
                        tablespacename
                    ),
                    errdetail!(
                        "There is a conflict because database \"%s\" already has some tables in this tablespace.",
                        dbtemplate
                    )
                );
            }
            pfree(srcpath as *mut c_void);
        }
    } else {
        /* Use template database's default tablespace */
        dst_deftablespace = src_deftablespace;
        /* Note there is no additional permission check in this path */
    }

    /*
     * If built with appropriate switch, whine when regression-testing
     * conventions for database names are violated.  But don't complain during
     * initdb.
     */
    #[cfg(ENFORCE_REGRESSION_TEST_NAME_RESTRICTIONS)]
    if IsUnderPostmaster && strstr(dbname, c"regression".as_ptr()).is_null() {
        elog!(
            WARNING,
            "databases created by regression test cases should have names including \"regression\""
        );
    }

    /*
     * Check for db name conflict.  This is just to give a more friendly error
     * message than "unique index violation".  There's a race condition but
     * we're willing to accept the less friendly message in that case.
     */
    if OidIsValid(get_database_oid(dbname, true)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_DATABASE),
            errmsg!("database \"%s\" already exists", dbname)
        );
    }

    /*
     * The source DB can't have any active backends, except this one
     * (exception is to allow CREATE DB while connected to template1).
     * Otherwise we might copy inconsistent data.
     *
     * This should be last among the basic error checks, because it involves
     * potential waiting; we may as well throw an error first if we're gonna
     * throw one.
     */
    if CountOtherDBBackends(src_dboid, &raw mut notherbackends, &raw mut npreparedxacts) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_IN_USE),
            errmsg!(
                "source database \"%s\" is being accessed by other users",
                dbtemplate
            ),
            errdetail_busy_db(notherbackends, npreparedxacts)
        );
    }

    /*
     * Select an OID for the new database, checking that it doesn't have a
     * filename conflict with anything already existing in the tablespace
     * directories.
     */
    pg_database_rel = table_open(DatabaseRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /*
     * If database OID is configured, check if the OID is already in use or
     * data directory already exists.
     */
    if OidIsValid(dboid) {
        let existing_dbname: *mut c_char = get_database_name(dboid);

        if !existing_dbname.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "database OID %u is already in use by database \"%s\"",
                    dboid,
                    existing_dbname
                )
            );
        }

        if check_db_file_conflict(dboid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "data directory with the specified OID %u already exists",
                    dboid
                )
            );
        }
    } else {
        /* Select an OID for the new database if is not explicitly configured. */
        loop {
            dboid = GetNewOidWithIndex(
                pg_database_rel,
                DatabaseOidIndexId as Oid,
                Anum_pg_database_oid as AttrNumber,
            );
            if !check_db_file_conflict(dboid) {
                break;
            }
        }
    }

    /*
     * Insert a new tuple into pg_database.  This establishes our ownership of
     * the new database name (anyone else trying to insert the same name will
     * block on the unique index, and fail after we commit).
     */

    Assert!(
        (dblocprovider as c_int != COLLPROVIDER_LIBC as c_int && !dblocale.is_null())
            || (dblocprovider as c_int == COLLPROVIDER_LIBC as c_int && dblocale.is_null())
    );

    /* Form tuple */
    new_record[(Anum_pg_database_oid - 1) as usize] = ObjectIdGetDatum(dboid);
    new_record[(Anum_pg_database_datname - 1) as usize] =
        DirectFunctionCall1(namein, CStringGetDatum(dbname));
    new_record[(Anum_pg_database_datdba - 1) as usize] = ObjectIdGetDatum(datdba);
    new_record[(Anum_pg_database_encoding - 1) as usize] = Int32GetDatum(encoding);
    new_record[(Anum_pg_database_datlocprovider - 1) as usize] = CharGetDatum(dblocprovider);
    new_record[(Anum_pg_database_datistemplate - 1) as usize] = BoolGetDatum(dbistemplate);
    new_record[(Anum_pg_database_datallowconn - 1) as usize] = BoolGetDatum(dballowconnections);
    new_record[(Anum_pg_database_dathasloginevt - 1) as usize] = BoolGetDatum(src_hasloginevt);
    new_record[(Anum_pg_database_datconnlimit - 1) as usize] = Int32GetDatum(dbconnlimit);
    new_record[(Anum_pg_database_datfrozenxid - 1) as usize] = TransactionIdGetDatum(src_frozenxid);
    new_record[(Anum_pg_database_datminmxid - 1) as usize] = TransactionIdGetDatum(src_minmxid);
    new_record[(Anum_pg_database_dattablespace - 1) as usize] = ObjectIdGetDatum(dst_deftablespace);
    new_record[(Anum_pg_database_datcollate - 1) as usize] = CStringGetTextDatum(dbcollate);
    new_record[(Anum_pg_database_datctype - 1) as usize] = CStringGetTextDatum(dbctype);
    if !dblocale.is_null() {
        new_record[(Anum_pg_database_datlocale - 1) as usize] = CStringGetTextDatum(dblocale);
    } else {
        new_record_nulls[(Anum_pg_database_datlocale - 1) as usize] = true;
    }
    if !dbicurules.is_null() {
        new_record[(Anum_pg_database_daticurules - 1) as usize] = CStringGetTextDatum(dbicurules);
    } else {
        new_record_nulls[(Anum_pg_database_daticurules - 1) as usize] = true;
    }
    if !dbcollversion.is_null() {
        new_record[(Anum_pg_database_datcollversion - 1) as usize] =
            CStringGetTextDatum(dbcollversion);
    } else {
        new_record_nulls[(Anum_pg_database_datcollversion - 1) as usize] = true;
    }

    /*
     * We deliberately set datacl to default (NULL), rather than copying it
     * from the template database.  Copying it would be a bad idea when the
     * owner is not the same as the template's owner.
     */
    new_record_nulls[(Anum_pg_database_datacl - 1) as usize] = true;

    tuple = heap_form_tuple(
        RelationGetDescr(pg_database_rel),
        new_record.as_ptr(),
        new_record_nulls.as_ptr(),
    );

    INJECTION_POINT(c"createdb-before-catalog-insert".as_ptr(), null_mut());

    CatalogTupleInsert(pg_database_rel, tuple);

    /*
     * Now generate additional catalog entries associated with the new DB
     */

    /* Register owner dependency */
    recordDependencyOnOwner(DatabaseRelationId as Oid, dboid, datdba);

    /* Create pg_shdepend entries for objects within database */
    copyTemplateDependencies(src_dboid, dboid);

    /* Post creation hook for new database */
    InvokeObjectPostCreateHook(DatabaseRelationId as Oid, dboid, 0);

    /*
     * If we're going to be reading data for the to-be-created database into
     * shared_buffers, take a lock on it. Nobody should know that this
     * database exists yet, but it's good to maintain the invariant that an
     * AccessExclusiveLock on the database is sufficient to drop all of its
     * buffers without worrying about more being read later.
     *
     * Note that we need to do this before entering the
     * PG_ENSURE_ERROR_CLEANUP block below, because createdb_failure_callback
     * expects this lock to be held already.
     */
    if dbstrategy == CREATEDB_WAL_LOG {
        LockSharedObject(
            DatabaseRelationId as Oid,
            dboid,
            0,
            AccessShareLock as LOCKMODE,
        );
    }

    /*
     * Once we start copying subdirectories, we need to be able to clean 'em
     * up if we fail.  Use an ENSURE block to make sure this happens.  (This
     * is not a 100% solution, because of the possibility of failure during
     * transaction commit after we leave this routine, but it should handle
     * most scenarios.)
     */
    fparms.src_dboid = src_dboid;
    fparms.dest_dboid = dboid;
    fparms.strategy = dbstrategy;

    /*
     * PG_ENSURE_ERROR_CLEANUP(createdb_failure_callback,
     *                         PointerGetDatum(&fparms));
     * { ... }
     * PG_END_ENSURE_ERROR_CLEANUP(createdb_failure_callback,
     *                             PointerGetDatum(&fparms));
     *
     * One call of the twin in storage/ipc.rs, the block as its closure.
     * The body writes no local of this function.
     */
    PG_ENSURE_ERROR_CLEANUP(
        Some(createdb_failure_callback),
        PointerGetDatum(&raw const fparms),
        || {
            /*
             * If the user has asked to create a database with WAL_LOG
             * strategy then call CreateDatabaseUsingWalLog, which will
             * copy the database at the block level and it will WAL log
             * each copied block. Otherwise, call
             * CreateDatabaseUsingFileCopy that will copy the database
             * file by file.
             */
            if dbstrategy == CREATEDB_WAL_LOG {
                CreateDatabaseUsingWalLog(src_dboid, dboid, src_deftablespace, dst_deftablespace);
            } else {
                CreateDatabaseUsingFileCopy(src_dboid, dboid, src_deftablespace, dst_deftablespace);
            }

            /*
             * Close pg_database, but keep lock till commit.
             */
            table_close(pg_database_rel, NoLock as LOCKMODE);

            /*
             * Force synchronous commit, thus minimizing the window between
             * creation of the database files and committal of the
             * transaction. If we crash before committing, we'll have a DB
             * that's taking up disk space but is not in pg_database, which
             * is not good.
             */
            ForceSyncCommit();
        },
    );

    dboid
}

/*
 * Check whether chosen encoding matches chosen locale settings.  This
 * restriction is necessary because libc's locale-specific code usually
 * fails when presented with data in an encoding it's not expecting. We
 * allow mismatch in four cases:
 *
 * 1. locale encoding = SQL_ASCII, which means that the locale is C/POSIX
 * which works with any encoding.
 *
 * 2. locale encoding = -1, which means that we couldn't determine the
 * locale's encoding and have to trust the user to get it right.
 *
 * 3. selected encoding is UTF8 and platform is win32. This is because
 * UTF8 is a pseudo codepage that is supported in all locales since it's
 * converted to UTF16 before being used.
 *
 * 4. selected encoding is SQL_ASCII, but only if you're a superuser. This
 * is risky but we have historically allowed it --- notably, the
 * regression tests require it.
 *
 * Note: if you change this policy, fix initdb to match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_encoding_locale_matches(
    encoding: c_int,
    collate: *const c_char,
    ctype: *const c_char,
) {
    pg_func!(check_encoding_locale_matches);

    let ctype_encoding: c_int = pg_get_encoding_from_locale(ctype, true);
    let collate_encoding: c_int = pg_get_encoding_from_locale(collate, true);

    /* #ifdef WIN32 ... encoding == PG_UTF8 || #endif: written cfg!(windows) && */
    if !(ctype_encoding == encoding
        || ctype_encoding == PG_SQL_ASCII as c_int
        || ctype_encoding == -1
        || (cfg!(windows) && encoding == PG_UTF8 as c_int)
        || (encoding == PG_SQL_ASCII as c_int && superuser()))
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "encoding \"%s\" does not match locale \"%s\"",
                pg_encoding_to_char(encoding),
                ctype
            ),
            errdetail!(
                "The chosen LC_CTYPE setting requires encoding \"%s\".",
                pg_encoding_to_char(ctype_encoding)
            )
        );
    }

    /* #ifdef WIN32 ... encoding == PG_UTF8 || #endif: written cfg!(windows) && */
    if !(collate_encoding == encoding
        || collate_encoding == PG_SQL_ASCII as c_int
        || collate_encoding == -1
        || (cfg!(windows) && encoding == PG_UTF8 as c_int)
        || (encoding == PG_SQL_ASCII as c_int && superuser()))
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "encoding \"%s\" does not match locale \"%s\"",
                pg_encoding_to_char(encoding),
                collate
            ),
            errdetail!(
                "The chosen LC_COLLATE setting requires encoding \"%s\".",
                pg_encoding_to_char(collate_encoding)
            )
        );
    }
}

/* Error cleanup callback for createdb */
unsafe extern "C" fn createdb_failure_callback(code: c_int, arg: Datum) {
    let _ = code;
    let fparms: *mut createdb_failure_params = DatumGetPointer(arg) as *mut createdb_failure_params;

    /*
     * If we were copying database at block levels then drop pages for the
     * destination database that are in the shared buffer cache.  And tell
     * checkpointer to forget any pending fsync and unlink requests for files
     * in the database.  The reasoning behind doing this is same as explained
     * in dropdb function.  But unlike dropdb we don't need to call
     * pgstat_drop_database because this database is still not created so
     * there should not be any stat for this.
     */
    if (*fparms).strategy == CREATEDB_WAL_LOG {
        DropDatabaseBuffers((*fparms).dest_dboid);
        ForgetDatabaseSyncRequests((*fparms).dest_dboid);

        /* Release lock on the target database. */
        UnlockSharedObject(
            DatabaseRelationId as Oid,
            (*fparms).dest_dboid,
            0,
            AccessShareLock as LOCKMODE,
        );
    }

    /*
     * Release lock on source database before doing recursive remove. This is
     * not essential but it seems desirable to release the lock as soon as
     * possible.
     */
    UnlockSharedObject(
        DatabaseRelationId as Oid,
        (*fparms).src_dboid,
        0,
        ShareLock as LOCKMODE,
    );

    /* Throw away any successfully copied subdirectories */
    remove_dbtablespaces((*fparms).dest_dboid);
}

/*
 * DROP DATABASE
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dropdb(dbname: *const c_char, missing_ok: bool, force: bool) {
    pg_func!(dropdb);

    /* uninitialized in the C; filled in by get_db_info */
    let mut db_id: Oid = InvalidOid;
    /* uninitialized in the C; filled in by get_db_info */
    let mut db_istemplate: bool = false;
    let pgdbrel: Relation;
    /* uninitialized in the C; filled in by systable_inplace_update_begin */
    let mut tup: HeapTuple = null_mut();
    let mut scankey = MaybeUninit::<ScanKeyData>::uninit();
    /* uninitialized in the C; filled in by systable_inplace_update_begin */
    let mut inplace_state: *mut c_void = null_mut();
    let datform: Form_pg_database;
    /* uninitialized in the C; filled in by CountOtherDBBackends */
    let mut notherbackends: c_int = 0;
    /* uninitialized in the C; filled in by CountOtherDBBackends */
    let mut npreparedxacts: c_int = 0;
    /* uninitialized in the C; filled in by ReplicationSlotsCountDBSlots */
    let mut nslots: c_int = 0;
    let mut nslots_active: c_int = 0;
    let nsubscriptions: c_int;

    /*
     * Look up the target database's OID, and get exclusive lock on it. We
     * need this to ensure that no new backend starts up in the target
     * database while we are deleting it (see postinit.c), and that no one is
     * using it as a CREATE DATABASE template or trying to delete it for
     * themselves.
     */
    pgdbrel = table_open(DatabaseRelationId as Oid, RowExclusiveLock as LOCKMODE);

    if !get_db_info(
        dbname,
        AccessExclusiveLock as LOCKMODE,
        &raw mut db_id,
        null_mut(),
        null_mut(),
        &raw mut db_istemplate,
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
    ) {
        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_DATABASE),
                errmsg!("database \"%s\" does not exist", dbname)
            );
        } else {
            /* Close pg_database, release the lock, since we changed nothing */
            table_close(pgdbrel, RowExclusiveLock as LOCKMODE);
            ereport!(
                NOTICE,
                errmsg!("database \"%s\" does not exist, skipping", dbname)
            );
            return;
        }
    }

    /*
     * Permission checks
     */
    if !object_ownercheck(DatabaseRelationId as Oid, db_id, GetUserId()) {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_DATABASE, dbname);
    }

    /* DROP hook for the database being removed */
    InvokeObjectDropHook(DatabaseRelationId as Oid, db_id, 0);

    /*
     * Disallow dropping a DB that is marked istemplate.  This is just to
     * prevent people from accidentally dropping template0 or template1; they
     * can do so if they're really determined ...
     */
    if db_istemplate {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot drop a template database")
        );
    }

    /* Obviously can't drop my own database */
    if db_id == MyDatabaseId {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_IN_USE),
            errmsg!("cannot drop the currently open database")
        );
    }

    /*
     * Check whether there are active logical slots that refer to the
     * to-be-dropped database. The database lock we are holding prevents the
     * creation of new slots using the database or existing slots becoming
     * active.
     */
    let _ = ReplicationSlotsCountDBSlots(db_id, &raw mut nslots, &raw mut nslots_active);
    if nslots_active != 0 {
        /* the count, an int, is converted to unsigned long for n */
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_IN_USE),
            errmsg!(
                "database \"%s\" is used by an active logical replication slot",
                dbname
            ),
            errdetail_plural!(
                "There is %d active slot.",
                "There are %d active slots.",
                nslots_active as c_ulong,
                nslots_active
            )
        );
    }

    /*
     * Check if there are subscriptions defined in the target database.
     *
     * We can't drop them automatically because they might be holding
     * resources in other databases/instances.
     */
    nsubscriptions = CountDBSubscriptions(db_id);
    if nsubscriptions > 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_IN_USE),
            errmsg!(
                "database \"%s\" is being used by logical replication subscription",
                dbname
            ),
            errdetail_plural!(
                "There is %d subscription.",
                "There are %d subscriptions.",
                nsubscriptions as c_ulong,
                nsubscriptions
            )
        );
    }

    /*
     * Attempt to terminate all existing connections to the target database if
     * the user has requested to do so.
     */
    if force {
        TerminateOtherDBBackends(db_id);
    }

    /*
     * Check for other backends in the target database.  (Because we hold the
     * database lock, no new ones can start after this.)
     *
     * As in CREATE DATABASE, check this after other error conditions.
     */
    if CountOtherDBBackends(db_id, &raw mut notherbackends, &raw mut npreparedxacts) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_IN_USE),
            errmsg!("database \"%s\" is being accessed by other users", dbname),
            errdetail_busy_db(notherbackends, npreparedxacts)
        );
    }

    /*
     * Delete any comments or security labels associated with the database.
     */
    DeleteSharedComments(db_id, DatabaseRelationId as Oid);
    DeleteSharedSecurityLabel(db_id, DatabaseRelationId as Oid);

    /*
     * Remove settings associated with this database
     */
    DropSetting(db_id, InvalidOid);

    /*
     * Remove shared dependency references for the database.
     */
    dropDatabaseDependencies(db_id);

    /*
     * Tell the cumulative stats system to forget it immediately, too.
     */
    pgstat_drop_database(db_id);

    /*
     * Except for the deletion of the catalog row, subsequent actions are not
     * transactional (consider DropDatabaseBuffers() discarding modified
     * buffers). But we might crash or get interrupted below. To prevent
     * accesses to a database with invalid contents, mark the database as
     * invalid using an in-place update.
     *
     * We need to flush the WAL before continuing, to guarantee the
     * modification is durable before performing irreversible filesystem
     * operations.
     */
    ScanKeyInit(
        scankey.as_mut_ptr(),
        Anum_pg_database_datname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(dbname),
    );
    systable_inplace_update_begin(
        pgdbrel,
        DatabaseNameIndexId as Oid,
        true,
        null_mut(),
        1,
        scankey.as_ptr(),
        &raw mut tup,
        &raw mut inplace_state,
    );
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for database %u", db_id);
    }
    datform = GETSTRUCT(tup) as Form_pg_database;
    (*datform).datconnlimit = DATCONNLIMIT_INVALID_DB;
    systable_inplace_update_finish(inplace_state, tup);
    XLogFlush(XactLastRecEnd);

    /*
     * Also delete the tuple - transactionally. If this transaction commits,
     * the row will be gone, but if we fail, dropdb() can be invoked again.
     */
    CatalogTupleDelete(pgdbrel, &raw const (*tup).t_self);
    heap_freetuple(tup);

    /*
     * Drop db-specific replication slots.
     */
    ReplicationSlotsDropDBSlots(db_id);

    /*
     * Drop pages for this database that are in the shared buffer cache. This
     * is important to ensure that no remaining backend tries to write out a
     * dirty buffer to the dead database later...
     */
    DropDatabaseBuffers(db_id);

    /*
     * Tell checkpointer to forget any pending fsync and unlink requests for
     * files in the database; else the fsyncs will fail at next checkpoint, or
     * worse, it will delete files that belong to a newly created database
     * with the same OID.
     */
    ForgetDatabaseSyncRequests(db_id);

    /*
     * Force a checkpoint to make sure the checkpointer has received the
     * message sent by ForgetDatabaseSyncRequests.
     */
    RequestCheckpoint(CHECKPOINT_FAST | CHECKPOINT_FORCE | CHECKPOINT_WAIT);

    /* Close all smgr fds in all backends. */
    WaitForProcSignalBarrier(EmitProcSignalBarrier(PROCSIGNAL_BARRIER_SMGRRELEASE));

    /*
     * Remove all tablespace subdirs belonging to the database.
     */
    remove_dbtablespaces(db_id);

    /*
     * Close pg_database, but keep lock till commit.
     */
    table_close(pgdbrel, NoLock as LOCKMODE);

    /*
     * Force synchronous commit, thus minimizing the window between removal of
     * the database files and committal of the transaction. If we crash before
     * committing, we'll have a DB that's gone on disk but still there
     * according to pg_database, which is not good.
     */
    ForceSyncCommit();
}

/*
 * Rename database
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RenameDatabase(
    oldname: *const c_char,
    newname: *const c_char,
) -> ObjectAddress {
    pg_func!(RenameDatabase);

    /* uninitialized in the C; filled in by get_db_info */
    let mut db_id: Oid = InvalidOid;
    let newtup: HeapTuple;
    let otid: ItemPointerData;
    let rel: Relation;
    /* uninitialized in the C; filled in by CountOtherDBBackends */
    let mut notherbackends: c_int = 0;
    /* uninitialized in the C; filled in by CountOtherDBBackends */
    let mut npreparedxacts: c_int = 0;
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */

    /* Report error if name has \n or \r character. */
    if !strpbrk(newname, c"\n\r".as_ptr()).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "database name \"%s\" contains a newline or carriage return character",
                newname
            )
        );
    }

    /*
     * Look up the target database's OID, and get exclusive lock on it. We
     * need this for the same reasons as DROP DATABASE.
     */
    rel = table_open(DatabaseRelationId as Oid, RowExclusiveLock as LOCKMODE);

    if !get_db_info(
        oldname,
        AccessExclusiveLock as LOCKMODE,
        &raw mut db_id,
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_DATABASE),
            errmsg!("database \"%s\" does not exist", oldname)
        );
    }

    /* must be owner */
    if !object_ownercheck(DatabaseRelationId as Oid, db_id, GetUserId()) {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_DATABASE, oldname);
    }

    /* must have createdb rights */
    if !have_createdb_privilege() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied to rename database")
        );
    }

    /*
     * If built with appropriate switch, whine when regression-testing
     * conventions for database names are violated.
     */
    #[cfg(ENFORCE_REGRESSION_TEST_NAME_RESTRICTIONS)]
    if strstr(newname, c"regression".as_ptr()).is_null() {
        elog!(
            WARNING,
            "databases created by regression test cases should have names including \"regression\""
        );
    }

    /*
     * Make sure the new name doesn't exist.  See notes for same error in
     * CREATE DATABASE.
     */
    if OidIsValid(get_database_oid(newname, true)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_DATABASE),
            errmsg!("database \"%s\" already exists", newname)
        );
    }

    /*
     * XXX Client applications probably store the current database somewhere,
     * so renaming it could cause confusion.  On the other hand, there may not
     * be an actual problem besides a little confusion, so think about this
     * and decide.
     */
    if db_id == MyDatabaseId {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("current database cannot be renamed")
        );
    }

    /*
     * Make sure the database does not have active sessions.  This is the same
     * concern as above, but applied to other sessions.
     *
     * As in CREATE DATABASE, check this after other error conditions.
     */
    if CountOtherDBBackends(db_id, &raw mut notherbackends, &raw mut npreparedxacts) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_IN_USE),
            errmsg!("database \"%s\" is being accessed by other users", oldname),
            errdetail_busy_db(notherbackends, npreparedxacts)
        );
    }

    /* rename */
    newtup = SearchSysCacheLockedCopy1(DATABASEOID, ObjectIdGetDatum(db_id));
    if !HeapTupleIsValid(newtup) {
        elog!(ERROR, "cache lookup failed for database %u", db_id);
    }
    otid = (*newtup).t_self;
    namestrcpy(
        &raw mut (*(GETSTRUCT(newtup) as Form_pg_database)).datname,
        newname,
    );
    CatalogTupleUpdate(rel, &raw const otid, newtup);
    UnlockTuple(rel, &raw const otid, InplaceUpdateTupleLock as LOCKMODE);

    InvokeObjectPostAlterHook(DatabaseRelationId as Oid, db_id, 0);

    ObjectAddressSet(&raw mut address, DatabaseRelationId as Oid, db_id);

    /*
     * Close pg_database, but keep lock till commit.
     */
    table_close(rel, NoLock as LOCKMODE);

    address
}

/*
 * ALTER DATABASE SET TABLESPACE
 */
unsafe fn movedb(dbname: *const c_char, tblspcname: *const c_char) {
    pg_func!(movedb);

    /* uninitialized in the C; filled in by get_db_info */
    let mut db_id: Oid = InvalidOid;
    let pgdbrel: Relation;
    /* uninitialized in the C; filled in by CountOtherDBBackends */
    let mut notherbackends: c_int = 0;
    /* uninitialized in the C; filled in by CountOtherDBBackends */
    let mut npreparedxacts: c_int = 0;
    /* uninitialized in the C; written in the PG_TRY body */
    let mut oldtuple: HeapTuple = null_mut();
    /* uninitialized in the C; written in the PG_TRY body */
    let mut newtuple: HeapTuple = null_mut();
    /* uninitialized in the C; filled in by get_db_info */
    let mut src_tblspcoid: Oid = InvalidOid;
    let dst_tblspcoid: Oid;
    let mut scankey: ScanKeyData = zeroed(); /* uninitialized in the C */
    /* uninitialized in the C; written in the PG_TRY body */
    let mut sysscan: SysScanDesc = null_mut();
    let aclresult: AclResult;
    let src_dbpath: *mut c_char;
    let dst_dbpath: *mut c_char;
    let dstdir: *mut DIR;
    let mut xlde: *mut dirent;
    let mut fparms: movedb_failure_params = zeroed(); /* uninitialized in the C */

    /*
     * Look up the target database's OID, and get exclusive lock on it. We
     * need this to ensure that no new backend starts up in the database while
     * we are moving it, and that no one is using it as a CREATE DATABASE
     * template or trying to delete it.
     */
    pgdbrel = table_open(DatabaseRelationId as Oid, RowExclusiveLock as LOCKMODE);

    if !get_db_info(
        dbname,
        AccessExclusiveLock as LOCKMODE,
        &raw mut db_id,
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        &raw mut src_tblspcoid,
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_DATABASE),
            errmsg!("database \"%s\" does not exist", dbname)
        );
    }

    /*
     * We actually need a session lock, so that the lock will persist across
     * the commit/restart below.  (We could almost get away with letting the
     * lock be released at commit, except that someone could try to move
     * relations of the DB back into the old directory while we rmtree() it.)
     */
    LockSharedObjectForSession(
        DatabaseRelationId as Oid,
        db_id,
        0,
        AccessExclusiveLock as LOCKMODE,
    );

    /*
     * Permission checks
     */
    if !object_ownercheck(DatabaseRelationId as Oid, db_id, GetUserId()) {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_DATABASE, dbname);
    }

    /*
     * Obviously can't move the tables of my own database
     */
    if db_id == MyDatabaseId {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_IN_USE),
            errmsg!("cannot change the tablespace of the currently open database")
        );
    }

    /*
     * Get tablespace's oid
     */
    dst_tblspcoid = get_tablespace_oid(tblspcname, false);

    /*
     * Permission checks
     */
    aclresult = object_aclcheck(
        TableSpaceRelationId as Oid,
        dst_tblspcoid,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_TABLESPACE, tblspcname);
    }

    /*
     * pg_global must never be the default tablespace
     */
    if dst_tblspcoid == GLOBALTABLESPACE_OID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("pg_global cannot be used as default tablespace")
        );
    }

    /*
     * No-op if same tablespace
     */
    if src_tblspcoid == dst_tblspcoid {
        table_close(pgdbrel, NoLock as LOCKMODE);
        UnlockSharedObjectForSession(
            DatabaseRelationId as Oid,
            db_id,
            0,
            AccessExclusiveLock as LOCKMODE,
        );
        return;
    }

    /*
     * Check for other backends in the target database.  (Because we hold the
     * database lock, no new ones can start after this.)
     *
     * As in CREATE DATABASE, check this after other error conditions.
     */
    if CountOtherDBBackends(db_id, &raw mut notherbackends, &raw mut npreparedxacts) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_IN_USE),
            errmsg!("database \"%s\" is being accessed by other users", dbname),
            errdetail_busy_db(notherbackends, npreparedxacts)
        );
    }

    /*
     * Get old and new database paths
     */
    src_dbpath = GetDatabasePath(db_id, src_tblspcoid);
    dst_dbpath = GetDatabasePath(db_id, dst_tblspcoid);

    /*
     * Force a checkpoint before proceeding. This will force all dirty
     * buffers, including those of unlogged tables, out to disk, to ensure
     * source database is up-to-date on disk for the copy.
     * FlushDatabaseBuffers() would suffice for that, but we also want to
     * process any pending unlink requests. Otherwise, the check for existing
     * files in the target directory might fail unnecessarily, not to mention
     * that the copy might fail due to source files getting deleted under it.
     * On Windows, this also ensures that background procs don't hold any open
     * files, which would cause rmdir() to fail.
     */
    RequestCheckpoint(
        CHECKPOINT_FAST | CHECKPOINT_FORCE | CHECKPOINT_WAIT | CHECKPOINT_FLUSH_UNLOGGED,
    );

    /* Close all smgr fds in all backends. */
    WaitForProcSignalBarrier(EmitProcSignalBarrier(PROCSIGNAL_BARRIER_SMGRRELEASE));

    /*
     * Now drop all buffers holding data of the target database; they should
     * no longer be dirty so DropDatabaseBuffers is safe.
     *
     * It might seem that we could just let these buffers age out of shared
     * buffers naturally, since they should not get referenced anymore.  The
     * problem with that is that if the user later moves the database back to
     * its original tablespace, any still-surviving buffers would appear to
     * contain valid data again --- but they'd be missing any changes made in
     * the database while it was in the new tablespace.  In any case, freeing
     * buffers that should never be used again seems worth the cycles.
     *
     * Note: it'd be sufficient to get rid of buffers matching db_id and
     * src_tblspcoid, but bufmgr.c presently provides no API for that.
     */
    DropDatabaseBuffers(db_id);

    /*
     * Check for existence of files in the target directory, i.e., objects of
     * this database that are already in the target tablespace.  We can't
     * allow the move in such a case, because we would need to change those
     * relations' pg_class.reltablespace entries to zero, and we don't have
     * access to the DB's pg_class to do so.
     */
    dstdir = AllocateDir(dst_dbpath);
    if !dstdir.is_null() {
        loop {
            xlde = ReadDir(dstdir, dst_dbpath);
            if xlde.is_null() {
                break;
            }
            if strcmp((*xlde).d_name.as_ptr(), c".".as_ptr()) == 0
                || strcmp((*xlde).d_name.as_ptr(), c"..".as_ptr()) == 0
            {
                continue;
            }

            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "some relations of database \"%s\" are already in tablespace \"%s\"",
                    dbname,
                    tblspcname
                ),
                errhint!(
                    "You must move them back to the database's default tablespace before using this command."
                )
            );
        }

        FreeDir(dstdir);

        /*
         * The directory exists but is empty. We must remove it before using
         * the copydir function.
         */
        if rmdir(dst_dbpath) != 0 {
            elog!(ERROR, "could not remove directory \"%s\": %m", dst_dbpath);
        }
    }

    /*
     * Use an ENSURE block to make sure we remove the debris if the copy fails
     * (eg, due to out-of-disk-space).  This is not a 100% solution, because
     * of the possibility of failure during transaction commit, but it should
     * handle most scenarios.
     */
    fparms.dest_dboid = db_id;
    fparms.dest_tsoid = dst_tblspcoid;

    /*
     * PG_ENSURE_ERROR_CLEANUP(movedb_failure_callback,
     *                         PointerGetDatum(&fparms));
     * { ... }
     * PG_END_ENSURE_ERROR_CLEANUP(movedb_failure_callback,
     *                             PointerGetDatum(&fparms));
     *
     * One call of the twin in storage/ipc.rs, the block as its closure.
     * The body writes scankey (through a pointer, in ScanKeyInit()),
     * sysscan, oldtuple and newtuple, all declared with initializers above;
     * nothing reads them after the block.
     */
    PG_ENSURE_ERROR_CLEANUP(
        Some(movedb_failure_callback),
        PointerGetDatum(&raw const fparms),
        || {
            /* = {0} in the C */
            let mut new_record: [Datum; Natts_pg_database as usize] =
                [0; Natts_pg_database as usize];
            let new_record_nulls: [bool; Natts_pg_database as usize] =
                [false; Natts_pg_database as usize];
            let mut new_record_repl: [bool; Natts_pg_database as usize] =
                [false; Natts_pg_database as usize];

            /*
             * Copy files from the old tablespace to the new one
             */
            copydir(src_dbpath, dst_dbpath, false);

            /*
             * Record the filesystem change in XLOG
             */
            {
                let mut xlrec = MaybeUninit::<xl_dbase_create_file_copy_rec>::uninit();

                (*xlrec.as_mut_ptr()).db_id = db_id;
                (*xlrec.as_mut_ptr()).tablespace_id = dst_tblspcoid;
                (*xlrec.as_mut_ptr()).src_db_id = db_id;
                (*xlrec.as_mut_ptr()).src_tablespace_id = src_tblspcoid;

                XLogBeginInsert();
                XLogRegisterData(
                    xlrec.as_ptr() as *const c_void,
                    size_of::<xl_dbase_create_file_copy_rec>() as uint32,
                );

                let _ = XLogInsert(
                    RM_DBASE_ID as RmgrId,
                    (XLOG_DBASE_CREATE_FILE_COPY | XLR_SPECIAL_REL_UPDATE) as uint8,
                );
            }

            /*
             * Update the database's pg_database tuple
             */
            ScanKeyInit(
                &raw mut scankey,
                Anum_pg_database_datname as AttrNumber,
                BTEqualStrategyNumber as StrategyNumber,
                F_NAMEEQ as RegProcedure,
                CStringGetDatum(dbname),
            );
            sysscan = systable_beginscan(
                pgdbrel,
                DatabaseNameIndexId as Oid,
                true,
                null_mut(),
                1,
                &raw mut scankey,
            );
            oldtuple = systable_getnext(sysscan);
            if !HeapTupleIsValid(oldtuple) {
                /* shouldn't happen... */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_DATABASE),
                    errmsg!("database \"%s\" does not exist", dbname)
                );
            }
            LockTuple(
                pgdbrel,
                &raw const (*oldtuple).t_self,
                InplaceUpdateTupleLock as LOCKMODE,
            );

            new_record[(Anum_pg_database_dattablespace - 1) as usize] =
                ObjectIdGetDatum(dst_tblspcoid);
            new_record_repl[(Anum_pg_database_dattablespace - 1) as usize] = true;

            newtuple = heap_modify_tuple(
                oldtuple,
                RelationGetDescr(pgdbrel),
                new_record.as_ptr(),
                new_record_nulls.as_ptr(),
                new_record_repl.as_ptr(),
            );
            CatalogTupleUpdate(pgdbrel, &raw const (*oldtuple).t_self, newtuple);
            UnlockTuple(
                pgdbrel,
                &raw const (*oldtuple).t_self,
                InplaceUpdateTupleLock as LOCKMODE,
            );

            InvokeObjectPostAlterHook(DatabaseRelationId as Oid, db_id, 0);

            systable_endscan(sysscan);

            /*
             * Force another checkpoint here.  As in CREATE DATABASE, this
             * is to ensure that we don't have to replay a committed
             * XLOG_DBASE_CREATE_FILE_COPY operation, which would cause us
             * to lose any unlogged operations done in the new DB
             * tablespace before the next checkpoint.
             */
            RequestCheckpoint(CHECKPOINT_FAST | CHECKPOINT_FORCE | CHECKPOINT_WAIT);

            /*
             * Force synchronous commit, thus minimizing the window between
             * copying the database files and committal of the
             * transaction. If we crash before committing, we'll leave an
             * orphaned set of files on disk, which is not fatal but not
             * good either.
             */
            ForceSyncCommit();

            /*
             * Close pg_database, but keep lock till commit.
             */
            table_close(pgdbrel, NoLock as LOCKMODE);
        },
    );

    /*
     * Commit the transaction so that the pg_database update is committed. If
     * we crash while removing files, the database won't be corrupt, we'll
     * just leave some orphaned files in the old directory.
     *
     * (This is OK because we know we aren't inside a transaction block.)
     *
     * XXX would it be safe/better to do this inside the ensure block?	Not
     * convinced it's a good idea; consider elog just after the transaction
     * really commits.
     */
    PopActiveSnapshot();
    CommitTransactionCommand();

    /* Start new transaction for the remaining work; don't need a snapshot */
    StartTransactionCommand();

    /*
     * Remove files from the old tablespace
     */
    if !rmtree(src_dbpath, true) {
        ereport!(
            WARNING,
            errmsg!(
                "some useless files may be left behind in old database directory \"%s\"",
                src_dbpath
            )
        );
    }

    /*
     * Record the filesystem change in XLOG
     */
    {
        let mut xlrec = MaybeUninit::<xl_dbase_drop_rec>::uninit();

        (*xlrec.as_mut_ptr()).db_id = db_id;
        (*xlrec.as_mut_ptr()).ntablespaces = 1;

        XLogBeginInsert();
        XLogRegisterData(
            xlrec.as_ptr() as *const c_void,
            size_of::<xl_dbase_drop_rec>() as uint32,
        );
        XLogRegisterData(
            (&raw const src_tblspcoid) as *const c_void,
            size_of::<Oid>() as uint32,
        );

        let _ = XLogInsert(
            RM_DBASE_ID as RmgrId,
            (XLOG_DBASE_DROP | XLR_SPECIAL_REL_UPDATE) as uint8,
        );
    }

    /* Now it's safe to release the database lock */
    UnlockSharedObjectForSession(
        DatabaseRelationId as Oid,
        db_id,
        0,
        AccessExclusiveLock as LOCKMODE,
    );

    pfree(src_dbpath as *mut c_void);
    pfree(dst_dbpath as *mut c_void);
}

/* Error cleanup callback for movedb */
unsafe extern "C" fn movedb_failure_callback(code: c_int, arg: Datum) {
    let _ = code;
    let fparms: *mut movedb_failure_params = DatumGetPointer(arg) as *mut movedb_failure_params;
    let dstpath: *mut c_char;

    /* Get rid of anything we managed to copy to the target directory */
    dstpath = GetDatabasePath((*fparms).dest_dboid, (*fparms).dest_tsoid);

    let _ = rmtree(dstpath, true);

    pfree(dstpath as *mut c_void);
}

/*
 * Process options and call dropdb function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DropDatabase(pstate: *mut ParseState, stmt: *mut DropdbStmt) {
    pg_func!(DropDatabase);

    let mut force: bool = false;
    let mut lc: *mut ListCell;

    foreach!(lc, (*stmt).options, {
        let opt: *mut DefElem = *lfirst(lc) as *mut DefElem;

        if strcmp((*opt).defname, c"force".as_ptr()) == 0 {
            force = true;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "unrecognized %s option \"%s\"",
                    c"DROP DATABASE".as_ptr(),
                    (*opt).defname
                ),
                parser_errposition(pstate, (*opt).location)
            );
        }
    });

    dropdb((*stmt).dbname, (*stmt).missing_ok, force);
}

/*
 * ALTER DATABASE name ...
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterDatabase(
    pstate: *mut ParseState,
    stmt: *mut AlterDatabaseStmt,
    isTopLevel: bool,
) -> Oid {
    pg_func!(AlterDatabase);

    let rel: Relation;
    let dboid: Oid;
    let tuple: HeapTuple;
    let newtuple: HeapTuple;
    let datform: Form_pg_database;
    let mut scankey = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let mut option: *mut ListCell;
    let mut dbistemplate: bool = false;
    let mut dballowconnections: bool = true;
    let mut dbconnlimit: c_int = DATCONNLIMIT_UNLIMITED;
    let mut distemplate: *mut DefElem = null_mut();
    let mut dallowconnections: *mut DefElem = null_mut();
    let mut dconnlimit: *mut DefElem = null_mut();
    let mut dtablespace: *mut DefElem = null_mut();
    let mut new_record: [Datum; Natts_pg_database as usize] = [0; Natts_pg_database as usize];
    let new_record_nulls: [bool; Natts_pg_database as usize] = [false; Natts_pg_database as usize];
    let mut new_record_repl: [bool; Natts_pg_database as usize] =
        [false; Natts_pg_database as usize];

    /* Extract options from the statement node tree */
    foreach!(option, (*stmt).options, {
        let defel: *mut DefElem = *lfirst(option) as *mut DefElem;

        if strcmp((*defel).defname, c"is_template".as_ptr()) == 0 {
            if !distemplate.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            distemplate = defel;
        } else if strcmp((*defel).defname, c"allow_connections".as_ptr()) == 0 {
            if !dallowconnections.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dallowconnections = defel;
        } else if strcmp((*defel).defname, c"connection_limit".as_ptr()) == 0 {
            if !dconnlimit.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dconnlimit = defel;
        } else if strcmp((*defel).defname, c"tablespace".as_ptr()) == 0 {
            if !dtablespace.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            dtablespace = defel;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("option \"%s\" not recognized", (*defel).defname),
                parser_errposition(pstate, (*defel).location)
            );
        }
    });

    if !dtablespace.is_null() {
        /*
         * While the SET TABLESPACE syntax doesn't allow any other options,
         * somebody could write "WITH TABLESPACE ...".  Forbid any other
         * options from being specified in that case.
         */
        if list_length((*stmt).options) != 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "option \"%s\" cannot be specified with other options",
                    (*dtablespace).defname
                ),
                parser_errposition(pstate, (*dtablespace).location)
            );
        }
        /* this case isn't allowed within a transaction block */
        PreventInTransactionBlock(isTopLevel, c"ALTER DATABASE SET TABLESPACE".as_ptr());
        movedb((*stmt).dbname, defGetString(dtablespace));
        return InvalidOid;
    }

    if !distemplate.is_null() && !(*distemplate).arg.is_null() {
        dbistemplate = defGetBoolean(distemplate);
    }
    if !dallowconnections.is_null() && !(*dallowconnections).arg.is_null() {
        dballowconnections = defGetBoolean(dallowconnections);
    }
    if !dconnlimit.is_null() && !(*dconnlimit).arg.is_null() {
        dbconnlimit = defGetInt32(dconnlimit);
        if dbconnlimit < DATCONNLIMIT_UNLIMITED {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("invalid connection limit: %d", dbconnlimit)
            );
        }
    }

    /*
     * Get the old tuple.  We don't need a lock on the database per se,
     * because we're not going to do anything that would mess up incoming
     * connections.
     */
    rel = table_open(DatabaseRelationId as Oid, RowExclusiveLock as LOCKMODE);
    ScanKeyInit(
        scankey.as_mut_ptr(),
        Anum_pg_database_datname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum((*stmt).dbname),
    );
    scan = systable_beginscan(
        rel,
        DatabaseNameIndexId as Oid,
        true,
        null_mut(),
        1,
        scankey.as_mut_ptr(),
    );
    tuple = systable_getnext(scan);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_DATABASE),
            errmsg!("database \"%s\" does not exist", (*stmt).dbname)
        );
    }
    LockTuple(
        rel,
        &raw const (*tuple).t_self,
        InplaceUpdateTupleLock as LOCKMODE,
    );

    datform = GETSTRUCT(tuple) as Form_pg_database;
    dboid = (*datform).oid;

    if database_is_invalid_form(datform) {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("cannot alter invalid database \"%s\"", (*stmt).dbname),
            errhint!("Use DROP DATABASE to drop invalid databases.")
        );
    }

    if !object_ownercheck(DatabaseRelationId as Oid, dboid, GetUserId()) {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_DATABASE, (*stmt).dbname);
    }

    /*
     * In order to avoid getting locked out and having to go through
     * standalone mode, we refuse to disallow connections to the database
     * we're currently connected to.  Lockout can still happen with concurrent
     * sessions but the likeliness of that is not high enough to worry about.
     */
    if !dballowconnections && dboid == MyDatabaseId {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot disallow connections for current database")
        );
    }

    /*
     * Build an updated tuple, perusing the information just obtained
     */
    if !distemplate.is_null() {
        new_record[(Anum_pg_database_datistemplate - 1) as usize] = BoolGetDatum(dbistemplate);
        new_record_repl[(Anum_pg_database_datistemplate - 1) as usize] = true;
    }
    if !dallowconnections.is_null() {
        new_record[(Anum_pg_database_datallowconn - 1) as usize] = BoolGetDatum(dballowconnections);
        new_record_repl[(Anum_pg_database_datallowconn - 1) as usize] = true;
    }
    if !dconnlimit.is_null() {
        new_record[(Anum_pg_database_datconnlimit - 1) as usize] = Int32GetDatum(dbconnlimit);
        new_record_repl[(Anum_pg_database_datconnlimit - 1) as usize] = true;
    }

    newtuple = heap_modify_tuple(
        tuple,
        RelationGetDescr(rel),
        new_record.as_ptr(),
        new_record_nulls.as_ptr(),
        new_record_repl.as_ptr(),
    );
    CatalogTupleUpdate(rel, &raw const (*tuple).t_self, newtuple);
    UnlockTuple(
        rel,
        &raw const (*tuple).t_self,
        InplaceUpdateTupleLock as LOCKMODE,
    );

    InvokeObjectPostAlterHook(DatabaseRelationId as Oid, dboid, 0);

    systable_endscan(scan);

    /* Close pg_database, but keep lock till commit */
    table_close(rel, NoLock as LOCKMODE);

    dboid
}

/*
 * ALTER DATABASE name REFRESH COLLATION VERSION
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterDatabaseRefreshColl(
    stmt: *mut AlterDatabaseRefreshCollStmt,
) -> ObjectAddress {
    pg_func!(AlterDatabaseRefreshColl);

    let rel: Relation;
    let mut scankey = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let db_id: Oid;
    let tuple: HeapTuple;
    let datForm: Form_pg_database;
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */
    let mut datum: Datum;
    /* uninitialized in the C; filled in by heap_getattr */
    let mut isnull: bool = false;
    let oldversion: *mut c_char;
    let newversion: *mut c_char;

    rel = table_open(DatabaseRelationId as Oid, RowExclusiveLock as LOCKMODE);
    ScanKeyInit(
        scankey.as_mut_ptr(),
        Anum_pg_database_datname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum((*stmt).dbname),
    );
    scan = systable_beginscan(
        rel,
        DatabaseNameIndexId as Oid,
        true,
        null_mut(),
        1,
        scankey.as_mut_ptr(),
    );
    tuple = systable_getnext(scan);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_DATABASE),
            errmsg!("database \"%s\" does not exist", (*stmt).dbname)
        );
    }

    datForm = GETSTRUCT(tuple) as Form_pg_database;
    db_id = (*datForm).oid;

    if !object_ownercheck(DatabaseRelationId as Oid, db_id, GetUserId()) {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_DATABASE, (*stmt).dbname);
    }
    LockTuple(
        rel,
        &raw const (*tuple).t_self,
        InplaceUpdateTupleLock as LOCKMODE,
    );

    datum = heap_getattr(
        tuple,
        Anum_pg_database_datcollversion,
        RelationGetDescr(rel),
        &raw mut isnull,
    );
    oldversion = if isnull {
        null_mut()
    } else {
        TextDatumGetCString(datum)
    };

    if (*datForm).datlocprovider as c_int == COLLPROVIDER_LIBC as c_int {
        datum = heap_getattr(
            tuple,
            Anum_pg_database_datcollate,
            RelationGetDescr(rel),
            &raw mut isnull,
        );
        if isnull {
            elog!(ERROR, "unexpected null in pg_database");
        }
    } else {
        datum = heap_getattr(
            tuple,
            Anum_pg_database_datlocale,
            RelationGetDescr(rel),
            &raw mut isnull,
        );
        if isnull {
            elog!(ERROR, "unexpected null in pg_database");
        }
    }

    newversion =
        get_collation_actual_version((*datForm).datlocprovider, TextDatumGetCString(datum));

    /* cannot change from NULL to non-NULL or vice versa */
    if (oldversion.is_null() && !newversion.is_null())
        || (!oldversion.is_null() && newversion.is_null())
    {
        elog!(ERROR, "invalid collation version change");
    } else if !oldversion.is_null() && !newversion.is_null() && strcmp(newversion, oldversion) != 0
    {
        let nulls: [bool; Natts_pg_database as usize] = [false; Natts_pg_database as usize];
        let mut replaces: [bool; Natts_pg_database as usize] = [false; Natts_pg_database as usize];
        let mut values: [Datum; Natts_pg_database as usize] = [0; Natts_pg_database as usize];
        let newtuple: HeapTuple;

        ereport!(
            NOTICE,
            errmsg!("changing version from %s to %s", oldversion, newversion)
        );

        values[(Anum_pg_database_datcollversion - 1) as usize] = CStringGetTextDatum(newversion);
        replaces[(Anum_pg_database_datcollversion - 1) as usize] = true;

        newtuple = heap_modify_tuple(
            tuple,
            RelationGetDescr(rel),
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );
        CatalogTupleUpdate(rel, &raw const (*tuple).t_self, newtuple);
        heap_freetuple(newtuple);
    } else {
        ereport!(NOTICE, errmsg!("version has not changed"));
    }
    UnlockTuple(
        rel,
        &raw const (*tuple).t_self,
        InplaceUpdateTupleLock as LOCKMODE,
    );

    InvokeObjectPostAlterHook(DatabaseRelationId as Oid, db_id, 0);

    ObjectAddressSet(&raw mut address, DatabaseRelationId as Oid, db_id);

    systable_endscan(scan);

    table_close(rel, NoLock as LOCKMODE);

    address
}

/*
 * ALTER DATABASE name SET ...
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterDatabaseSet(stmt: *mut AlterDatabaseSetStmt) -> Oid {
    pg_func!(AlterDatabaseSet);

    let datid: Oid = get_database_oid((*stmt).dbname, false);

    /*
     * Obtain a lock on the database and make sure it didn't go away in the
     * meantime.
     */
    shdepLockAndCheckObject(DatabaseRelationId as Oid, datid);

    if !object_ownercheck(DatabaseRelationId as Oid, datid, GetUserId()) {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_DATABASE, (*stmt).dbname);
    }

    AlterSetting(datid, InvalidOid, (*stmt).setstmt);

    UnlockSharedObject(
        DatabaseRelationId as Oid,
        datid,
        0,
        AccessShareLock as LOCKMODE,
    );

    datid
}

/*
 * ALTER DATABASE name OWNER TO newowner
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterDatabaseOwner(
    dbname: *const c_char,
    newOwnerId: Oid,
) -> ObjectAddress {
    pg_func!(AlterDatabaseOwner);

    let db_id: Oid;
    let tuple: HeapTuple;
    let rel: Relation;
    let mut scankey = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let datForm: Form_pg_database;
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */

    /*
     * Get the old tuple.  We don't need a lock on the database per se,
     * because we're not going to do anything that would mess up incoming
     * connections.
     */
    rel = table_open(DatabaseRelationId as Oid, RowExclusiveLock as LOCKMODE);
    ScanKeyInit(
        scankey.as_mut_ptr(),
        Anum_pg_database_datname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(dbname),
    );
    scan = systable_beginscan(
        rel,
        DatabaseNameIndexId as Oid,
        true,
        null_mut(),
        1,
        scankey.as_mut_ptr(),
    );
    tuple = systable_getnext(scan);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_DATABASE),
            errmsg!("database \"%s\" does not exist", dbname)
        );
    }

    datForm = GETSTRUCT(tuple) as Form_pg_database;
    db_id = (*datForm).oid;

    /*
     * If the new owner is the same as the existing owner, consider the
     * command to have succeeded.  This is to be consistent with other
     * objects.
     */
    if (*datForm).datdba != newOwnerId {
        /* uninitialized in the C */
        let mut repl_val: [Datum; Natts_pg_database as usize] = [0; Natts_pg_database as usize];
        let repl_null: [bool; Natts_pg_database as usize] = [false; Natts_pg_database as usize];
        let mut repl_repl: [bool; Natts_pg_database as usize] = [false; Natts_pg_database as usize];
        let newAcl: *mut Acl;
        let aclDatum: Datum;
        /* uninitialized in the C; filled in by heap_getattr */
        let mut isNull: bool = false;
        let newtuple: HeapTuple;

        /* Otherwise, must be owner of the existing object */
        if !object_ownercheck(DatabaseRelationId as Oid, db_id, GetUserId()) {
            aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_DATABASE, dbname);
        }

        /* Must be able to become new owner */
        check_can_set_role(GetUserId(), newOwnerId);

        /*
         * must have createdb rights
         *
         * NOTE: This is different from other alter-owner checks in that the
         * current user is checked for createdb privileges instead of the
         * destination owner.  This is consistent with the CREATE case for
         * databases.  Because superusers will always have this right, we need
         * no special case for them.
         */
        if !have_createdb_privilege() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("permission denied to change owner of database")
            );
        }

        LockTuple(
            rel,
            &raw const (*tuple).t_self,
            InplaceUpdateTupleLock as LOCKMODE,
        );

        repl_repl[(Anum_pg_database_datdba - 1) as usize] = true;
        repl_val[(Anum_pg_database_datdba - 1) as usize] = ObjectIdGetDatum(newOwnerId);

        /*
         * Determine the modified ACL for the new owner.  This is only
         * necessary when the ACL is non-null.
         */
        aclDatum = heap_getattr(
            tuple,
            Anum_pg_database_datacl,
            RelationGetDescr(rel),
            &raw mut isNull,
        );
        if !isNull {
            newAcl = aclnewowner(DatumGetAclP(aclDatum), (*datForm).datdba, newOwnerId);
            repl_repl[(Anum_pg_database_datacl - 1) as usize] = true;
            repl_val[(Anum_pg_database_datacl - 1) as usize] = PointerGetDatum(newAcl);
        }

        newtuple = heap_modify_tuple(
            tuple,
            RelationGetDescr(rel),
            repl_val.as_ptr(),
            repl_null.as_ptr(),
            repl_repl.as_ptr(),
        );
        CatalogTupleUpdate(rel, &raw const (*newtuple).t_self, newtuple);
        UnlockTuple(
            rel,
            &raw const (*tuple).t_self,
            InplaceUpdateTupleLock as LOCKMODE,
        );

        heap_freetuple(newtuple);

        /* Update owner dependency reference */
        changeDependencyOnOwner(DatabaseRelationId as Oid, db_id, newOwnerId);
    }

    InvokeObjectPostAlterHook(DatabaseRelationId as Oid, db_id, 0);

    ObjectAddressSet(&raw mut address, DatabaseRelationId as Oid, db_id);

    systable_endscan(scan);

    /* Close pg_database, but keep lock till commit */
    table_close(rel, NoLock as LOCKMODE);

    address
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_database_collation_actual_version(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_database_collation_actual_version);

    let dbid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tp: HeapTuple;
    let datlocprovider: c_char;
    let datum: Datum;
    let version: *mut c_char;

    tp = SearchSysCache1(DATABASEOID, ObjectIdGetDatum(dbid));
    if !HeapTupleIsValid(tp) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("database with OID %u does not exist", dbid)
        );
    }

    datlocprovider = (*(GETSTRUCT(tp) as Form_pg_database)).datlocprovider;

    if datlocprovider as c_int == COLLPROVIDER_LIBC as c_int {
        datum = SysCacheGetAttrNotNull(DATABASEOID, tp, Anum_pg_database_datcollate as AttrNumber);
    } else {
        datum = SysCacheGetAttrNotNull(DATABASEOID, tp, Anum_pg_database_datlocale as AttrNumber);
    }

    version = get_collation_actual_version(datlocprovider, TextDatumGetCString(datum));

    ReleaseSysCache(tp);

    if !version.is_null() {
        /* PG_RETURN_TEXT_P() */
        PointerGetDatum(cstring_to_text(version))
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

/*
 * Helper functions
 */

/*
 * Look up info about the database named "name".  If the database exists,
 * obtain the specified lock type on it, fill in any of the remaining
 * parameters that aren't NULL, and return true.  If no such database,
 * return false.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn get_db_info(
    name: *const c_char,
    lockmode: LOCKMODE,
    dbIdP: *mut Oid,
    ownerIdP: *mut Oid,
    encodingP: *mut c_int,
    dbIsTemplateP: *mut bool,
    dbAllowConnP: *mut bool,
    dbHasLoginEvtP: *mut bool,
    dbFrozenXidP: *mut TransactionId,
    dbMinMultiP: *mut MultiXactId,
    dbTablespace: *mut Oid,
    dbCollate: *mut *mut c_char,
    dbCtype: *mut *mut c_char,
    dbLocale: *mut *mut c_char,
    dbIcurules: *mut *mut c_char,
    dbLocProvider: *mut c_char,
    dbCollversion: *mut *mut c_char,
) -> bool {
    let mut result: bool = false;
    let relation: Relation;

    Assert!(!name.is_null());

    /* Caller may wish to grab a better lock on pg_database beforehand... */
    relation = table_open(DatabaseRelationId as Oid, AccessShareLock as LOCKMODE);

    /*
     * Loop covers the rare case where the database is renamed before we can
     * lock it.  We try again just in case we can find a new one of the same
     * name.
     */
    loop {
        let mut scanKey = MaybeUninit::<ScanKeyData>::uninit();
        let scan: SysScanDesc;
        let mut tuple: HeapTuple;
        let dbOid: Oid;

        /*
         * there's no syscache for database-indexed-by-name, so must do it the
         * hard way
         */
        ScanKeyInit(
            scanKey.as_mut_ptr(),
            Anum_pg_database_datname as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_NAMEEQ as RegProcedure,
            CStringGetDatum(name),
        );

        scan = systable_beginscan(
            relation,
            DatabaseNameIndexId as Oid,
            true,
            null_mut(),
            1,
            scanKey.as_mut_ptr(),
        );

        tuple = systable_getnext(scan);

        if !HeapTupleIsValid(tuple) {
            /* definitely no database of that name */
            systable_endscan(scan);
            break;
        }

        dbOid = (*(GETSTRUCT(tuple) as Form_pg_database)).oid;

        systable_endscan(scan);

        /*
         * Now that we have a database OID, we can try to lock the DB.
         */
        if lockmode != NoLock as LOCKMODE {
            LockSharedObject(DatabaseRelationId as Oid, dbOid, 0, lockmode);
        }

        /*
         * And now, re-fetch the tuple by OID.  If it's still there and still
         * the same name, we win; else, drop the lock and loop back to try
         * again.
         */
        tuple = SearchSysCache1(DATABASEOID, ObjectIdGetDatum(dbOid));
        if HeapTupleIsValid(tuple) {
            let dbform: Form_pg_database = GETSTRUCT(tuple) as Form_pg_database;

            if strcmp(name, NameStr(&raw const (*dbform).datname)) == 0 {
                let mut datum: Datum;
                /* uninitialized in the C; filled in by SysCacheGetAttr */
                let mut isnull: bool = false;

                /* oid of the database */
                if !dbIdP.is_null() {
                    *dbIdP = dbOid;
                }
                /* oid of the owner */
                if !ownerIdP.is_null() {
                    *ownerIdP = (*dbform).datdba;
                }
                /* character encoding */
                if !encodingP.is_null() {
                    *encodingP = (*dbform).encoding;
                }
                /* allowed as template? */
                if !dbIsTemplateP.is_null() {
                    *dbIsTemplateP = (*dbform).datistemplate;
                }
                /* Has on login event trigger? */
                if !dbHasLoginEvtP.is_null() {
                    *dbHasLoginEvtP = (*dbform).dathasloginevt;
                }
                /* allowing connections? */
                if !dbAllowConnP.is_null() {
                    *dbAllowConnP = (*dbform).datallowconn;
                }
                /* limit of frozen XIDs */
                if !dbFrozenXidP.is_null() {
                    *dbFrozenXidP = (*dbform).datfrozenxid;
                }
                /* minimum MultiXactId */
                if !dbMinMultiP.is_null() {
                    *dbMinMultiP = (*dbform).datminmxid;
                }
                /* default tablespace for this database */
                if !dbTablespace.is_null() {
                    *dbTablespace = (*dbform).dattablespace;
                }
                /* default locale settings for this database */
                if !dbLocProvider.is_null() {
                    *dbLocProvider = (*dbform).datlocprovider;
                }
                if !dbCollate.is_null() {
                    datum = SysCacheGetAttrNotNull(
                        DATABASEOID,
                        tuple,
                        Anum_pg_database_datcollate as AttrNumber,
                    );
                    *dbCollate = TextDatumGetCString(datum);
                }
                if !dbCtype.is_null() {
                    datum = SysCacheGetAttrNotNull(
                        DATABASEOID,
                        tuple,
                        Anum_pg_database_datctype as AttrNumber,
                    );
                    *dbCtype = TextDatumGetCString(datum);
                }
                if !dbLocale.is_null() {
                    datum = SysCacheGetAttr(
                        DATABASEOID,
                        tuple,
                        Anum_pg_database_datlocale as AttrNumber,
                        &raw mut isnull,
                    );
                    if isnull {
                        *dbLocale = null_mut();
                    } else {
                        *dbLocale = TextDatumGetCString(datum);
                    }
                }
                if !dbIcurules.is_null() {
                    datum = SysCacheGetAttr(
                        DATABASEOID,
                        tuple,
                        Anum_pg_database_daticurules as AttrNumber,
                        &raw mut isnull,
                    );
                    if isnull {
                        *dbIcurules = null_mut();
                    } else {
                        *dbIcurules = TextDatumGetCString(datum);
                    }
                }
                if !dbCollversion.is_null() {
                    datum = SysCacheGetAttr(
                        DATABASEOID,
                        tuple,
                        Anum_pg_database_datcollversion as AttrNumber,
                        &raw mut isnull,
                    );
                    if isnull {
                        *dbCollversion = null_mut();
                    } else {
                        *dbCollversion = TextDatumGetCString(datum);
                    }
                }
                ReleaseSysCache(tuple);
                result = true;
                break;
            }
            /* can only get here if it was just renamed */
            ReleaseSysCache(tuple);
        }

        if lockmode != NoLock as LOCKMODE {
            UnlockSharedObject(DatabaseRelationId as Oid, dbOid, 0, lockmode);
        }
    }

    table_close(relation, AccessShareLock as LOCKMODE);

    result
}

/* Check if current user has createdb privileges */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn have_createdb_privilege() -> bool {
    let mut result: bool = false;
    let utup: HeapTuple;

    /* Superusers can always do everything */
    if superuser() {
        return true;
    }

    utup = SearchSysCache1(AUTHOID, ObjectIdGetDatum(GetUserId()));
    if HeapTupleIsValid(utup) {
        result = (*(GETSTRUCT(utup) as Form_pg_authid)).rolcreatedb;
        ReleaseSysCache(utup);
    }
    result
}

/*
 * Remove tablespace directories
 *
 * We don't know what tablespaces db_id is using, so iterate through all
 * tablespaces removing <tablespace>/db_id
 */
unsafe fn remove_dbtablespaces(db_id: Oid) {
    pg_func!(remove_dbtablespaces);

    let rel: Relation;
    let scan: TableScanDesc;
    let mut tuple: HeapTuple;
    let mut ltblspc: *mut List = NIL;
    let mut cell: *mut ListCell;
    let ntblspc: c_int;
    let mut i: c_int;
    let tablespace_ids: *mut Oid;

    rel = table_open(TableSpaceRelationId as Oid, AccessShareLock as LOCKMODE);
    scan = table_beginscan_catalog(rel, 0, null_mut());
    loop {
        tuple = heap_getnext(scan, ForwardScanDirection);
        if tuple.is_null() {
            break;
        }
        let spcform: Form_pg_tablespace = GETSTRUCT(tuple) as Form_pg_tablespace;
        let dsttablespace: Oid = (*spcform).oid;
        let dstpath: *mut c_char;
        let mut st = MaybeUninit::<stat>::uninit();

        /* Don't mess with the global tablespace */
        if dsttablespace == GLOBALTABLESPACE_OID as Oid {
            continue;
        }

        dstpath = GetDatabasePath(db_id, dsttablespace);

        if lstat(dstpath, st.as_mut_ptr()) < 0 || S_ISDIR((*st.as_ptr()).st_mode) == 0 {
            /* Assume we can ignore it */
            pfree(dstpath as *mut c_void);
            continue;
        }

        if !rmtree(dstpath, true) {
            ereport!(
                WARNING,
                errmsg!(
                    "some useless files may be left behind in old database directory \"%s\"",
                    dstpath
                )
            );
        }

        ltblspc = lappend_oid(ltblspc, dsttablespace);
        pfree(dstpath as *mut c_void);
    }

    ntblspc = list_length(ltblspc);
    if ntblspc == 0 {
        table_endscan(scan);
        table_close(rel, AccessShareLock as LOCKMODE);
        return;
    }

    /* int * size_t is computed in size_t */
    tablespace_ids = palloc((ntblspc as usize).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    i = 0;
    foreach!(cell, ltblspc, {
        /* tablespace_ids[i++] = lfirst_oid(cell); i < ntblspc */
        *tablespace_ids.offset(i as isize) = lfirst_oid(cell);
        i += 1;
    });

    /* Record the filesystem change in XLOG */
    {
        let mut xlrec = MaybeUninit::<xl_dbase_drop_rec>::uninit();

        (*xlrec.as_mut_ptr()).db_id = db_id;
        (*xlrec.as_mut_ptr()).ntablespaces = ntblspc;

        XLogBeginInsert();
        XLogRegisterData(
            xlrec.as_ptr() as *const c_void,
            MinSizeOfDbaseDropRec as uint32,
        );
        /* int * size_t is computed in size_t, then converted to uint32 */
        XLogRegisterData(
            tablespace_ids as *const c_void,
            (ntblspc as usize).wrapping_mul(size_of::<Oid>()) as uint32,
        );

        let _ = XLogInsert(
            RM_DBASE_ID as RmgrId,
            (XLOG_DBASE_DROP | XLR_SPECIAL_REL_UPDATE) as uint8,
        );
    }

    list_free(ltblspc);
    pfree(tablespace_ids as *mut c_void);

    table_endscan(scan);
    table_close(rel, AccessShareLock as LOCKMODE);
}

/*
 * Check for existing files that conflict with a proposed new DB OID;
 * return true if there are any
 *
 * If there were a subdirectory in any tablespace matching the proposed new
 * OID, we'd get a create failure due to the duplicate name ... and then we'd
 * try to remove that already-existing subdirectory during the cleanup in
 * remove_dbtablespaces.  Nuking existing files seems like a bad idea, so
 * instead we make this extra check before settling on the OID of the new
 * database.  This exactly parallels what GetNewRelFileNumber() does for table
 * relfilenumber values.
 */
unsafe fn check_db_file_conflict(db_id: Oid) -> bool {
    let mut result: bool = false;
    let rel: Relation;
    let scan: TableScanDesc;
    let mut tuple: HeapTuple;

    rel = table_open(TableSpaceRelationId as Oid, AccessShareLock as LOCKMODE);
    scan = table_beginscan_catalog(rel, 0, null_mut());
    loop {
        tuple = heap_getnext(scan, ForwardScanDirection);
        if tuple.is_null() {
            break;
        }
        let spcform: Form_pg_tablespace = GETSTRUCT(tuple) as Form_pg_tablespace;
        let dsttablespace: Oid = (*spcform).oid;
        let dstpath: *mut c_char;
        let mut st = MaybeUninit::<stat>::uninit();

        /* Don't mess with the global tablespace */
        if dsttablespace == GLOBALTABLESPACE_OID as Oid {
            continue;
        }

        dstpath = GetDatabasePath(db_id, dsttablespace);

        if lstat(dstpath, st.as_mut_ptr()) == 0 {
            /* Found a conflicting file (or directory, whatever) */
            pfree(dstpath as *mut c_void);
            result = true;
            break;
        }

        pfree(dstpath as *mut c_void);
    }

    table_endscan(scan);
    table_close(rel, AccessShareLock as LOCKMODE);

    result
}

/*
 * Issue a suitable errdetail message for a busy database
 */
unsafe fn errdetail_busy_db(notherbackends: c_int, npreparedxacts: c_int) -> c_int {
    /* each count, an int, is converted to unsigned long for n */
    if notherbackends > 0 && npreparedxacts > 0 {
        /*
         * We don't deal with singular versus plural here, since gettext
         * doesn't support multiple plurals in one string.
         */
        errdetail!(
            "There are %d other session(s) and %d prepared transaction(s) using the database.",
            notherbackends,
            npreparedxacts
        );
    } else if notherbackends > 0 {
        errdetail_plural!(
            "There is %d other session using the database.",
            "There are %d other sessions using the database.",
            notherbackends as c_ulong,
            notherbackends
        );
    } else {
        errdetail_plural!(
            "There is %d prepared transaction using the database.",
            "There are %d prepared transactions using the database.",
            npreparedxacts as c_ulong,
            npreparedxacts
        );
    }
    0 /* just to keep ereport macro happy */
}

/*
 * get_database_oid - given a database name, look up the OID
 *
 * If missing_ok is false, throw an error if database name not found.  If
 * true, just return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_database_oid(dbname: *const c_char, missing_ok: bool) -> Oid {
    pg_func!(get_database_oid);

    let pg_database: Relation;
    let mut entry = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let scan: SysScanDesc;
    let dbtuple: HeapTuple;
    let oid: Oid;

    /*
     * There's no syscache for pg_database indexed by name, so we must look
     * the hard way.
     */
    pg_database = table_open(DatabaseRelationId as Oid, AccessShareLock as LOCKMODE);
    ScanKeyInit(
        entry.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_database_datname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(dbname),
    );
    scan = systable_beginscan(
        pg_database,
        DatabaseNameIndexId as Oid,
        true,
        null_mut(),
        1,
        entry.as_mut_ptr().cast::<ScanKeyData>(),
    );

    dbtuple = systable_getnext(scan);

    /* We assume that there can be at most one matching tuple */
    if HeapTupleIsValid(dbtuple) {
        oid = (*(GETSTRUCT(dbtuple) as Form_pg_database)).oid;
    } else {
        oid = InvalidOid;
    }

    systable_endscan(scan);
    table_close(pg_database, AccessShareLock as LOCKMODE);

    if !OidIsValid(oid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_DATABASE),
            errmsg!("database \"%s\" does not exist", dbname)
        );
    }

    oid
}

/*
 * While dropping a database the pg_database row is marked invalid, but the
 * catalog contents still exist. Connections to such a database are not
 * allowed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn database_is_invalid_form(datform: Form_pg_database) -> bool {
    (*datform).datconnlimit == DATCONNLIMIT_INVALID_DB
}

/*
 * Convenience wrapper around database_is_invalid_form()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn database_is_invalid_oid(dboid: Oid) -> bool {
    pg_func!(database_is_invalid_oid);

    let dbtup: HeapTuple;
    let dbform: Form_pg_database;
    let invalid: bool;

    dbtup = SearchSysCache1(DATABASEOID, ObjectIdGetDatum(dboid));
    if !HeapTupleIsValid(dbtup) {
        elog!(ERROR, "cache lookup failed for database %u", dboid);
    }
    dbform = GETSTRUCT(dbtup) as Form_pg_database;

    invalid = database_is_invalid_form(dbform);

    ReleaseSysCache(dbtup);

    invalid
}

/*
 * recovery_create_dbdir()
 *
 * During recovery, there's a case where we validly need to recover a missing
 * tablespace directory so that recovery can continue.  This happens when
 * recovery wants to create a database but the holding tablespace has been
 * removed before the server stopped.  Since we expect that the directory will
 * be gone before reaching recovery consistency, and we have no knowledge about
 * the tablespace other than its OID here, we create a real directory under
 * pg_tblspc here instead of restoring the symlink.
 *
 * If only_tblspc is true, then the requested directory must be in pg_tblspc/
 */
unsafe fn recovery_create_dbdir(path: *mut c_char, only_tblspc: bool) {
    pg_func!(recovery_create_dbdir);

    let mut st = MaybeUninit::<stat>::uninit();

    Assert!(RecoveryInProgress());

    if stat(path, st.as_mut_ptr()) == 0 {
        return;
    }

    if only_tblspc && strstr(path, PG_TBLSPC_DIR_SLASH.as_ptr()).is_null() {
        elog!(PANIC, "requested to created invalid directory: %s", path);
    }

    if reachedConsistency && !allow_in_place_tablespaces {
        ereport!(PANIC, errmsg!("missing directory \"%s\"", path));
    }

    elog!(
        if reachedConsistency { WARNING } else { DEBUG1 },
        "creating missing directory: %s",
        path
    );

    if pg_mkdir_p(path, pg_dir_create_mode) != 0 {
        ereport!(
            PANIC,
            errmsg!("could not create missing directory \"%s\": %m", path)
        );
    }
}

/*
 * DATABASE resource manager's routines
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dbase_redo(record: *mut XLogReaderState) {
    pg_func!(dbase_redo);

    /* uint8 & ~int is computed in int, then assigned back to uint8 */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    /* Backup blocks are not used in dbase records */
    Assert!(!XLogRecHasAnyBlockRefs(record));

    if info as c_int == XLOG_DBASE_CREATE_FILE_COPY {
        let xlrec: *mut xl_dbase_create_file_copy_rec =
            XLogRecGetData(record) as *mut xl_dbase_create_file_copy_rec;
        let src_path: *mut c_char;
        let dst_path: *mut c_char;
        let parent_path: *mut c_char;
        let mut st = MaybeUninit::<stat>::uninit();

        src_path = GetDatabasePath((*xlrec).src_db_id, (*xlrec).src_tablespace_id);
        dst_path = GetDatabasePath((*xlrec).db_id, (*xlrec).tablespace_id);

        /*
         * Our theory for replaying a CREATE is to forcibly drop the target
         * subdirectory if present, then re-copy the source data. This may be
         * more work than needed, but it is simple to implement.
         */
        if stat(dst_path, st.as_mut_ptr()) == 0 && S_ISDIR((*st.as_ptr()).st_mode) != 0 {
            if !rmtree(dst_path, true) {
                /* If this failed, copydir() below is going to error. */
                ereport!(
                    WARNING,
                    errmsg!(
                        "some useless files may be left behind in old database directory \"%s\"",
                        dst_path
                    )
                );
            }
        }

        /*
         * If the parent of the target path doesn't exist, create it now. This
         * enables us to create the target underneath later.
         */
        parent_path = pstrdup(dst_path);
        get_parent_directory(parent_path);
        if stat(parent_path, st.as_mut_ptr()) < 0 {
            if *errno() != ENOENT {
                ereport!(
                    FATAL,
                    errmsg!("could not stat directory \"%s\": %m", dst_path)
                );
            }

            /* create the parent directory if needed and valid */
            recovery_create_dbdir(parent_path, true);
        }
        pfree(parent_path as *mut c_void);

        /*
         * There's a case where the copy source directory is missing for the
         * same reason above.  Create the empty source directory so that
         * copydir below doesn't fail.  The directory will be dropped soon by
         * recovery.
         */
        if stat(src_path, st.as_mut_ptr()) < 0 && *errno() == ENOENT {
            recovery_create_dbdir(src_path, false);
        }

        /*
         * Force dirty buffers out to disk, to ensure source database is
         * up-to-date for the copy.
         */
        FlushDatabaseBuffers((*xlrec).src_db_id);

        /* Close all smgr fds in all backends. */
        WaitForProcSignalBarrier(EmitProcSignalBarrier(PROCSIGNAL_BARRIER_SMGRRELEASE));

        /*
         * Copy this subdirectory to the new location
         *
         * We don't need to copy subdirectories
         */
        copydir(src_path, dst_path, false);

        pfree(src_path as *mut c_void);
        pfree(dst_path as *mut c_void);
    } else if info as c_int == XLOG_DBASE_CREATE_WAL_LOG {
        let xlrec: *mut xl_dbase_create_wal_log_rec =
            XLogRecGetData(record) as *mut xl_dbase_create_wal_log_rec;
        let dbpath: *mut c_char;
        let parent_path: *mut c_char;

        dbpath = GetDatabasePath((*xlrec).db_id, (*xlrec).tablespace_id);

        /* create the parent directory if needed and valid */
        parent_path = pstrdup(dbpath);
        get_parent_directory(parent_path);
        recovery_create_dbdir(parent_path, true);
        pfree(parent_path as *mut c_void);

        /* Create the database directory with the version file. */
        CreateDirAndVersionFile(dbpath, (*xlrec).db_id, (*xlrec).tablespace_id, true);
        pfree(dbpath as *mut c_void);
    } else if info as c_int == XLOG_DBASE_DROP {
        let xlrec: *mut xl_dbase_drop_rec = XLogRecGetData(record) as *mut xl_dbase_drop_rec;
        let mut dst_path: *mut c_char;
        let mut i: c_int;

        if InHotStandby() {
            /*
             * Lock database while we resolve conflicts to ensure that
             * InitPostgres() cannot fully re-execute concurrently. This
             * avoids backends re-connecting automatically to same database,
             * which can happen in some cases.
             *
             * This will lock out walsenders trying to connect to db-specific
             * slots for logical decoding too, so it's safe for us to drop
             * slots.
             */
            LockSharedObjectForSession(
                DatabaseRelationId as Oid,
                (*xlrec).db_id,
                0,
                AccessExclusiveLock as LOCKMODE,
            );
            ResolveRecoveryConflictWithDatabase((*xlrec).db_id);
        }

        /* Drop any database-specific replication slots */
        ReplicationSlotsDropDBSlots((*xlrec).db_id);

        /* Drop pages for this database that are in the shared buffer cache */
        DropDatabaseBuffers((*xlrec).db_id);

        /* Also, clean out any fsync requests that might be pending in md.c */
        ForgetDatabaseSyncRequests((*xlrec).db_id);

        /* Clean out the xlog relcache too */
        XLogDropDatabase((*xlrec).db_id);

        /* Close all smgr fds in all backends. */
        WaitForProcSignalBarrier(EmitProcSignalBarrier(PROCSIGNAL_BARRIER_SMGRRELEASE));

        i = 0;
        while i < (*xlrec).ntablespaces {
            dst_path = GetDatabasePath(
                (*xlrec).db_id,
                *(&raw const (*xlrec).tablespace_ids)
                    .cast::<Oid>()
                    .offset(i as isize),
            );

            /* And remove the physical files */
            if !rmtree(dst_path, true) {
                ereport!(
                    WARNING,
                    errmsg!(
                        "some useless files may be left behind in old database directory \"%s\"",
                        dst_path
                    )
                );
            }
            pfree(dst_path as *mut c_void);
            i += 1;
        }

        if InHotStandby() {
            /*
             * Release locks prior to commit. XXX There is a race condition
             * here that may allow backends to reconnect, but the window for
             * this is small because the gap between here and commit is mostly
             * fairly small and it is unlikely that people will be dropping
             * databases that we are trying to connect to anyway.
             */
            UnlockSharedObjectForSession(
                DatabaseRelationId as Oid,
                (*xlrec).db_id,
                0,
                AccessExclusiveLock as LOCKMODE,
            );
        }
    } else {
        /* info, a uint8, is promoted to int and passed to %u */
        elog!(PANIC, "dbase_redo: unknown op code %u", info as c_uint);
    }
}

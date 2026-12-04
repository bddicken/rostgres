/*-------------------------------------------------------------------------
 *
 * basebackup.rs
 *	  code for taking a base backup and streaming it to a standby
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/backup/basebackup.rs
 *
 * Ported from basebackup.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{
    ENOENT, S_ISDIR, S_ISLNK, S_ISREG, errno, memcpy, memset, st_mtime, st_mtime_ptr, strcmp,
    strlen, strncmp, strspn,
};
use pg_sys::*;

pg_check_decl!(SendBaseBackup(_, _));

/*
 * How much data do we want to send in one CopyData message? Note that
 * this may also result in reading the underlying files in chunks of this
 * size.
 *
 * NB: The buffer size is required to be a multiple of the system block
 * size, so use that value instead if it's bigger than our preference.
 */
/* #define SINK_BUFFER_LENGTH			Max(32768, BLCKSZ) */
const SINK_BUFFER_LENGTH: c_int = if 32768 > BLCKSZ { 32768 } else { BLCKSZ };

#[repr(C)]
struct basebackup_options {
    label: *const c_char,
    progress: bool,
    fastcheckpoint: bool,
    nowait: bool,
    includewal: bool,
    incremental: bool,
    maxrate: uint32,
    sendtblspcmapfile: bool,
    send_to_client: bool,
    use_copytblspc: bool,
    target_handle: *mut BaseBackupTargetHandle,
    manifest: backup_manifest_option,
    compression: pg_compress_algorithm,
    compression_specification: pg_compress_specification,
    manifest_checksum_type: pg_checksum_type,
}

/* Layout of the C's struct (sizeof/offsetof, compiled on arm64 macOS) */
const _: () = {
    assert!(size_of::<basebackup_options>() == 80);
    assert!(offset_of!(basebackup_options, label) == 0);
    assert!(offset_of!(basebackup_options, progress) == 8);
    assert!(offset_of!(basebackup_options, fastcheckpoint) == 9);
    assert!(offset_of!(basebackup_options, nowait) == 10);
    assert!(offset_of!(basebackup_options, includewal) == 11);
    assert!(offset_of!(basebackup_options, incremental) == 12);
    assert!(offset_of!(basebackup_options, maxrate) == 16);
    assert!(offset_of!(basebackup_options, sendtblspcmapfile) == 20);
    assert!(offset_of!(basebackup_options, send_to_client) == 21);
    assert!(offset_of!(basebackup_options, use_copytblspc) == 22);
    assert!(offset_of!(basebackup_options, target_handle) == 24);
    assert!(offset_of!(basebackup_options, manifest) == 32);
    assert!(offset_of!(basebackup_options, compression) == 36);
    assert!(offset_of!(basebackup_options, compression_specification) == 40);
    assert!(offset_of!(basebackup_options, manifest_checksum_type) == 72);
};

/* #define TAR_NUM_TERMINATION_BLOCKS 2 */
const TAR_NUM_TERMINATION_BLOCKS: c_int = 2;

/*
 * StaticAssertDecl(TAR_NUM_TERMINATION_BLOCKS * TAR_BLOCK_SIZE <= BLCKSZ,
 *				 "BLCKSZ too small for " CppAsString2(TAR_NUM_TERMINATION_BLOCKS) " tar termination blocks");
 */
const _: () = assert!(
    TAR_NUM_TERMINATION_BLOCKS * TAR_BLOCK_SIZE <= BLCKSZ,
    "BLCKSZ too small for 2 tar termination blocks"
);

/* Was the backup currently in-progress initiated in recovery mode? */
static mut backup_started_in_recovery: bool = false;

/* Total number of checksum failures during base backup. */
static mut total_checksum_failures: c_longlong = 0;

/* Do not verify checksums. */
static mut noverify_checksums: bool = false;

/*
 * Definition of one element part of an exclusion list, used for paths part
 * of checksum validation or base backups.  "name" is the name of the file
 * or path to check for exclusion.  If "match_prefix" is true, any items
 * matching the name as prefix are excluded.
 */
#[repr(C)]
struct exclude_list_item {
    name: *const c_char,
    match_prefix: bool,
}

/* Layout of the C's struct (sizeof/offsetof, compiled on arm64 macOS) */
const _: () = {
    assert!(size_of::<exclude_list_item>() == 16);
    assert!(offset_of!(exclude_list_item, name) == 0);
    assert!(offset_of!(exclude_list_item, match_prefix) == 8);
};

/* the table is read-only; its pointers are to string literals, or NULL */
unsafe impl Sync for exclude_list_item {}

/*
 * `static const char *const excludeDirContents[]`: an array of pointers,
 * which Rust shares between threads only inside a wrapper that says so.
 * Each pointer points to a string literal (or is NULL) and nothing writes
 * through it.  The wrapper is transparent, so the table has the layout of
 * the C array; `.0` is the array.
 */
#[repr(transparent)]
struct ConstNames<const N: usize>([*const c_char; N]);

unsafe impl<const N: usize> Sync for ConstNames<N> {}

/*
 * The contents of these directories are removed or recreated during server
 * start so they are not included in backups.  The directories themselves are
 * kept and included as empty to preserve access permissions.
 *
 * Note: this list should be kept in sync with the filter lists in pg_rewind's
 * filemap.c.
 */
static excludeDirContents: ConstNames<8> = ConstNames([
    /*
     * Skip temporary statistics files. PG_STAT_TMP_DIR must be skipped
     * because extensions like pg_stat_statements store data there.
     */
    PG_STAT_TMP_DIR.as_ptr(),
    /*
     * It is generally not useful to backup the contents of this directory
     * even if the intention is to restore to another primary. See backup.sgml
     * for a more detailed description.
     */
    PG_REPLSLOT_DIR.as_ptr(),
    /* Contents removed on startup, see dsm_cleanup_for_mmap(). */
    PG_DYNSHMEM_DIR.as_ptr(),
    /* Contents removed on startup, see AsyncShmemInit(). */
    c"pg_notify".as_ptr(),
    /*
     * Old contents are loaded for possible debugging but are not required for
     * normal operation, see SerialInit().
     */
    c"pg_serial".as_ptr(),
    /* Contents removed on startup, see DeleteAllExportedSnapshotFiles(). */
    c"pg_snapshots".as_ptr(),
    /* Contents zeroed on startup, see StartupSUBTRANS(). */
    c"pg_subtrans".as_ptr(),
    /* end of list */
    core::ptr::null(),
]);

/* the PG_AUTOCONF_FILENAME pasted into excludeFiles' first entry */
const _: () = assert!(matches!(
    PG_AUTOCONF_FILENAME.to_bytes(),
    b"postgresql.auto.conf"
));

/*
 * List of files excluded from backups.
 */
static excludeFiles: [exclude_list_item; 9] = [
    /* Skip auto conf temporary file. */
    exclude_list_item {
        /* PG_AUTOCONF_FILENAME ".tmp" */
        name: c"postgresql.auto.conf.tmp".as_ptr(),
        match_prefix: false,
    },
    /* Skip current log file temporary file */
    exclude_list_item {
        name: LOG_METAINFO_DATAFILE_TMP.as_ptr(),
        match_prefix: false,
    },
    /*
     * Skip relation cache because it is rebuilt on startup.  This includes
     * temporary files.
     */
    exclude_list_item {
        name: RELCACHE_INIT_FILENAME.as_ptr(),
        match_prefix: true,
    },
    /*
     * backup_label and tablespace_map should not exist in a running cluster
     * capable of doing an online backup, but exclude them just in case.
     */
    exclude_list_item {
        name: BACKUP_LABEL_FILE.as_ptr(),
        match_prefix: false,
    },
    exclude_list_item {
        name: TABLESPACE_MAP.as_ptr(),
        match_prefix: false,
    },
    /*
     * If there's a backup_manifest, it belongs to a backup that was used to
     * start this server. It is *not* correct for this backup. Our
     * backup_manifest is injected into the backup separately if users want
     * it.
     */
    exclude_list_item {
        name: c"backup_manifest".as_ptr(),
        match_prefix: false,
    },
    exclude_list_item {
        name: c"postmaster.pid".as_ptr(),
        match_prefix: false,
    },
    exclude_list_item {
        name: c"postmaster.opts".as_ptr(),
        match_prefix: false,
    },
    /* end of list */
    exclude_list_item {
        name: core::ptr::null(),
        match_prefix: false,
    },
];

/* the XLOG_CONTROL_FILE pasted into "./" XLOG_CONTROL_FILE in sendDir */
const _: () = assert!(matches!(XLOG_CONTROL_FILE.to_bytes(), b"global/pg_control"));
/* the XLOGDIR pasted into XLOGDIR "/%s" in perform_base_backup */
const _: () = assert!(matches!(XLOGDIR.to_bytes(), b"pg_wal"));

/*
 * Actually do a base backup for the specified tablespaces.
 *
 * This is split out mainly to avoid complaints about "variable might be
 * clobbered by longjmp" from stupider versions of gcc.
 */
unsafe fn perform_base_backup(
    opt: *mut basebackup_options,
    sink: *mut bbsink,
    ib: *mut IncrementalBackupInfo,
) {
    pg_func!(perform_base_backup);
    /* uninitialized in the C */
    let mut state: bbsink_state = core::mem::zeroed();
    /* uninitialized in the C; assigned in the error-cleanup block */
    let mut endptr: XLogRecPtr = 0;
    let mut endtli: TimeLineID = 0;
    /* uninitialized in the C; filled in by InitializeBackupManifest */
    let mut manifest: backup_manifest_info = core::mem::zeroed();
    let backup_state: *mut BackupState;
    /* uninitialized in the C; filled in by initStringInfo */
    let mut tablespace_map: StringInfoData = core::mem::zeroed();

    /* Initial backup state, insofar as we know it now. */
    state.tablespaces = NIL;
    state.tablespace_num = 0;
    state.bytes_done = 0;
    state.bytes_total = 0;
    state.bytes_total_is_valid = false;

    /* we're going to use a BufFile, so we need a ResourceOwner */
    Assert!(!AuxProcessResourceOwner.is_null());
    Assert!(CurrentResourceOwner == AuxProcessResourceOwner || CurrentResourceOwner.is_null());
    CurrentResourceOwner = AuxProcessResourceOwner;

    backup_started_in_recovery = RecoveryInProgress();

    InitializeBackupManifest(
        &raw mut manifest,
        (*opt).manifest,
        (*opt).manifest_checksum_type,
    );

    total_checksum_failures = 0;

    /* Allocate backup related variables. */
    backup_state = palloc0_object::<BackupState>();
    initStringInfo(&raw mut tablespace_map);

    basebackup_progress_wait_checkpoint();
    do_pg_backup_start(
        (*opt).label,
        (*opt).fastcheckpoint,
        &raw mut state.tablespaces,
        backup_state,
        &raw mut tablespace_map,
    );

    state.startptr = (*backup_state).startpoint;
    state.starttli = (*backup_state).starttli;

    /*
     * Once do_pg_backup_start has been called, ensure that any failure causes
     * us to abort the backup so we don't "leak" a backup counter. For this
     * reason, *all* functionality between do_pg_backup_start() and the end of
     * do_pg_backup_stop() should be inside the error cleanup block!
     */

    /*
     * PG_ENSURE_ERROR_CLEANUP(do_pg_abort_backup, BoolGetDatum(false));
     * { ... }
     * PG_END_ENSURE_ERROR_CLEANUP(do_pg_abort_backup, BoolGetDatum(false));
     *
     * One call of the twin in storage/ipc.rs, the block as its closure.  The
     * body writes `state` (fields, and through &raw mut), `endptr` and
     * `endtli`, all declared with an initializer above; no `&mut` to any of
     * them reaches a Rust function.
     */
    PG_ENSURE_ERROR_CLEANUP(Some(do_pg_abort_backup), BoolGetDatum(false), || {
        let mut lc: *mut ListCell;
        let newti: *mut tablespaceinfo;

        /* If this is an incremental backup, execute preparatory steps. */
        if !ib.is_null() {
            PrepareForIncrementalBackup(ib, backup_state);
        }

        /* Add a node for the base directory at the end */
        newti = palloc0_object::<tablespaceinfo>();
        (*newti).size = -1;
        state.tablespaces = lappend(state.tablespaces, newti.cast::<c_void>());

        /*
         * Calculate the total backup size by summing up the size of each
         * tablespace
         */
        if (*opt).progress {
            basebackup_progress_estimate_backup_size();

            foreach!(lc, state.tablespaces, {
                let tmp: *mut tablespaceinfo = (*lfirst(lc)).cast::<tablespaceinfo>();

                if (*tmp).path.is_null() {
                    (*tmp).size = sendDir(
                        sink,
                        c".".as_ptr(),
                        1,
                        true,
                        state.tablespaces,
                        true,
                        null_mut(),
                        InvalidOid,
                        ib,
                    );
                } else {
                    (*tmp).size =
                        sendTablespace(sink, (*tmp).path, (*tmp).oid, true, null_mut(), ib);
                }
                /* uint64 += int64: the int64 is converted to uint64 */
                state.bytes_total = state.bytes_total.wrapping_add((*tmp).size as uint64);
            });
            state.bytes_total_is_valid = true;
        }

        /* notify basebackup sink about start of backup */
        bbsink_begin_backup(sink, &raw mut state, SINK_BUFFER_LENGTH);

        /* Send off our tablespaces one by one */
        foreach!(lc, state.tablespaces, {
            let ti: *mut tablespaceinfo = (*lfirst(lc)).cast::<tablespaceinfo>();

            if (*ti).path.is_null() {
                let mut sendtblspclinks: bool = true;
                let backup_label: *mut c_char;
                let controlData: *mut ControlFileData;
                let mut crc_ok: bool = false;
                let controlFile: *mut c_char;

                bbsink_begin_archive(sink, c"base.tar".as_ptr());

                /* In the main tar, include the backup_label first... */
                backup_label = build_backup_content(backup_state, false);
                sendFileWithContent(
                    sink,
                    BACKUP_LABEL_FILE.as_ptr(),
                    backup_label,
                    -1,
                    &raw mut manifest,
                );
                pfree(backup_label.cast::<c_void>());

                /* Then the tablespace_map file, if required... */
                if (*opt).sendtblspcmapfile {
                    sendFileWithContent(
                        sink,
                        TABLESPACE_MAP.as_ptr(),
                        tablespace_map.data,
                        -1,
                        &raw mut manifest,
                    );
                    sendtblspclinks = false;
                }

                /* Then the bulk of the files... */
                sendDir(
                    sink,
                    c".".as_ptr(),
                    1,
                    false,
                    state.tablespaces,
                    sendtblspclinks,
                    &raw mut manifest,
                    InvalidOid,
                    ib,
                );

                /* ... and pg_control after everything else. */
                LWLockAcquire(ControlFileLock(), LW_SHARED);
                controlData = get_controlfile(DataDir, &raw mut crc_ok);
                LWLockRelease(ControlFileLock());

                if !crc_ok {
                    ereport!(
                        ERROR,
                        errmsg!("calculated CRC checksum does not match value stored in file")
                    );
                }

                /* Send the full file, zero-padded as it is on disk */
                controlFile = palloc0(PG_CONTROL_FILE_SIZE as Size).cast::<c_char>();
                memcpy(
                    controlFile.cast::<c_void>(),
                    controlData.cast::<c_void>(),
                    size_of::<ControlFileData>(),
                );
                pfree(controlData.cast::<c_void>());

                sendFileWithContent(
                    sink,
                    XLOG_CONTROL_FILE.as_ptr(),
                    controlFile,
                    PG_CONTROL_FILE_SIZE,
                    &raw mut manifest,
                );
                pfree(controlFile.cast::<c_void>());
            } else {
                let archive_name: *mut c_char = psprintf!("%u.tar", (*ti).oid);

                bbsink_begin_archive(sink, archive_name);

                sendTablespace(sink, (*ti).path, (*ti).oid, false, &raw mut manifest, ib);
            }

            /*
             * If we're including WAL, and this is the main data directory we
             * don't treat this as the end of the tablespace. Instead, we will
             * include the xlog files below and stop afterwards. This is safe
             * since the main data directory is always sent *last*.
             */
            if (*opt).includewal && (*ti).path.is_null() {
                Assert!(lnext(state.tablespaces, lc).is_null());
            } else {
                /* Properly terminate the tarfile. */
                memset(
                    (*sink).bbs_buffer.cast::<c_void>(),
                    0,
                    (TAR_NUM_TERMINATION_BLOCKS * TAR_BLOCK_SIZE) as usize,
                );
                bbsink_archive_contents(
                    sink,
                    (TAR_NUM_TERMINATION_BLOCKS * TAR_BLOCK_SIZE) as usize,
                );

                /* OK, that's the end of the archive. */
                bbsink_end_archive(sink);
            }
        });

        basebackup_progress_wait_wal_archive(&raw mut state);
        do_pg_backup_stop(backup_state, !(*opt).nowait);

        endptr = (*backup_state).stoppoint;
        endtli = (*backup_state).stoptli;

        /* Deallocate backup-related variables. */
        pfree(tablespace_map.data.cast::<c_void>());
        pfree(backup_state.cast::<c_void>());
    });

    if (*opt).includewal {
        /*
         * We've left the last tar file "open", so we can now append the
         * required WAL files to it.
         */
        let mut pathbuf: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
        /* uninitialized in the C; set by XLogFromFileName */
        let mut segno: XLogSegNo = 0;
        let mut startsegno: XLogSegNo = 0;
        let mut endsegno: XLogSegNo = 0;
        /* uninitialized in the C; filled in by fstat and lstat */
        let mut statbuf: stat = core::mem::zeroed();
        let mut historyFileList: *mut List = NIL;
        let mut walFileList: *mut List = NIL;
        let mut firstoff: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
        let mut lastoff: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
        let dir: *mut DIR;
        let mut de: *mut dirent;
        let mut lc: *mut ListCell;
        /* uninitialized in the C; set by XLogFromFileName */
        let mut tli: TimeLineID = 0;

        basebackup_progress_transfer_wal();

        /*
         * I'd rather not worry about timelines here, so scan pg_wal and
         * include all WAL files in the range between 'startptr' and 'endptr',
         * regardless of the timeline the file is stamped with. If there are
         * some spurious WAL files belonging to timelines that don't belong in
         * this server's history, they will be included too. Normally there
         * shouldn't be such files, but if there are, there's little harm in
         * including them.
         */
        XLByteToSeg(state.startptr, &raw mut startsegno, wal_segment_size);
        XLogFileName(
            firstoff.as_mut_ptr(),
            state.starttli,
            startsegno,
            wal_segment_size,
        );
        XLByteToPrevSeg(endptr, &raw mut endsegno, wal_segment_size);
        XLogFileName(lastoff.as_mut_ptr(), endtli, endsegno, wal_segment_size);

        dir = AllocateDir(c"pg_wal".as_ptr());
        loop {
            de = ReadDir(dir, c"pg_wal".as_ptr());
            if de.is_null() {
                break;
            }
            /* Does it look like a WAL segment, and is it in the range? */
            if IsXLogFileName((*de).d_name.as_ptr())
                && strcmp((*de).d_name.as_ptr().add(8), firstoff.as_ptr().add(8)) >= 0
                && strcmp((*de).d_name.as_ptr().add(8), lastoff.as_ptr().add(8)) <= 0
            {
                walFileList = lappend(walFileList, pstrdup((*de).d_name.as_ptr()).cast::<c_void>());
            }
            /* Does it look like a timeline history file? */
            else if IsTLHistoryFileName((*de).d_name.as_ptr()) {
                historyFileList = lappend(
                    historyFileList,
                    pstrdup((*de).d_name.as_ptr()).cast::<c_void>(),
                );
            }
        }
        FreeDir(dir);

        /*
         * Before we go any further, check that none of the WAL segments we
         * need were removed.
         */
        CheckXLogRemoved(startsegno, state.starttli);

        /*
         * Sort the WAL filenames.  We want to send the files in order from
         * oldest to newest, to reduce the chance that a file is recycled
         * before we get a chance to send it over.
         */
        list_sort(walFileList, Some(compareWalFileNames));

        /*
         * There must be at least one xlog file in the pg_wal directory, since
         * we are doing backup-including-xlog.
         */
        if walFileList == NIL {
            ereport!(ERROR, errmsg!("could not find any WAL files"));
        }

        /*
         * Sanity check: the first and last segment should cover startptr and
         * endptr, with no gaps in between.
         */
        XLogFromFileName(
            (*linitial(walFileList)).cast::<c_char>(),
            &raw mut tli,
            &raw mut segno,
            wal_segment_size,
        );
        if segno != startsegno {
            let mut startfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];

            XLogFileName(
                startfname.as_mut_ptr(),
                state.starttli,
                startsegno,
                wal_segment_size,
            );
            ereport!(
                ERROR,
                errmsg!("could not find WAL file \"%s\"", startfname.as_ptr())
            );
        }
        foreach!(lc, walFileList, {
            let walFileName: *mut c_char = (*lfirst(lc)).cast::<c_char>();
            let currsegno: XLogSegNo = segno;
            let nextsegno: XLogSegNo = segno.wrapping_add(1);

            XLogFromFileName(walFileName, &raw mut tli, &raw mut segno, wal_segment_size);
            if !(nextsegno == segno || currsegno == segno) {
                let mut nextfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];

                XLogFileName(nextfname.as_mut_ptr(), tli, nextsegno, wal_segment_size);
                ereport!(
                    ERROR,
                    errmsg!("could not find WAL file \"%s\"", nextfname.as_ptr())
                );
            }
        });
        if segno != endsegno {
            let mut endfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];

            XLogFileName(endfname.as_mut_ptr(), endtli, endsegno, wal_segment_size);
            ereport!(
                ERROR,
                errmsg!("could not find WAL file \"%s\"", endfname.as_ptr())
            );
        }

        /* Ok, we have everything we need. Send the WAL files. */
        foreach!(lc, walFileList, {
            let walFileName: *mut c_char = (*lfirst(lc)).cast::<c_char>();
            let fd: c_int;
            let mut cnt: isize;
            let mut len: pgoff_t = 0;

            /* XLOGDIR "/%s" */
            snprintf!(
                pathbuf.as_mut_ptr(),
                MAXPGPATH as usize,
                "pg_wal/%s",
                walFileName
            );
            XLogFromFileName(walFileName, &raw mut tli, &raw mut segno, wal_segment_size);

            fd = OpenTransientFile(pathbuf.as_ptr(), O_RDONLY | PG_BINARY);
            if fd < 0 {
                let save_errno: c_int = *errno();

                /*
                 * Most likely reason for this is that the file was already
                 * removed by a checkpoint, so check for that to get a better
                 * error message.
                 */
                CheckXLogRemoved(segno, tli);

                *errno() = save_errno;
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not open file \"%s\": %m", pathbuf.as_ptr())
                );
            }

            if fstat(fd, &raw mut statbuf) != 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not stat file \"%s\": %m", pathbuf.as_ptr())
                );
            }
            if statbuf.st_size != wal_segment_size as off_t {
                CheckXLogRemoved(segno, tli);
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("unexpected WAL file size \"%s\"", walFileName)
                );
            }

            /* send the WAL file itself */
            _tarWriteHeader(
                sink,
                pathbuf.as_ptr(),
                core::ptr::null(),
                &raw mut statbuf,
                false,
            );

            loop {
                /*
                 * Min(size_t, int - pgoff_t): both converted to an unsigned
                 * 64-bit type, compared and passed in that width
                 */
                cnt = basebackup_read_file(
                    fd,
                    (*sink).bbs_buffer,
                    Min(
                        (*sink).bbs_buffer_length as uint64,
                        (wal_segment_size as pgoff_t).wrapping_sub(len) as uint64,
                    ) as usize,
                    len,
                    pathbuf.as_ptr(),
                    true,
                );
                if cnt <= 0 {
                    break;
                }
                CheckXLogRemoved(segno, tli);
                bbsink_archive_contents(sink, cnt as usize);

                len = len.wrapping_add(cnt as pgoff_t);

                if len == wal_segment_size as pgoff_t {
                    break;
                }
            }

            if len != wal_segment_size as pgoff_t {
                CheckXLogRemoved(segno, tli);
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("unexpected WAL file size \"%s\"", walFileName)
                );
            }

            /*
             * wal_segment_size is a multiple of TAR_BLOCK_SIZE, so no need
             * for padding.
             */
            Assert!(wal_segment_size % TAR_BLOCK_SIZE == 0);

            CloseTransientFile(fd);

            /*
             * Mark file as archived, otherwise files can get archived again
             * after promotion of a new node. This is in line with
             * walreceiver.c always doing an XLogArchiveForceDone() after a
             * complete segment.
             */
            StatusFilePath(pathbuf.as_mut_ptr(), walFileName, c".done".as_ptr());
            sendFileWithContent(sink, pathbuf.as_ptr(), c"".as_ptr(), -1, &raw mut manifest);
        });

        /*
         * Send timeline history files too. Only the latest timeline history
         * file is required for recovery, and even that only if there happens
         * to be a timeline switch in the first WAL segment that contains the
         * checkpoint record, or if we're taking a base backup from a standby
         * server and the target timeline changes while the backup is taken.
         * But they are small and highly useful for debugging purposes, so
         * better include them all, always.
         */
        foreach!(lc, historyFileList, {
            let fname: *mut c_char = (*lfirst(lc)).cast::<c_char>();

            /* XLOGDIR "/%s" */
            snprintf!(pathbuf.as_mut_ptr(), MAXPGPATH as usize, "pg_wal/%s", fname);

            if lstat(pathbuf.as_ptr(), &raw mut statbuf) != 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not stat file \"%s\": %m", pathbuf.as_ptr())
                );
            }

            sendFile(
                sink,
                pathbuf.as_ptr(),
                pathbuf.as_ptr(),
                &raw const statbuf,
                false,
                InvalidOid,
                InvalidOid,
                InvalidRelFileNumber,
                0,
                &raw mut manifest,
                0,
                null_mut(),
                0,
            );

            /* unconditionally mark file as archived */
            StatusFilePath(pathbuf.as_mut_ptr(), fname, c".done".as_ptr());
            sendFileWithContent(sink, pathbuf.as_ptr(), c"".as_ptr(), -1, &raw mut manifest);
        });

        /* Properly terminate the tar file. */
        memset(
            (*sink).bbs_buffer.cast::<c_void>(),
            0,
            (TAR_NUM_TERMINATION_BLOCKS * TAR_BLOCK_SIZE) as usize,
        );
        bbsink_archive_contents(sink, (TAR_NUM_TERMINATION_BLOCKS * TAR_BLOCK_SIZE) as usize);

        /* OK, that's the end of the archive. */
        bbsink_end_archive(sink);
    }

    AddWALInfoToBackupManifest(
        &raw mut manifest,
        state.startptr,
        state.starttli,
        endptr,
        endtli,
    );

    SendBackupManifest(&raw mut manifest, sink);

    bbsink_end_backup(sink, endptr, endtli);

    if total_checksum_failures != 0 {
        /* the long long count is converted to the unsigned long n */
        ereport!(
            WARNING,
            errmsg_plural!(
                "%lld total checksum verification failure",
                "%lld total checksum verification failures",
                total_checksum_failures as c_ulong,
                total_checksum_failures
            )
        );

        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!("checksum verification failure during base backup")
        );
    }

    /*
     * Make sure to free the manifest before the resource owners as manifests
     * use cryptohash contexts that may depend on resource owners (like
     * OpenSSL).
     */
    FreeBackupManifest(&raw mut manifest);

    /* clean up the resource owner we created */
    ReleaseAuxProcessResources(true);
}

/*
 * list_sort comparison function, to compare log/seg portion of WAL segment
 * filenames, ignoring the timeline portion.
 */
unsafe extern "C" fn compareWalFileNames(a: *const ListCell, b: *const ListCell) -> c_int {
    let fna: *mut c_char = (*lfirst(a)).cast::<c_char>();
    let fnb: *mut c_char = (*lfirst(b)).cast::<c_char>();

    strcmp(fna.add(8), fnb.add(8))
}

/*
 * Parse the base backup options passed down by the parser
 */
unsafe fn parse_basebackup_options(options: *mut List, opt: *mut basebackup_options) {
    pg_func!(parse_basebackup_options);
    let mut lopt: *mut ListCell;
    let mut o_label: bool = false;
    let mut o_progress: bool = false;
    let mut o_checkpoint: bool = false;
    let mut o_nowait: bool = false;
    let mut o_wal: bool = false;
    let mut o_incremental: bool = false;
    let mut o_maxrate: bool = false;
    let mut o_tablespace_map: bool = false;
    let mut o_noverify_checksums: bool = false;
    let mut o_manifest: bool = false;
    let mut o_manifest_checksums: bool = false;
    let mut o_target: bool = false;
    let mut o_target_detail: bool = false;
    let mut target_str: *mut c_char = null_mut();
    let mut target_detail_str: *mut c_char = null_mut();
    let mut o_compression: bool = false;
    let mut o_compression_detail: bool = false;
    let mut compression_detail_str: *mut c_char = null_mut();

    MemSet(opt, 0, size_of::<basebackup_options>());
    (*opt).manifest = MANIFEST_OPTION_NO;
    (*opt).manifest_checksum_type = CHECKSUM_TYPE_CRC32C;
    (*opt).compression = PG_COMPRESSION_NONE;
    (*opt).compression_specification.algorithm = PG_COMPRESSION_NONE;

    foreach!(lopt, options, {
        let defel: *mut DefElem = (*lfirst(lopt)).cast::<DefElem>();

        if strcmp((*defel).defname, c"label".as_ptr()) == 0 {
            if o_label {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("duplicate option \"%s\"", (*defel).defname)
                );
            }
            (*opt).label = defGetString(defel);
            o_label = true;
        } else if strcmp((*defel).defname, c"progress".as_ptr()) == 0 {
            if o_progress {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("duplicate option \"%s\"", (*defel).defname)
                );
            }
            (*opt).progress = defGetBoolean(defel);
            o_progress = true;
        } else if strcmp((*defel).defname, c"checkpoint".as_ptr()) == 0 {
            let optval: *mut c_char = defGetString(defel);

            if o_checkpoint {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("duplicate option \"%s\"", (*defel).defname)
                );
            }
            if pg_strcasecmp(optval, c"fast".as_ptr()) == 0 {
                (*opt).fastcheckpoint = true;
            } else if pg_strcasecmp(optval, c"spread".as_ptr()) == 0 {
                (*opt).fastcheckpoint = false;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("unrecognized checkpoint type: \"%s\"", optval)
                );
            }
            o_checkpoint = true;
        } else if strcmp((*defel).defname, c"wait".as_ptr()) == 0 {
            if o_nowait {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("duplicate option \"%s\"", (*defel).defname)
                );
            }
            (*opt).nowait = !defGetBoolean(defel);
            o_nowait = true;
        } else if strcmp((*defel).defname, c"wal".as_ptr()) == 0 {
            if o_wal {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("duplicate option \"%s\"", (*defel).defname)
                );
            }
            (*opt).includewal = defGetBoolean(defel);
            o_wal = true;
        } else if strcmp((*defel).defname, c"incremental".as_ptr()) == 0 {
            if o_incremental {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("duplicate option \"%s\"", (*defel).defname)
                );
            }
            (*opt).incremental = defGetBoolean(defel);
            if (*opt).incremental && !summarize_wal {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "incremental backups cannot be taken unless WAL summarization is enabled"
                    )
                );
            }
            o_incremental = true;
        } else if strcmp((*defel).defname, c"max_rate".as_ptr()) == 0 {
            let maxrate: int64;

            if o_maxrate {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("duplicate option \"%s\"", (*defel).defname)
                );
            }

            maxrate = defGetInt64(defel);
            if maxrate < MAX_RATE_LOWER as int64 || maxrate > MAX_RATE_UPPER as int64 {
                /* "%" PRId64 is "%lld" here, with an int64 argument */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                    errmsg!(
                        "%lld is outside the valid range for parameter \"%s\" (%d .. %d)",
                        maxrate as c_longlong,
                        c"MAX_RATE".as_ptr(),
                        MAX_RATE_LOWER,
                        MAX_RATE_UPPER
                    )
                );
            }

            (*opt).maxrate = maxrate as uint32;
            o_maxrate = true;
        } else if strcmp((*defel).defname, c"tablespace_map".as_ptr()) == 0 {
            if o_tablespace_map {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("duplicate option \"%s\"", (*defel).defname)
                );
            }
            (*opt).sendtblspcmapfile = defGetBoolean(defel);
            o_tablespace_map = true;
        } else if strcmp((*defel).defname, c"verify_checksums".as_ptr()) == 0 {
            if o_noverify_checksums {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("duplicate option \"%s\"", (*defel).defname)
                );
            }
            noverify_checksums = !defGetBoolean(defel);
            o_noverify_checksums = true;
        } else if strcmp((*defel).defname, c"manifest".as_ptr()) == 0 {
            let optval: *mut c_char = defGetString(defel);
            /* uninitialized in the C; set by parse_bool when it succeeds */
            let mut manifest_bool: bool = false;

            if o_manifest {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("duplicate option \"%s\"", (*defel).defname)
                );
            }
            if parse_bool(optval, &raw mut manifest_bool) {
                if manifest_bool {
                    (*opt).manifest = MANIFEST_OPTION_YES;
                } else {
                    (*opt).manifest = MANIFEST_OPTION_NO;
                }
            } else if pg_strcasecmp(optval, c"force-encode".as_ptr()) == 0 {
                (*opt).manifest = MANIFEST_OPTION_FORCE_ENCODE;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("unrecognized manifest option: \"%s\"", optval)
                );
            }
            o_manifest = true;
        } else if strcmp((*defel).defname, c"manifest_checksums".as_ptr()) == 0 {
            let optval: *mut c_char = defGetString(defel);

            if o_manifest_checksums {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("duplicate option \"%s\"", (*defel).defname)
                );
            }
            if !pg_checksum_parse_type(optval, &raw mut (*opt).manifest_checksum_type) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("unrecognized checksum algorithm: \"%s\"", optval)
                );
            }
            o_manifest_checksums = true;
        } else if strcmp((*defel).defname, c"target".as_ptr()) == 0 {
            if o_target {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("duplicate option \"%s\"", (*defel).defname)
                );
            }
            target_str = defGetString(defel);
            o_target = true;
        } else if strcmp((*defel).defname, c"target_detail".as_ptr()) == 0 {
            let optval: *mut c_char = defGetString(defel);

            if o_target_detail {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("duplicate option \"%s\"", (*defel).defname)
                );
            }
            target_detail_str = optval;
            o_target_detail = true;
        } else if strcmp((*defel).defname, c"compression".as_ptr()) == 0 {
            let optval: *mut c_char = defGetString(defel);

            if o_compression {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("duplicate option \"%s\"", (*defel).defname)
                );
            }
            if !parse_compress_algorithm(optval, &raw mut (*opt).compression) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("unrecognized compression algorithm: \"%s\"", optval)
                );
            }
            o_compression = true;
        } else if strcmp((*defel).defname, c"compression_detail".as_ptr()) == 0 {
            if o_compression_detail {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("duplicate option \"%s\"", (*defel).defname)
                );
            }
            compression_detail_str = defGetString(defel);
            o_compression_detail = true;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("unrecognized base backup option: \"%s\"", (*defel).defname)
            );
        }
    });

    if (*opt).label.is_null() {
        (*opt).label = c"base backup".as_ptr();
    }
    if (*opt).manifest == MANIFEST_OPTION_NO {
        if o_manifest_checksums {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("manifest checksums require a backup manifest")
            );
        }
        (*opt).manifest_checksum_type = CHECKSUM_TYPE_NONE;
    }

    if target_str.is_null() {
        if !target_detail_str.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("target detail cannot be used without target")
            );
        }
        (*opt).use_copytblspc = true;
        (*opt).send_to_client = true;
    } else if strcmp(target_str, c"client".as_ptr()) == 0 {
        if !target_detail_str.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("target \"%s\" does not accept a target detail", target_str)
            );
        }
        (*opt).send_to_client = true;
    } else {
        (*opt).target_handle = BaseBackupGetTargetHandle(target_str, target_detail_str);
    }

    if o_compression_detail && !o_compression {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("compression detail cannot be specified unless compression is enabled")
        );
    }

    if o_compression {
        let error_detail: *mut c_char;

        parse_compress_specification(
            (*opt).compression,
            compression_detail_str,
            &raw mut (*opt).compression_specification,
        );
        error_detail = validate_compress_specification(&raw mut (*opt).compression_specification);
        if !error_detail.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("invalid compression specification: %s", error_detail)
            );
        }
    }
}

/*
 * SendBaseBackup() - send a complete base backup.
 *
 * The function will put the system into backup mode like pg_backup_start()
 * does, so that the backup is consistent even though we read directly from
 * the filesystem, bypassing the buffer cache.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SendBaseBackup(
    cmd: *mut BaseBackupCmd,
    mut ib: *mut IncrementalBackupInfo,
) {
    pg_func!(SendBaseBackup);
    /* uninitialized in the C; parse_basebackup_options zeroes it */
    let mut opt: basebackup_options = core::mem::zeroed();
    let mut sink: *mut bbsink;
    let status: SessionBackupState = get_backup_status();

    if status == SESSION_BACKUP_RUNNING {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("a backup is already in progress in this session")
        );
    }

    parse_basebackup_options((*cmd).options, &raw mut opt);

    WalSndSetState(WALSNDSTATE_BACKUP);

    if update_process_title {
        let mut activitymsg: [c_char; 50] = [0; 50];

        snprintf!(
            activitymsg.as_mut_ptr(),
            size_of::<[c_char; 50]>(),
            "sending backup \"%s\"",
            opt.label
        );
        set_ps_display(activitymsg.as_ptr());
    }

    /*
     * If we're asked to perform an incremental backup and the user has not
     * supplied a manifest, that's an ERROR.
     *
     * If we're asked to perform a full backup and the user did supply a
     * manifest, just ignore it.
     */
    if !opt.incremental {
        ib = null_mut();
    } else if ib.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("must UPLOAD_MANIFEST before performing an incremental BASE_BACKUP")
        );
    }

    /*
     * If the target is specifically 'client' then set up to stream the backup
     * to the client; otherwise, it's being sent someplace else and should not
     * be sent to the client. BaseBackupGetSink has the job of setting up a
     * sink to send the backup data wherever it needs to go.
     */
    sink = bbsink_copystream_new(opt.send_to_client);
    if !opt.target_handle.is_null() {
        sink = BaseBackupGetSink(opt.target_handle, sink);
    }

    /* Set up network throttling, if client requested it */
    if opt.maxrate > 0 {
        sink = bbsink_throttle_new(sink, opt.maxrate);
    }

    /* Set up server-side compression, if client requested it */
    if opt.compression == PG_COMPRESSION_GZIP {
        sink = bbsink_gzip_new(sink, &raw mut opt.compression_specification);
    } else if opt.compression == PG_COMPRESSION_LZ4 {
        sink = bbsink_lz4_new(sink, &raw mut opt.compression_specification);
    } else if opt.compression == PG_COMPRESSION_ZSTD {
        sink = bbsink_zstd_new(sink, &raw mut opt.compression_specification);
    }

    /* Set up progress reporting. */
    sink = bbsink_progress_new(sink, opt.progress, opt.incremental);

    /*
     * Perform the base backup, but make sure we clean up the bbsink even if
     * an error occurs.
     *
     * The body writes no local; it reads opt (through &raw mut), sink and ib.
     */
    let mut pg_try = PG_TRY(|| {
        perform_base_backup(&raw mut opt, sink, ib);
    });
    PG_FINALLY(&mut pg_try);
    {
        bbsink_cleanup(sink);
    }
    PG_END_TRY(pg_try);
}

/*
 * Inject a file with given name and content in the output tar stream.
 *
 * "len" can optionally be set to an arbitrary length of data sent.  If set
 * to -1, the content sent is treated as a string with strlen() as length.
 */
unsafe fn sendFileWithContent(
    sink: *mut bbsink,
    filename: *const c_char,
    mut content: *const c_char,
    mut len: c_int,
    manifest: *mut backup_manifest_info,
) {
    pg_func!(sendFileWithContent);
    /* uninitialized in the C; the fields tarCreateHeader reads are set */
    let mut statbuf: stat = core::mem::zeroed();
    let mut bytes_done: c_int = 0;
    /* uninitialized in the C; set by pg_checksum_init */
    let mut checksum_ctx: pg_checksum_context = core::mem::zeroed();

    if pg_checksum_init(&raw mut checksum_ctx, (*manifest).checksum_type) < 0 {
        elog!(
            ERROR,
            "could not initialize checksum of file \"%s\"",
            filename
        );
    }

    if len < 0 {
        len = strlen(content) as c_int;
    }

    /*
     * Construct a stat struct for the file we're injecting in the tar.
     */

    /* Windows doesn't have the concept of uid and gid */
    #[cfg(windows)]
    {
        statbuf.st_uid = 0;
        statbuf.st_gid = 0;
    }
    #[cfg(not(windows))]
    {
        statbuf.st_uid = geteuid();
        statbuf.st_gid = getegid();
    }
    /* statbuf.st_mtime = time(NULL); */
    *st_mtime_ptr(&raw mut statbuf) = time(null_mut());
    statbuf.st_mode = pg_file_create_mode as mode_t;
    statbuf.st_size = len as off_t;

    _tarWriteHeader(sink, filename, core::ptr::null(), &raw mut statbuf, false);

    if pg_checksum_update(&raw mut checksum_ctx, content as *const uint8, len as usize) < 0 {
        elog!(ERROR, "could not update checksum of file \"%s\"", filename);
    }

    while bytes_done < len {
        /* int - int, converted to size_t */
        let remaining: usize = len.wrapping_sub(bytes_done) as usize;
        let nbytes: usize = Min((*sink).bbs_buffer_length, remaining);

        memcpy(
            (*sink).bbs_buffer.cast::<c_void>(),
            content.cast::<c_void>(),
            nbytes,
        );
        bbsink_archive_contents(sink, nbytes);
        /* int += size_t: computed in size_t, converted to int */
        bytes_done = (bytes_done as usize).wrapping_add(nbytes) as c_int;
        content = content.add(nbytes);
    }

    _tarWritePadding(sink, len);

    AddFileToBackupManifest(
        manifest,
        InvalidOid,
        filename,
        len as usize,
        st_mtime(&raw const statbuf) as pg_time_t,
        &raw mut checksum_ctx,
    );
}

/*
 * Include the tablespace directory pointed to by 'path' in the output tar
 * stream.  If 'sizeonly' is true, we just calculate a total length and return
 * it, without actually sending anything.
 *
 * Only used to send auxiliary tablespaces, not PGDATA.
 */
unsafe fn sendTablespace(
    sink: *mut bbsink,
    path: *mut c_char,
    spcoid: Oid,
    sizeonly: bool,
    manifest: *mut backup_manifest_info,
    ib: *mut IncrementalBackupInfo,
) -> int64 {
    pg_func!(sendTablespace);
    let mut size: int64;
    let mut pathbuf: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    /* uninitialized in the C; filled in by lstat */
    let mut statbuf: stat = core::mem::zeroed();

    /*
     * 'path' points to the tablespace location, but we only want to include
     * the version directory in it that belongs to us.
     */
    snprintf!(
        pathbuf.as_mut_ptr(),
        size_of::<[c_char; MAXPGPATH as usize]>(),
        "%s/%s",
        path,
        TABLESPACE_VERSION_DIRECTORY.as_ptr()
    );

    /*
     * Store a directory entry in the tar file so we get the permissions
     * right.
     */
    if lstat(pathbuf.as_ptr(), &raw mut statbuf) != 0 {
        if *errno() != ENOENT {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not stat file or directory \"%s\": %m",
                    pathbuf.as_ptr()
                )
            );
        }

        /* If the tablespace went away while scanning, it's no error. */
        return 0;
    }

    size = _tarWriteHeader(
        sink,
        TABLESPACE_VERSION_DIRECTORY.as_ptr(),
        core::ptr::null(),
        &raw mut statbuf,
        sizeonly,
    );

    /* Send all the files in the tablespace version directory */
    size = size.wrapping_add(sendDir(
        sink,
        pathbuf.as_ptr(),
        strlen(path) as c_int,
        sizeonly,
        NIL,
        true,
        manifest,
        spcoid,
        ib,
    ));

    size
}

/*
 * Include all files from the given directory in the output tar stream. If
 * 'sizeonly' is true, we just calculate a total length and return it, without
 * actually sending anything. A file that will be sent incrementally is
 * counted at the size of the incremental file.
 *
 * Omit any directory in the tablespaces list, to avoid backing up
 * tablespaces twice when they were created inside PGDATA.
 *
 * If sendtblspclinks is true, we need to include symlink
 * information in the tar file. If not, we can skip that
 * as it will be sent separately in the tablespace_map file.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn sendDir(
    sink: *mut bbsink,
    path: *const c_char,
    basepathlen: c_int,
    sizeonly: bool,
    tablespaces: *mut List,
    sendtblspclinks: bool,
    manifest: *mut backup_manifest_info,
    spcoid: Oid,
    ib: *mut IncrementalBackupInfo,
) -> int64 {
    pg_func!(sendDir);
    let dir: *mut DIR;
    let mut de: *mut dirent;
    let mut pathbuf: [c_char; (MAXPGPATH * 2) as usize] = [0; (MAXPGPATH * 2) as usize];
    /* uninitialized in the C; filled in by lstat */
    let mut statbuf: stat = core::mem::zeroed();
    let mut size: int64 = 0;
    let lastDir: *const c_char; /* Split last dir from parent path. */
    let mut isRelationDir: bool = false; /* Does directory contain relations? */
    let mut isGlobalDir: bool = false;
    let mut dboid: Oid = InvalidOid;
    let mut relative_block_numbers: *mut BlockNumber = null_mut();

    /*
     * Since this array is relatively large, avoid putting it on the stack.
     * But we don't need it at all if this is not an incremental backup.
     */
    if !ib.is_null() {
        relative_block_numbers = palloc_array::<BlockNumber>(RELSEG_SIZE as Size);
    }

    /*
     * Determine if the current path is a database directory that can contain
     * relations.
     *
     * Start by finding the location of the delimiter between the parent path
     * and the current path.
     */
    lastDir = last_dir_separator(path);

    /* Does this path look like a database path (i.e. all digits)? */
    if !lastDir.is_null()
        && strspn(lastDir.add(1), c"0123456789".as_ptr()) == strlen(lastDir.add(1))
    {
        /* Part of path that contains the parent directory. */
        let parentPathLen: c_int = lastDir.offset_from(path) as c_int;

        /*
         * Mark path as a database directory if the parent path is either
         * $PGDATA/base or a tablespace version path.
         */
        /* sizeof(TABLESPACE_VERSION_DIRECTORY) - 1: its length, in size_t */
        if strncmp(path, c"./base".as_ptr(), parentPathLen as usize) == 0
            || ((parentPathLen as usize) >= TABLESPACE_VERSION_DIRECTORY.count_bytes()
                && strncmp(
                    lastDir.sub(TABLESPACE_VERSION_DIRECTORY.count_bytes()),
                    TABLESPACE_VERSION_DIRECTORY.as_ptr(),
                    TABLESPACE_VERSION_DIRECTORY.count_bytes(),
                ) == 0)
        {
            isRelationDir = true;
            dboid = atooid(lastDir.add(1));
        }
    } else if strcmp(path, c"./global".as_ptr()) == 0 {
        isRelationDir = true;
        isGlobalDir = true;
    }

    dir = AllocateDir(path);
    loop {
        de = ReadDir(dir, path);
        if de.is_null() {
            break;
        }
        let mut excludeIdx: c_int;
        let mut excludeFound: bool;
        let mut relfilenumber: RelFileNumber = InvalidRelFileNumber;
        let mut relForkNum: ForkNumber = InvalidForkNumber;
        let mut segno: c_uint = 0;
        let mut isRelationFile: bool = false;

        /* Skip special stuff */
        if strcmp((*de).d_name.as_ptr(), c".".as_ptr()) == 0
            || strcmp((*de).d_name.as_ptr(), c"..".as_ptr()) == 0
        {
            continue;
        }

        /* Skip temporary files */
        if strncmp(
            (*de).d_name.as_ptr(),
            PG_TEMP_FILE_PREFIX.as_ptr(),
            strlen(PG_TEMP_FILE_PREFIX.as_ptr()),
        ) == 0
        {
            continue;
        }

        /* Skip macOS system files */
        if strcmp((*de).d_name.as_ptr(), c".DS_Store".as_ptr()) == 0 {
            continue;
        }

        /*
         * Check if the postmaster has signaled us to exit, and abort with an
         * error in that case. The error handler further up will call
         * do_pg_abort_backup() for us. Also check that if the backup was
         * started while still in recovery, the server wasn't promoted.
         * do_pg_backup_stop() will check that too, but it's better to stop
         * the backup early than continue to the end and fail there.
         */
        CHECK_FOR_INTERRUPTS();
        if RecoveryInProgress() != backup_started_in_recovery {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("the standby was promoted during online backup"),
                errhint!(
                    "This means that the backup being taken is corrupt and should not be used. Try taking another online backup."
                )
            );
        }

        /* Scan for files that should be excluded */
        excludeFound = false;
        excludeIdx = 0;
        while !(*excludeFiles.as_ptr().offset(excludeIdx as isize))
            .name
            .is_null()
        {
            let item: *const exclude_list_item = excludeFiles.as_ptr().offset(excludeIdx as isize);
            let mut cmplen: c_int = strlen((*item).name) as c_int;

            if !(*item).match_prefix {
                cmplen += 1;
            }
            if strncmp((*de).d_name.as_ptr(), (*item).name, cmplen as usize) == 0 {
                elog!(
                    DEBUG1,
                    "file \"%s\" excluded from backup",
                    (*de).d_name.as_ptr()
                );
                excludeFound = true;
                break;
            }
            excludeIdx += 1;
        }

        if excludeFound {
            continue;
        }

        /*
         * If there could be non-temporary relation files in this directory,
         * try to parse the filename.
         */
        if isRelationDir {
            isRelationFile = parse_filename_for_nontemp_relation(
                (*de).d_name.as_ptr(),
                &raw mut relfilenumber,
                &raw mut relForkNum,
                &raw mut segno,
            );
        }

        /* Exclude all forks for unlogged tables except the init fork */
        if isRelationFile && relForkNum != INIT_FORKNUM {
            let mut initForkFile: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

            /*
             * If any other type of fork, check if there is an init fork with
             * the same RelFileNumber. If so, the file can be excluded.
             */
            snprintf!(
                initForkFile.as_mut_ptr(),
                size_of::<[c_char; MAXPGPATH as usize]>(),
                "%s/%u_init",
                path,
                relfilenumber
            );

            if lstat(initForkFile.as_ptr(), &raw mut statbuf) == 0 {
                elog!(
                    DEBUG2,
                    "unlogged relation file \"%s\" excluded from backup",
                    (*de).d_name.as_ptr()
                );

                continue;
            }
        }

        /* Exclude temporary relations */
        if OidIsValid(dboid) && looks_like_temp_rel_name((*de).d_name.as_ptr()) {
            elog!(
                DEBUG2,
                "temporary relation file \"%s\" excluded from backup",
                (*de).d_name.as_ptr()
            );

            continue;
        }

        snprintf!(
            pathbuf.as_mut_ptr(),
            size_of::<[c_char; (MAXPGPATH * 2) as usize]>(),
            "%s/%s",
            path,
            (*de).d_name.as_ptr()
        );

        /* Skip pg_control here to back up it last */
        /* "./" XLOG_CONTROL_FILE */
        if strcmp(pathbuf.as_ptr(), c"./global/pg_control".as_ptr()) == 0 {
            continue;
        }

        if lstat(pathbuf.as_ptr(), &raw mut statbuf) != 0 {
            if *errno() != ENOENT {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not stat file or directory \"%s\": %m",
                        pathbuf.as_ptr()
                    )
                );
            }

            /* If the file went away while scanning, it's not an error. */
            continue;
        }

        /* Scan for directories whose contents should be excluded */
        excludeFound = false;
        excludeIdx = 0;
        while !(*excludeDirContents.0.as_ptr().offset(excludeIdx as isize)).is_null() {
            if strcmp(
                (*de).d_name.as_ptr(),
                *excludeDirContents.0.as_ptr().offset(excludeIdx as isize),
            ) == 0
            {
                elog!(
                    DEBUG1,
                    "contents of directory \"%s\" excluded from backup",
                    (*de).d_name.as_ptr()
                );
                convert_link_to_directory(pathbuf.as_ptr(), &raw mut statbuf);
                size = size.wrapping_add(_tarWriteHeader(
                    sink,
                    pathbuf.as_ptr().offset(basepathlen as isize + 1),
                    core::ptr::null(),
                    &raw mut statbuf,
                    sizeonly,
                ));
                excludeFound = true;
                break;
            }
            excludeIdx += 1;
        }

        if excludeFound {
            continue;
        }

        /*
         * We can skip pg_wal, the WAL segments need to be fetched from the
         * WAL archive anyway. But include it as an empty directory anyway, so
         * we get permissions right.
         */
        if strcmp(pathbuf.as_ptr(), c"./pg_wal".as_ptr()) == 0 {
            /* If pg_wal is a symlink, write it as a directory anyway */
            convert_link_to_directory(pathbuf.as_ptr(), &raw mut statbuf);
            size = size.wrapping_add(_tarWriteHeader(
                sink,
                pathbuf.as_ptr().offset(basepathlen as isize + 1),
                core::ptr::null(),
                &raw mut statbuf,
                sizeonly,
            ));

            /*
             * Also send archive_status and summaries directories (by
             * hackishly reusing statbuf from above ...).
             */
            size = size.wrapping_add(_tarWriteHeader(
                sink,
                c"./pg_wal/archive_status".as_ptr(),
                core::ptr::null(),
                &raw mut statbuf,
                sizeonly,
            ));
            size = size.wrapping_add(_tarWriteHeader(
                sink,
                c"./pg_wal/summaries".as_ptr(),
                core::ptr::null(),
                &raw mut statbuf,
                sizeonly,
            ));

            continue; /* don't recurse into pg_wal */
        }

        /* Allow symbolic links in pg_tblspc only */
        if strcmp(path, c"./pg_tblspc".as_ptr()) == 0 && S_ISLNK(statbuf.st_mode) != 0 {
            let mut linkpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
            let rllen: c_int;

            rllen = readlink(
                pathbuf.as_ptr(),
                linkpath.as_mut_ptr(),
                size_of::<[c_char; MAXPGPATH as usize]>(),
            ) as c_int;
            if rllen < 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not read symbolic link \"%s\": %m", pathbuf.as_ptr())
                );
            }
            /* int >= size_t: compared in size_t (rllen is not negative here) */
            if rllen as usize >= size_of::<[c_char; MAXPGPATH as usize]>() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("symbolic link \"%s\" target is too long", pathbuf.as_ptr())
                );
            }
            /* linkpath[rllen] = '\0': rllen is below the array's length here */
            *linkpath.as_mut_ptr().offset(rllen as isize) = 0;

            size = size.wrapping_add(_tarWriteHeader(
                sink,
                pathbuf.as_ptr().offset(basepathlen as isize + 1),
                linkpath.as_ptr(),
                &raw mut statbuf,
                sizeonly,
            ));
        } else if S_ISDIR(statbuf.st_mode) != 0 {
            let mut skip_this_dir: bool = false;
            let mut lc: *mut ListCell;

            /*
             * Store a directory entry in the tar file so we can get the
             * permissions right.
             */
            size = size.wrapping_add(_tarWriteHeader(
                sink,
                pathbuf.as_ptr().offset(basepathlen as isize + 1),
                core::ptr::null(),
                &raw mut statbuf,
                sizeonly,
            ));

            /*
             * Call ourselves recursively for a directory, unless it happens
             * to be a separate tablespace located within PGDATA.
             */
            foreach!(lc, tablespaces, {
                let ti: *mut tablespaceinfo = (*lfirst(lc)).cast::<tablespaceinfo>();

                /*
                 * ti->rpath is the tablespace relative path within PGDATA, or
                 * NULL if the tablespace has been properly located somewhere
                 * else.
                 *
                 * Skip past the leading "./" in pathbuf when comparing.
                 */
                if !(*ti).rpath.is_null() && strcmp((*ti).rpath, pathbuf.as_ptr().add(2)) == 0 {
                    skip_this_dir = true;
                    break;
                }
            });

            /*
             * skip sending directories inside pg_tblspc, if not required.
             */
            if strcmp(pathbuf.as_ptr(), c"./pg_tblspc".as_ptr()) == 0 && !sendtblspclinks {
                skip_this_dir = true;
            }

            if !skip_this_dir {
                size = size.wrapping_add(sendDir(
                    sink,
                    pathbuf.as_ptr(),
                    basepathlen,
                    sizeonly,
                    tablespaces,
                    sendtblspclinks,
                    manifest,
                    spcoid,
                    ib,
                ));
            }
        } else if S_ISREG(statbuf.st_mode) != 0 {
            let mut sent: bool = false;
            let mut num_blocks_required: c_uint = 0;
            let mut truncation_block_length: c_uint = 0;
            let mut tarfilenamebuf: [c_char; (MAXPGPATH * 2) as usize] =
                [0; (MAXPGPATH * 2) as usize];
            let mut tarfilename: *const c_char = pathbuf.as_ptr().offset(basepathlen as isize + 1);
            let mut method: FileBackupMethod = BACK_UP_FILE_FULLY;

            if !ib.is_null() && isRelationFile {
                let relspcoid: Oid;
                let lookup_path: *mut c_char;

                if OidIsValid(spcoid) {
                    relspcoid = spcoid;
                    lookup_path =
                        psprintf!("%s/%u/%s", PG_TBLSPC_DIR.as_ptr(), spcoid, tarfilename);
                } else {
                    if isGlobalDir {
                        relspcoid = GLOBALTABLESPACE_OID as Oid;
                    } else {
                        relspcoid = DEFAULTTABLESPACE_OID as Oid;
                    }
                    lookup_path = pstrdup(tarfilename);
                }

                method = GetFileBackupMethod(
                    ib,
                    lookup_path,
                    dboid,
                    relspcoid,
                    relfilenumber,
                    relForkNum,
                    segno,
                    statbuf.st_size as usize,
                    &raw mut num_blocks_required,
                    relative_block_numbers,
                    &raw mut truncation_block_length,
                );
                if method == BACK_UP_FILE_INCREMENTALLY {
                    statbuf.st_size = GetIncrementalFileSize(num_blocks_required) as off_t;
                    snprintf!(
                        tarfilenamebuf.as_mut_ptr(),
                        size_of::<[c_char; (MAXPGPATH * 2) as usize]>(),
                        "%s/INCREMENTAL.%s",
                        path.offset(basepathlen as isize + 1),
                        (*de).d_name.as_ptr()
                    );
                    tarfilename = tarfilenamebuf.as_ptr();
                }

                pfree(lookup_path.cast::<c_void>());
            }

            if !sizeonly {
                sent = sendFile(
                    sink,
                    pathbuf.as_ptr(),
                    tarfilename,
                    &raw const statbuf,
                    true,
                    dboid,
                    spcoid,
                    relfilenumber,
                    segno,
                    manifest,
                    num_blocks_required,
                    if method == BACK_UP_FILE_INCREMENTALLY {
                        relative_block_numbers
                    } else {
                        null_mut()
                    },
                    truncation_block_length,
                );
            }

            if sent || sizeonly {
                /* Add size. */
                size = size.wrapping_add(statbuf.st_size as int64);

                /* Pad to a multiple of the tar block size. */
                /* int64 += size_t: computed in size_t, converted to int64 */
                size = (size as usize)
                    .wrapping_add(tarPaddingBytesRequired(statbuf.st_size as usize))
                    as int64;

                /* Size of the header for the file. */
                size = size.wrapping_add(TAR_BLOCK_SIZE as int64);
            }
        } else {
            ereport!(
                WARNING,
                errmsg!("skipping special file \"%s\"", pathbuf.as_ptr())
            );
        }
    }

    if !relative_block_numbers.is_null() {
        pfree(relative_block_numbers.cast::<c_void>());
    }

    FreeDir(dir);
    size
}

/*
 * Given the member, write the TAR header & send the file.
 *
 * If 'missing_ok' is true, will not throw an error if the file is not found.
 *
 * If dboid is anything other than InvalidOid then any checksum failures
 * detected will get reported to the cumulative stats system.
 *
 * If the file is to be sent incrementally, then num_incremental_blocks
 * should be the number of blocks to be sent, and incremental_blocks
 * an array of block numbers relative to the start of the current segment.
 * If the whole file is to be sent, then incremental_blocks should be NULL,
 * and num_incremental_blocks can have any value, as it will be ignored.
 *
 * For non-relation files, the stat data of the opened file is used, not
 * 'statbuf'.
 *
 * Returns true if the file was successfully sent, false if 'missing_ok',
 * and the file did not exist.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn sendFile(
    sink: *mut bbsink,
    readfilename: *const c_char,
    tarfilename: *const c_char,
    statbuf: *const stat,
    missing_ok: bool,
    dboid: Oid,
    spcoid: Oid,
    relfilenumber: RelFileNumber,
    segno: c_uint,
    manifest: *mut backup_manifest_info,
    num_incremental_blocks: c_uint,
    incremental_blocks: *mut BlockNumber,
    truncation_block_length: c_uint,
) -> bool {
    pg_func!(sendFile);
    let fd: c_int;
    let mut blkno: BlockNumber = 0;
    let mut checksum_failures: c_int = 0;
    let mut cnt: off_t;
    let mut bytes_done: pgoff_t = 0;
    let mut verify_checksum: bool = false;
    /* uninitialized in the C; set by pg_checksum_init */
    let mut checksum_ctx: pg_checksum_context = core::mem::zeroed();
    let mut ibindex: c_int = 0;
    let mut filestat: stat;

    if pg_checksum_init(&raw mut checksum_ctx, (*manifest).checksum_type) < 0 {
        elog!(
            ERROR,
            "could not initialize checksum of file \"%s\"",
            readfilename
        );
    }

    fd = OpenTransientFile(readfilename, O_RDONLY | PG_BINARY);
    if fd < 0 {
        if *errno() == ENOENT && missing_ok {
            return false;
        }
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", readfilename)
        );
    }

    /*
     * Non-relation files may be replaced by a rename(), making irrelevant the
     * caller's stat data.  Reuse fstat() on the opened file.
     */
    filestat = *statbuf;

    if !RelFileNumberIsValid(relfilenumber) && fstat(fd, &raw mut filestat) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not stat file \"%s\": %m", readfilename)
        );
    }

    _tarWriteHeader(
        sink,
        tarfilename,
        core::ptr::null(),
        &raw mut filestat,
        false,
    );

    /*
     * Checksums are verified in multiples of BLCKSZ, so the buffer length
     * should be a multiple of the block size as well.
     */
    /* Assert((sink->bbs_buffer_length % BLCKSZ) == 0); BLCKSZ is not 0 */
    Assert!((*sink).bbs_buffer_length.is_multiple_of(BLCKSZ as usize));

    /*
     * If we weren't told not to verify checksums, and if checksums are
     * enabled for this cluster, and if this is a relation file, then verify
     * the checksum.
     */
    if !noverify_checksums && DataChecksumsEnabled() && RelFileNumberIsValid(relfilenumber) {
        verify_checksum = true;
    }

    /*
     * If we're sending an incremental file, write the file header.
     */
    if !incremental_blocks.is_null() {
        let mut magic: c_uint = INCREMENTAL_MAGIC as c_uint;
        let mut header_bytes_done: usize = 0;
        /* uninitialized in the C; the part sent is zeroed first */
        let mut padding: [c_char; BLCKSZ as usize] = [0; BLCKSZ as usize];
        let paddinglen: usize;

        /* Emit header data. */
        push_to_sink(
            sink,
            &raw mut checksum_ctx,
            &raw mut header_bytes_done,
            (&raw mut magic).cast::<c_void>(),
            size_of::<c_uint>(),
        );
        push_to_sink(
            sink,
            &raw mut checksum_ctx,
            &raw mut header_bytes_done,
            (&raw const num_incremental_blocks) as *mut c_void,
            size_of::<c_uint>(),
        );
        push_to_sink(
            sink,
            &raw mut checksum_ctx,
            &raw mut header_bytes_done,
            (&raw const truncation_block_length) as *mut c_void,
            size_of::<c_uint>(),
        );
        push_to_sink(
            sink,
            &raw mut checksum_ctx,
            &raw mut header_bytes_done,
            incremental_blocks.cast::<c_void>(),
            /* size_t * unsigned, computed in size_t */
            size_of::<BlockNumber>().wrapping_mul(num_incremental_blocks as usize),
        );

        /*
         * Add padding to align header to a multiple of BLCKSZ, but only if
         * the incremental file has some blocks, and the alignment is actually
         * needed (i.e. header is not already a multiple of BLCKSZ). If there
         * are no blocks we don't want to make the file unnecessarily large,
         * as that might make some filesystem optimizations impossible.
         */
        /* (header_bytes_done % BLCKSZ != 0); BLCKSZ is not 0 */
        if (num_incremental_blocks > 0) && !header_bytes_done.is_multiple_of(BLCKSZ as usize) {
            paddinglen = BLCKSZ as usize - (header_bytes_done % BLCKSZ as usize);

            memset(padding.as_mut_ptr().cast::<c_void>(), 0, paddinglen);
            /* pgoff_t += size_t: computed in an unsigned 64-bit type */
            bytes_done = (bytes_done as uint64).wrapping_add(paddinglen as uint64) as pgoff_t;

            push_to_sink(
                sink,
                &raw mut checksum_ctx,
                &raw mut header_bytes_done,
                padding.as_mut_ptr().cast::<c_void>(),
                paddinglen,
            );
        }

        /* Flush out any data still in the buffer so it's again empty. */
        if header_bytes_done > 0 {
            bbsink_archive_contents(sink, header_bytes_done);
            if pg_checksum_update(
                &raw mut checksum_ctx,
                (*sink).bbs_buffer as *const uint8,
                header_bytes_done,
            ) < 0
            {
                elog!(ERROR, "could not update checksum of base backup");
            }
        }

        /* Update our notion of file position. */
        /* pgoff_t += size_t: computed in an unsigned 64-bit type */
        bytes_done = (bytes_done as uint64).wrapping_add(size_of::<c_uint>() as uint64) as pgoff_t;
        bytes_done = (bytes_done as uint64).wrapping_add(size_of::<c_uint>() as uint64) as pgoff_t;
        bytes_done = (bytes_done as uint64).wrapping_add(size_of::<c_uint>() as uint64) as pgoff_t;
        bytes_done = (bytes_done as uint64).wrapping_add(
            size_of::<BlockNumber>().wrapping_mul(num_incremental_blocks as usize) as uint64,
        ) as pgoff_t;
    }

    /*
     * Loop until we read the amount of data the caller told us to expect. The
     * file could be longer, if it was extended while we were sending it, but
     * for a base backup we can ignore such extended data. It will be restored
     * from WAL.
     */
    loop {
        /*
         * Determine whether we've read all the data that we need, and if not,
         * read some more.
         */
        if incremental_blocks.is_null() {
            /* off_t - pgoff_t, converted to size_t */
            let remaining: usize = filestat.st_size.wrapping_sub(bytes_done) as usize;

            /*
             * If we've read the required number of bytes, then it's time to
             * stop.
             */
            if bytes_done >= filestat.st_size {
                break;
            }

            /*
             * Read as many bytes as will fit in the buffer, or however many
             * are left to read, whichever is less.
             */
            cnt = read_file_data_into_buffer(
                sink,
                readfilename,
                fd,
                bytes_done,
                remaining,
                /* BlockNumber + unsigned * int, computed in unsigned */
                blkno.wrapping_add(segno.wrapping_mul(RELSEG_SIZE as c_uint)),
                verify_checksum,
                &raw mut checksum_failures,
            );
        } else {
            let relative_blkno: BlockNumber;

            /*
             * If we've read all the blocks, then it's time to stop.
             */
            /* int >= unsigned: compared in unsigned */
            if ibindex as c_uint >= num_incremental_blocks {
                break;
            }

            /*
             * Read just one block, whichever one is the next that we're
             * supposed to include.
             */
            relative_blkno = *incremental_blocks.offset(ibindex as isize);
            ibindex += 1;
            cnt = read_file_data_into_buffer(
                sink,
                readfilename,
                fd,
                /* BlockNumber * int, computed in unsigned, converted to off_t */
                relative_blkno.wrapping_mul(BLCKSZ as c_uint) as off_t,
                BLCKSZ as usize,
                /* BlockNumber + unsigned * int, computed in unsigned */
                relative_blkno.wrapping_add(segno.wrapping_mul(RELSEG_SIZE as c_uint)),
                verify_checksum,
                &raw mut checksum_failures,
            );

            /*
             * If we get a partial read, that must mean that the relation is
             * being truncated. Ultimately, it should be truncated to a
             * multiple of BLCKSZ, since this path should only be reached for
             * relation files, but we might transiently observe an
             * intermediate value.
             *
             * It should be fine to treat this just as if the entire block had
             * been truncated away - i.e. fill this and all later blocks with
             * zeroes. WAL replay will fix things up.
             */
            if cnt < BLCKSZ as off_t {
                break;
            }
        }

        /*
         * If the amount of data we were able to read was not a multiple of
         * BLCKSZ, we cannot verify checksums, which are block-level.
         */
        if verify_checksum && (cnt % BLCKSZ as off_t != 0) {
            ereport!(
                WARNING,
                errmsg!(
                    "could not verify checksum in file \"%s\", block %u: read buffer size %d and page size %d differ",
                    readfilename,
                    blkno,
                    cnt as c_int,
                    BLCKSZ
                )
            );
            verify_checksum = false;
        }

        /*
         * If we hit end-of-file, a concurrent truncation must have occurred.
         * That's not an error condition, because WAL replay will fix things
         * up.
         */
        if cnt == 0 {
            break;
        }

        /* Update block number and # of bytes done for next loop iteration. */
        /* BlockNumber += off_t: computed in off_t, converted to BlockNumber */
        blkno = (blkno as off_t).wrapping_add(cnt / BLCKSZ as off_t) as BlockNumber;
        bytes_done = bytes_done.wrapping_add(cnt);

        /*
         * Make sure incremental files with block data are properly aligned
         * (header is a multiple of BLCKSZ, blocks are BLCKSZ too).
         */
        Assert!(
            !((!incremental_blocks.is_null() && num_incremental_blocks > 0)
                && (bytes_done % BLCKSZ as pgoff_t != 0))
        );

        /* Archive the data we just read. */
        bbsink_archive_contents(sink, cnt as usize);

        /* Also feed it to the checksum machinery. */
        if pg_checksum_update(
            &raw mut checksum_ctx,
            (*sink).bbs_buffer as *const uint8,
            cnt as usize,
        ) < 0
        {
            elog!(ERROR, "could not update checksum of base backup");
        }
    }

    /* If the file was truncated while we were sending it, pad it with zeros */
    while bytes_done < filestat.st_size {
        /* off_t - pgoff_t, converted to size_t */
        let remaining: usize = filestat.st_size.wrapping_sub(bytes_done) as usize;
        let nbytes: usize = Min((*sink).bbs_buffer_length, remaining);

        MemSet((*sink).bbs_buffer, 0, nbytes);
        if pg_checksum_update(
            &raw mut checksum_ctx,
            (*sink).bbs_buffer as *const uint8,
            nbytes,
        ) < 0
        {
            elog!(ERROR, "could not update checksum of base backup");
        }
        bbsink_archive_contents(sink, nbytes);
        /* pgoff_t += size_t: computed in an unsigned 64-bit type */
        bytes_done = (bytes_done as uint64).wrapping_add(nbytes as uint64) as pgoff_t;
    }

    /*
     * Pad to a block boundary, per tar format requirements. (This small piece
     * of data is probably not worth throttling, and is not checksummed
     * because it's not actually part of the file.)
     */
    /* the pgoff_t is converted to _tarWritePadding's int parameter */
    _tarWritePadding(sink, bytes_done as c_int);

    CloseTransientFile(fd);

    if checksum_failures > 0 {
        /* the int count is converted to the unsigned long n */
        ereport!(
            WARNING,
            errmsg_plural!(
                "file \"%s\" has a total of %d checksum verification failure",
                "file \"%s\" has a total of %d checksum verification failures",
                checksum_failures as c_ulong,
                readfilename,
                checksum_failures
            )
        );

        pgstat_prepare_report_checksum_failure(dboid);
        pgstat_report_checksum_failures_in_db(dboid, checksum_failures);
    }

    /* long long += int */
    total_checksum_failures = total_checksum_failures.wrapping_add(checksum_failures as c_longlong);

    AddFileToBackupManifest(
        manifest,
        spcoid,
        tarfilename,
        filestat.st_size as usize,
        st_mtime(&raw const filestat) as pg_time_t,
        &raw mut checksum_ctx,
    );

    true
}

/*
 * Read some more data from the file into the bbsink's buffer, verifying
 * checksums as required.
 *
 * 'offset' is the file offset from which we should begin to read, and
 * 'length' is the amount of data that should be read. The actual amount
 * of data read will be less than the requested amount if the bbsink's
 * buffer isn't big enough to hold it all, or if the underlying file has
 * been truncated. The return value is the number of bytes actually read.
 *
 * 'blkno' is the block number of the first page in the bbsink's buffer
 * relative to the start of the relation.
 *
 * 'verify_checksum' indicates whether we should try to verify checksums
 * for the blocks we read. If we do this, we'll update *checksum_failures
 * and issue warnings as appropriate.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn read_file_data_into_buffer(
    sink: *mut bbsink,
    readfilename: *const c_char,
    fd: c_int,
    offset: off_t,
    length: usize,
    blkno: BlockNumber,
    verify_checksum: bool,
    checksum_failures: *mut c_int,
) -> off_t {
    pg_func!(read_file_data_into_buffer);
    let mut cnt: off_t;
    let mut i: c_int;
    let mut page: *mut c_char;

    /* Try to read some more data. */
    cnt = basebackup_read_file(
        fd,
        (*sink).bbs_buffer,
        Min((*sink).bbs_buffer_length, length),
        offset,
        readfilename,
        true,
    ) as off_t;

    /* Can't verify checksums if read length is not a multiple of BLCKSZ. */
    if !verify_checksum || (cnt % BLCKSZ as off_t) != 0 {
        return cnt;
    }

    /* Verify checksum for each block. */
    i = 0;
    while (i as off_t) < cnt / BLCKSZ as off_t {
        let reread_cnt: c_int;
        /* uninitialized in the C; set by verify_page_checksum on failure */
        let mut expected_checksum: uint16 = 0;

        /* BLCKSZ * i: int, bounded by the buffer's length */
        page = (*sink).bbs_buffer.offset((BLCKSZ * i) as isize);

        /* If the page is OK, go on to the next one. */
        /* blkno + i: BlockNumber + int, computed in unsigned */
        if verify_page_checksum(
            page,
            (*(*sink).bbs_state).startptr,
            blkno.wrapping_add(i as c_uint),
            &raw mut expected_checksum,
        ) {
            i += 1;
            continue;
        }

        /*
         * Retry the block on the first failure.  It's possible that we read
         * the first 4K page of the block just before postgres updated the
         * entire block so it ends up looking torn to us. If, before we retry
         * the read, the concurrent write of the block finishes, the page LSN
         * will be updated and we'll realize that we should ignore this block.
         *
         * There's no guarantee that this will actually happen, though: the
         * torn write could take an arbitrarily long time to complete.
         * Retrying multiple times wouldn't fix this problem, either, though
         * it would reduce the chances of it happening in practice. The only
         * real fix here seems to be to have some kind of interlock that
         * allows us to wait until we can be certain that no write to the
         * block is in progress. Since we don't have any such thing right now,
         * we just do this and hope for the best.
         */
        reread_cnt = basebackup_read_file(
            fd,
            (*sink).bbs_buffer.offset((BLCKSZ * i) as isize),
            BLCKSZ as usize,
            offset.wrapping_add((BLCKSZ * i) as off_t),
            readfilename,
            false,
        ) as c_int;
        if reread_cnt == 0 {
            /*
             * If we hit end-of-file, a concurrent truncation must have
             * occurred, so reduce cnt to reflect only the blocks already
             * processed and break out of this loop.
             */
            cnt = (BLCKSZ * i) as off_t;
            break;
        }

        /* If the page now looks OK, go on to the next one. */
        if verify_page_checksum(
            page,
            (*(*sink).bbs_state).startptr,
            blkno.wrapping_add(i as c_uint),
            &raw mut expected_checksum,
        ) {
            i += 1;
            continue;
        }

        /* Handle checksum failure. */
        *checksum_failures += 1;
        if *checksum_failures <= 5 {
            /* the two uint16 values are promoted to int */
            ereport!(
                WARNING,
                errmsg!(
                    "checksum verification failed in file \"%s\", block %u: calculated %X but expected %X",
                    readfilename,
                    blkno.wrapping_add(i as c_uint),
                    expected_checksum as c_uint,
                    (*(page as PageHeader)).pd_checksum as c_uint
                )
            );
        }
        if *checksum_failures == 5 {
            ereport!(
                WARNING,
                errmsg!(
                    "further checksum verification failures in file \"%s\" will not be reported",
                    readfilename
                )
            );
        }
        i += 1;
    }

    cnt
}

/*
 * Push data into a bbsink.
 *
 * It's better, when possible, to read data directly into the bbsink's buffer,
 * rather than using this function to copy it into the buffer; this function is
 * for cases where that approach is not practical.
 *
 * bytes_done should point to a count of the number of bytes that are
 * currently used in the bbsink's buffer. Upon return, the bytes identified by
 * data and length will have been copied into the bbsink's buffer, flushing
 * as required, and *bytes_done will have been updated accordingly. If the
 * buffer was flushed, the previous contents will also have been fed to
 * checksum_ctx.
 *
 * Note that after one or more calls to this function it is the caller's
 * responsibility to perform any required final flush.
 */
unsafe fn push_to_sink(
    sink: *mut bbsink,
    checksum_ctx: *mut pg_checksum_context,
    bytes_done: *mut usize,
    mut data: *mut c_void,
    mut length: usize,
) {
    pg_func!(push_to_sink);
    while length > 0 {
        let bytes_to_copy: usize;

        /*
         * We use < here rather than <= so that if the data exactly fills the
         * remaining buffer space, we trigger a flush now.
         */
        if length < (*sink).bbs_buffer_length.wrapping_sub(*bytes_done) {
            /* Append remaining data to buffer. */
            memcpy(
                (*sink).bbs_buffer.add(*bytes_done).cast::<c_void>(),
                data,
                length,
            );
            *bytes_done = (*bytes_done).wrapping_add(length);
            return;
        }

        /* Copy until buffer is full and flush it. */
        bytes_to_copy = (*sink).bbs_buffer_length.wrapping_sub(*bytes_done);
        memcpy(
            (*sink).bbs_buffer.add(*bytes_done).cast::<c_void>(),
            data,
            bytes_to_copy,
        );
        data = data.cast::<c_char>().add(bytes_to_copy).cast::<c_void>();
        length = length.wrapping_sub(bytes_to_copy);
        bbsink_archive_contents(sink, (*sink).bbs_buffer_length);
        if pg_checksum_update(
            checksum_ctx,
            (*sink).bbs_buffer as *const uint8,
            (*sink).bbs_buffer_length,
        ) < 0
        {
            elog!(ERROR, "could not update checksum");
        }
        *bytes_done = 0;
    }
}

/*
 * Try to verify the checksum for the provided page, if it seems appropriate
 * to do so.
 *
 * Returns true if verification succeeds or if we decide not to check it,
 * and false if verification fails. When return false, it also sets
 * *expected_checksum to the computed value.
 */
unsafe fn verify_page_checksum(
    page: Page,
    start_lsn: XLogRecPtr,
    blkno: BlockNumber,
    expected_checksum: *mut uint16,
) -> bool {
    let phdr: PageHeader;
    let checksum: uint16;

    /*
     * Only check pages which have not been modified since the start of the
     * base backup. Otherwise, they might have been written only halfway and
     * the checksum would not be valid.  However, replaying WAL would
     * reinstate the correct page in this case. We also skip completely new
     * pages, since they don't have a checksum yet.
     */
    if PageIsNew(page) || PageGetLSN(page) >= start_lsn {
        return true;
    }

    /* Perform the actual checksum calculation. */
    checksum = pg_checksum_page(page, blkno);

    /* See whether it matches the value from the page. */
    phdr = page as PageHeader;
    if (*phdr).pd_checksum == checksum {
        return true;
    }
    *expected_checksum = checksum;
    false
}

unsafe fn _tarWriteHeader(
    sink: *mut bbsink,
    filename: *const c_char,
    linktarget: *const c_char,
    statbuf: *mut stat,
    sizeonly: bool,
) -> int64 {
    pg_func!(_tarWriteHeader);
    let rc: tarError;

    if !sizeonly {
        /*
         * As of this writing, the smallest supported block size is 1kB, which
         * is twice TAR_BLOCK_SIZE. Since the buffer size is required to be a
         * multiple of BLCKSZ, it should be safe to assume that the buffer is
         * large enough to fit an entire tar block. We double-check by means
         * of these assertions.
         */
        const _: () = assert!(TAR_BLOCK_SIZE <= BLCKSZ, "BLCKSZ too small for tar block");
        Assert!((*sink).bbs_buffer_length >= TAR_BLOCK_SIZE as usize);

        rc = tarCreateHeader(
            (*sink).bbs_buffer,
            filename,
            linktarget,
            (*statbuf).st_size,
            (*statbuf).st_mode,
            (*statbuf).st_uid,
            (*statbuf).st_gid,
            st_mtime(statbuf),
        );

        match rc {
            TAR_OK => {}
            TAR_NAME_TOO_LONG => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("file name too long for tar format: \"%s\"", filename)
                );
                /* break; */
            }
            TAR_SYMLINK_TOO_LONG => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!(
                        "symbolic link target too long for tar format: file name \"%s\", target \"%s\"",
                        filename,
                        linktarget
                    )
                );
                /* break; */
            }
            _ => {
                /* the enum value is passed as an int */
                elog!(ERROR, "unrecognized tar error: %d", rc as c_int);
            }
        }

        bbsink_archive_contents(sink, TAR_BLOCK_SIZE as usize);
    }

    TAR_BLOCK_SIZE as int64
}

/*
 * Pad with zero bytes out to a multiple of TAR_BLOCK_SIZE.
 */
unsafe fn _tarWritePadding(sink: *mut bbsink, len: c_int) {
    /* the int is converted to size_t, and the size_t result to int */
    let pad: c_int = tarPaddingBytesRequired(len as usize) as c_int;

    /*
     * As in _tarWriteHeader, it should be safe to assume that the buffer is
     * large enough that we don't need to do this in multiple chunks.
     */
    Assert!((*sink).bbs_buffer_length >= TAR_BLOCK_SIZE as usize);
    Assert!(pad <= TAR_BLOCK_SIZE);

    if pad > 0 {
        MemSet((*sink).bbs_buffer, 0, pad as Size);
        bbsink_archive_contents(sink, pad as usize);
    }
}

/*
 * If the entry in statbuf is a link, then adjust statbuf to make it look like a
 * directory, so that it will be written that way.
 */
unsafe fn convert_link_to_directory(_pathbuf: *const c_char, statbuf: *mut stat) {
    /* If symlink, write it as a directory anyway */
    if S_ISLNK((*statbuf).st_mode) != 0 {
        /* int | int, converted to mode_t */
        (*statbuf).st_mode = (S_IFDIR | pg_dir_create_mode) as mode_t;
    }
}

/*
 * Read some data from a file, setting a wait event and reporting any error
 * encountered.
 *
 * If partial_read_ok is false, also report an error if the number of bytes
 * read is not equal to the number of bytes requested.
 *
 * Returns the number of bytes read.
 */
unsafe fn basebackup_read_file(
    fd: c_int,
    buf: *mut c_char,
    nbytes: usize,
    offset: off_t,
    filename: *const c_char,
    partial_read_ok: bool,
) -> isize {
    pg_func!(basebackup_read_file);
    let rc: isize;

    pgstat_report_wait_start(WAIT_EVENT_BASEBACKUP_READ);
    rc = pg_pread(fd, buf.cast::<c_void>(), nbytes, offset);
    pgstat_report_wait_end();

    if rc < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not read file \"%s\": %m", filename)
        );
    }
    /* ssize_t != size_t: compared in size_t */
    if !partial_read_ok && rc > 0 && rc as usize != nbytes {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not read file \"%s\": read %zd of %zu",
                filename,
                rc,
                nbytes
            )
        );
    }

    rc
}

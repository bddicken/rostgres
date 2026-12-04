/*-------------------------------------------------------------------------
 *
 * basebackup_incremental.rs
 *	  code for incremental backup support
 *
 * This code isn't actually in charge of taking an incremental backup;
 * the actual construction of the incremental backup happens in
 * basebackup.c. Here, we're concerned with providing the necessary
 * supports for that operation. In particular, we need to parse the
 * backup manifest supplied by the user taking the incremental backup
 * and extract the required information from it.
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/backup/basebackup_incremental.rs
 *
 * Ported from basebackup_incremental.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{ManuallyDrop, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memmove, strcmp, strlen, strrchr};
use pg_sys::*;

pg_check_decl!(CreateIncrementalBackupInfo(_));
pg_check_decl!(AppendIncrementalManifestData(_, _, _));
pg_check_decl!(FinalizeIncrementalManifest(_));
pg_check_decl!(PrepareForIncrementalBackup(_, _));
pg_check_decl!(GetIncrementalFilePath(_, _, _, _, _));
pg_check_decl!(GetFileBackupMethod(_, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(GetIncrementalHeaderSize(_));
pg_check_decl!(GetIncrementalFileSize(_));

/* #define	BLOCKS_PER_READ			512 */
const BLOCKS_PER_READ: c_int = 512;

/*
 * We expect to find the last lines of the manifest, including the checksum,
 * in the last MIN_CHUNK bytes of the manifest. We trigger an incremental
 * parse step if we are about to overflow MAX_CHUNK bytes.
 */
/* #define MIN_CHUNK  1024 */
const MIN_CHUNK: c_int = 1024;
/* #define MAX_CHUNK (128 *  1024) */
const MAX_CHUNK: c_int = 128 * 1024;

/*
 * Details extracted from the WAL ranges present in the supplied backup manifest.
 */
#[repr(C)]
struct backup_wal_range {
    tli: TimeLineID,
    start_lsn: XLogRecPtr,
    end_lsn: XLogRecPtr,
}

/*
 * Details extracted from the file list present in the supplied backup manifest.
 */
#[repr(C)]
struct backup_file_entry {
    status: uint32,
    path: *const c_char,
    size: uint64,
}

/*
 * #define SH_PREFIX               backup_file
 * #define SH_ELEMENT_TYPE			backup_file_entry
 * #define SH_KEY_TYPE             const char *
 * #define SH_KEY                  path
 * #define SH_HASH_KEY(tb, key)    hash_string_pointer(key)
 * #define SH_EQUAL(tb, a, b)		(strcmp(a, b) == 0)
 * #define SH_SCOPE                static inline
 * #define SH_DECLARE
 * #define SH_DEFINE
 * #include "lib/simplehash.h"
 *
 * The template's Rust form is in pg_sys (include/lib/simplehash.rs).
 */
struct backup_file;

impl SimpleHash for backup_file {
    type SH_ELEMENT_TYPE = backup_file_entry;
    type SH_KEY_TYPE = *const c_char;

    const SH_STORE_HASH: bool = false;

    const SH_COMPUTE_SIZE_NAME: &'static CStr = c"backup_file_compute_size";
    const SH_INSERT_HASH_INTERNAL_NAME: &'static CStr = c"backup_file_insert_hash_internal";

    unsafe fn SH_KEY(a: *mut backup_file_entry) -> *mut *const c_char {
        &raw mut (*a).path
    }

    /*
     * The status member is a uint32.  The C compares it with the SH_STATUS
     * constants in unsigned int and assigns them to it; the conversion to
     * int here gives the same result of each comparison for every value.
     */
    unsafe fn SH_GET_STATUS(a: *mut backup_file_entry) -> c_int {
        (*a).status as c_int
    }

    unsafe fn SH_SET_STATUS(a: *mut backup_file_entry, status: SH_STATUS) {
        (*a).status = status as uint32;
    }

    unsafe fn SH_HASH_KEY(_tb: *mut backup_file_hash, key: *const c_char) -> uint32 {
        hash_string_pointer(key)
    }

    unsafe fn SH_EQUAL(_tb: *mut backup_file_hash, a: *const c_char, b: *const c_char) -> bool {
        strcmp(a, b) == 0
    }

    /* SH_GET_HASH is not defined: SH_STORE_HASH is not */
    unsafe fn SH_GET_HASH(_tb: *mut backup_file_hash, _a: *mut backup_file_entry) -> *mut uint32 {
        pg_unreachable()
    }
}

/* The template's table type for this instantiation: backup_file_hash. */
type backup_file_hash = SH_TYPE<backup_file>;

/* The functions of the template that this file calls, by their C names. */
unsafe fn backup_file_create(
    ctx: MemoryContext,
    nelements: uint32,
    private_data: *mut c_void,
) -> *mut backup_file_hash {
    SH_CREATE::<backup_file>(ctx, nelements, private_data)
}

unsafe fn backup_file_insert(
    tb: *mut backup_file_hash,
    key: *const c_char,
    found: *mut bool,
) -> *mut backup_file_entry {
    SH_INSERT::<backup_file>(tb, key, found)
}

unsafe fn backup_file_lookup(
    tb: *mut backup_file_hash,
    key: *const c_char,
) -> *mut backup_file_entry {
    SH_LOOKUP::<backup_file>(tb, key)
}

/*
 * The struct that basebackup_incremental.h declares only
 * (`typedef struct IncrementalBackupInfo IncrementalBackupInfo;`); this
 * definition shadows the opaque one of the bindings, which the exported
 * functions' signatures name as pg_sys::IncrementalBackupInfo.
 */
#[repr(C)]
struct IncrementalBackupInfo {
    /* Memory context for this object and its subsidiary objects. */
    mcxt: MemoryContext,

    /* Temporary buffer for storing the manifest while parsing it. */
    buf: StringInfoData,

    /* WAL ranges extracted from the backup manifest. */
    manifest_wal_ranges: *mut List,

    /*
     * Files extracted from the backup manifest.
     *
     * We don't really need this information, because we use WAL summaries to
     * figure out what's changed. It would be unsafe to just rely on the list
     * of files that existed before, because it's possible for a file to be
     * removed and a new one created with the same name and different
     * contents. In such cases, the whole file must still be sent. We can tell
     * from the WAL summaries whether that happened, but not from the file
     * list.
     *
     * Nonetheless, this data is useful for sanity checking. If a file that we
     * think we shouldn't need to send is not present in the manifest for the
     * prior backup, something has gone terribly wrong. We retain the file
     * names and sizes, but not the checksums or last modified times, for
     * which we have no use.
     *
     * One significant downside of storing this data is that it consumes
     * memory. If that turns out to be a problem, we might have to decide not
     * to retain this information, or to make it optional.
     */
    manifest_files: *mut backup_file_hash,

    /*
     * Block-reference table for the incremental backup.
     *
     * It's possible that storing the entire block-reference table in memory
     * will be a problem for some users. The in-memory format that we're using
     * here is pretty efficient, converging to little more than 1 bit per
     * block for relation forks with large numbers of modified blocks. It's
     * possible, however, that if you try to perform an incremental backup of
     * a database with a sufficiently large number of relations on a
     * sufficiently small machine, you could run out of memory here. If that
     * turns out to be a problem in practice, we'll need to be more clever.
     */
    brtab: *mut BlockRefTable,

    /*
     * State object for incremental JSON parsing
     */
    inc_state: *mut JsonManifestParseIncrementalState,
}

/* Layout of the C's structs (sizeof/offsetof, compiled on arm64 macOS) */
const _: () = {
    assert!(size_of::<backup_wal_range>() == 24);
    assert!(offset_of!(backup_wal_range, tli) == 0);
    assert!(offset_of!(backup_wal_range, start_lsn) == 8);
    assert!(offset_of!(backup_wal_range, end_lsn) == 16);
    assert!(size_of::<backup_file_entry>() == 24);
    assert!(offset_of!(backup_file_entry, status) == 0);
    assert!(offset_of!(backup_file_entry, path) == 8);
    assert!(offset_of!(backup_file_entry, size) == 16);
    assert!(size_of::<IncrementalBackupInfo>() == 64);
    assert!(offset_of!(IncrementalBackupInfo, mcxt) == 0);
    assert!(offset_of!(IncrementalBackupInfo, buf) == 8);
    assert!(offset_of!(IncrementalBackupInfo, manifest_wal_ranges) == 32);
    assert!(offset_of!(IncrementalBackupInfo, manifest_files) == 40);
    assert!(offset_of!(IncrementalBackupInfo, brtab) == 48);
    assert!(offset_of!(IncrementalBackupInfo, inc_state) == 56);
};

/*
 * Create a new object for storing information extracted from the manifest
 * supplied when creating an incremental backup.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateIncrementalBackupInfo(
    mcxt: MemoryContext,
) -> *mut pg_sys::IncrementalBackupInfo {
    let ib: *mut IncrementalBackupInfo;
    let oldcontext: MemoryContext;
    let context: *mut JsonManifestParseContext;

    oldcontext = MemoryContextSwitchTo(mcxt);

    ib = palloc0_object::<IncrementalBackupInfo>();
    (*ib).mcxt = mcxt;
    initStringInfo(&raw mut (*ib).buf);

    /*
     * It's hard to guess how many files a "typical" installation will have in
     * the data directory, but a fresh initdb creates almost 1000 files as of
     * this writing, so it seems to make sense for our estimate to
     * substantially higher.
     */
    (*ib).manifest_files = backup_file_create(mcxt, 10000, null_mut());

    context = palloc0_object::<JsonManifestParseContext>();
    /* Parse the manifest. */
    (*context).private_data = ib.cast::<c_void>();
    (*context).version_cb = Some(manifest_process_version);
    (*context).system_identifier_cb = Some(manifest_process_system_identifier);
    (*context).per_file_cb = Some(manifest_process_file);
    (*context).per_wal_range_cb = Some(manifest_process_wal_range);
    (*context).error_cb = Some(manifest_report_error);

    (*ib).inc_state = json_parse_manifest_incremental_init(context);

    MemoryContextSwitchTo(oldcontext);

    ib.cast::<pg_sys::IncrementalBackupInfo>()
}

/*
 * Before taking an incremental backup, the caller must supply the backup
 * manifest from a prior backup. Each chunk of manifest data received
 * from the client should be passed to this function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AppendIncrementalManifestData(
    ib: *mut pg_sys::IncrementalBackupInfo,
    data: *const c_char,
    len: c_int,
) {
    let ib: *mut IncrementalBackupInfo = ib.cast::<IncrementalBackupInfo>();
    let oldcontext: MemoryContext;

    /* Switch to our memory context. */
    oldcontext = MemoryContextSwitchTo((*ib).mcxt);

    if (*ib).buf.len > MIN_CHUNK && (*ib).buf.len.wrapping_add(len) > MAX_CHUNK {
        /*
         * time for an incremental parse. We'll do all but the last MIN_CHUNK
         * so that we have enough left for the final piece.
         */
        json_parse_manifest_incremental_chunk(
            (*ib).inc_state,
            (*ib).buf.data,
            ((*ib).buf.len - MIN_CHUNK) as usize,
            false,
        );
        /* now remove what we just parsed  */
        memmove(
            (*ib).buf.data.cast::<c_void>(),
            (*ib)
                .buf
                .data
                .offset(((*ib).buf.len - MIN_CHUNK) as isize)
                .cast::<c_void>(),
            (MIN_CHUNK + 1) as usize,
        );
        (*ib).buf.len = MIN_CHUNK;
    }

    appendBinaryStringInfo(&raw mut (*ib).buf, data.cast::<c_void>(), len);

    /* Switch back to previous memory context. */
    MemoryContextSwitchTo(oldcontext);
}

/*
 * Finalize an IncrementalBackupInfo object after all manifest data has
 * been supplied via calls to AppendIncrementalManifestData.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FinalizeIncrementalManifest(ib: *mut pg_sys::IncrementalBackupInfo) {
    let ib: *mut IncrementalBackupInfo = ib.cast::<IncrementalBackupInfo>();
    let oldcontext: MemoryContext;

    /* Switch to our memory context. */
    oldcontext = MemoryContextSwitchTo((*ib).mcxt);

    /* Parse the last chunk of the manifest */
    json_parse_manifest_incremental_chunk(
        (*ib).inc_state,
        (*ib).buf.data,
        (*ib).buf.len as usize,
        true,
    );

    /* Done with the buffer, so release memory. */
    pfree((*ib).buf.data.cast::<c_void>());
    (*ib).buf.data = null_mut();

    /* Done with inc_state, so release that memory too */
    json_parse_manifest_incremental_shutdown((*ib).inc_state);

    /* Switch back to previous memory context. */
    MemoryContextSwitchTo(oldcontext);
}

/*
 * Prepare to take an incremental backup.
 *
 * Before this function is called, AppendIncrementalManifestData and
 * FinalizeIncrementalManifest should have already been called to pass all
 * the manifest data to this object.
 *
 * This function performs sanity checks on the data extracted from the
 * manifest and figures out for which WAL ranges we need summaries, and
 * whether those summaries are available. Then, it reads and combines the
 * data from those summary files. It also updates the backup_state with the
 * reference TLI and LSN for the prior backup.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrepareForIncrementalBackup(
    ib: *mut pg_sys::IncrementalBackupInfo,
    backup_state: *mut BackupState,
) {
    pg_func!(PrepareForIncrementalBackup);
    let ib: *mut IncrementalBackupInfo = ib.cast::<IncrementalBackupInfo>();
    let oldcontext: MemoryContext;
    let expectedTLEs: *mut List;
    let all_wslist: *mut List;
    let mut required_wslist: *mut List = NIL;
    let mut lc: *mut ListCell;
    let tlep: *mut *mut TimeLineHistoryEntry;
    let num_wal_ranges: c_int;
    let mut found_backup_start_tli: bool = false;
    let mut earliest_wal_range_tli: TimeLineID = 0;
    let mut earliest_wal_range_start_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut latest_wal_range_tli: TimeLineID = 0;

    Assert!((*ib).buf.data.is_null());

    /* Switch to our memory context. */
    oldcontext = MemoryContextSwitchTo((*ib).mcxt);

    /*
     * A valid backup manifest must always contain at least one WAL range
     * (usually exactly one, unless the backup spanned a timeline switch).
     */
    num_wal_ranges = list_length((*ib).manifest_wal_ranges);
    if num_wal_ranges == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("manifest contains no required WAL ranges")
        );
    }

    /*
     * Match up the TLIs that appear in the WAL ranges of the backup manifest
     * with those that appear in this server's timeline history. We expect
     * every backup_wal_range to match to a TimeLineHistoryEntry; if it does
     * not, that's an error.
     *
     * This loop also decides which of the WAL ranges is the manifest is most
     * ancient and which one is the newest, according to the timeline history
     * of this server, and stores TLIs of those WAL ranges into
     * earliest_wal_range_tli and latest_wal_range_tli. It also updates
     * earliest_wal_range_start_lsn to the start LSN of the WAL range for
     * earliest_wal_range_tli.
     *
     * Note that the return value of readTimeLineHistory puts the latest
     * timeline at the beginning of the list, not the end. Hence, the earliest
     * TLI is the one that occurs nearest the end of the list returned by
     * readTimeLineHistory, and the latest TLI is the one that occurs closest
     * to the beginning.
     */
    expectedTLEs = readTimeLineHistory((*backup_state).starttli);
    /* int * size_t, computed in size_t */
    tlep = palloc0((num_wal_ranges as usize).wrapping_mul(size_of::<*mut TimeLineHistoryEntry>()))
        .cast::<*mut TimeLineHistoryEntry>();
    let mut i: c_int = 0;
    while i < num_wal_ranges {
        let range: *mut backup_wal_range =
            list_nth((*ib).manifest_wal_ranges, i).cast::<backup_wal_range>();
        let mut saw_earliest_wal_range_tli: bool = false;
        let mut saw_latest_wal_range_tli: bool = false;

        /* Search this server's history for this WAL range's TLI. */
        foreach!(lc, expectedTLEs, {
            let tle: *mut TimeLineHistoryEntry = (*lfirst(lc)).cast::<TimeLineHistoryEntry>();

            if (*tle).tli == (*range).tli {
                *tlep.offset(i as isize) = tle;
                break;
            }

            if (*tle).tli == earliest_wal_range_tli {
                saw_earliest_wal_range_tli = true;
            }
            if (*tle).tli == latest_wal_range_tli {
                saw_latest_wal_range_tli = true;
            }
        });

        /*
         * An incremental backup can only be taken relative to a backup that
         * represents a previous state of this server. If the backup requires
         * WAL from a timeline that's not in our history, that definitely
         * isn't the case.
         */
        if (*tlep.offset(i as isize)).is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "timeline %u found in manifest, but not in this server's history",
                    (*range).tli
                )
            );
        }

        /*
         * If we found this TLI in the server's history before encountering
         * the latest TLI seen so far in the server's history, then this TLI
         * is the latest one seen so far.
         *
         * If on the other hand we saw the earliest TLI seen so far before
         * finding this TLI, this TLI is earlier than the earliest one seen so
         * far. And if this is the first TLI for which we've searched, it's
         * also the earliest one seen so far.
         *
         * On the first loop iteration, both things should necessarily be
         * true.
         */
        if !saw_latest_wal_range_tli {
            latest_wal_range_tli = (*range).tli;
        }
        if earliest_wal_range_tli == 0 || saw_earliest_wal_range_tli {
            earliest_wal_range_tli = (*range).tli;
            earliest_wal_range_start_lsn = (*range).start_lsn;
        }
        i += 1;
    }

    /*
     * Propagate information about the prior backup into the backup_label that
     * will be generated for this backup.
     */
    (*backup_state).istartpoint = earliest_wal_range_start_lsn;
    (*backup_state).istarttli = earliest_wal_range_tli;

    /*
     * Sanity check start and end LSNs for the WAL ranges in the manifest.
     *
     * Commonly, there won't be any timeline switches during the prior backup
     * at all, but if there are, they should happen at the same LSNs that this
     * server switched timelines.
     *
     * Whether there are any timeline switches during the prior backup or not,
     * the prior backup shouldn't require any WAL from a timeline prior to the
     * start of that timeline. It also shouldn't require any WAL from later
     * than the start of this backup.
     *
     * If any of these sanity checks fail, one possible explanation is that
     * the user has generated WAL on the same timeline with the same LSNs more
     * than once. For instance, if two standbys running on timeline 1 were
     * both promoted and (due to a broken archiving setup) both selected new
     * timeline ID 2, then it's possible that one of these checks might trip.
     *
     * Note that there are lots of ways for the user to do something very bad
     * without tripping any of these checks, and they are not intended to be
     * comprehensive. It's pretty hard to see how we could be certain of
     * anything here. However, if there's a problem staring us right in the
     * face, it's best to report it, so we do.
     */
    let mut i: c_int = 0;
    while i < num_wal_ranges {
        let range: *mut backup_wal_range =
            list_nth((*ib).manifest_wal_ranges, i).cast::<backup_wal_range>();
        let tle_i: *mut TimeLineHistoryEntry = *tlep.offset(i as isize);

        if (*range).tli == earliest_wal_range_tli {
            if (*range).start_lsn < (*tle_i).begin {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "manifest requires WAL from initial timeline %u starting at %X/%08X, but that timeline begins at %X/%08X",
                        (*range).tli,
                        /* LSN_FORMAT_ARGS(range->start_lsn) */
                        ((*range).start_lsn >> 32) as uint32,
                        (*range).start_lsn as uint32,
                        /* LSN_FORMAT_ARGS(tlep[i]->begin) */
                        ((*tle_i).begin >> 32) as uint32,
                        (*tle_i).begin as uint32
                    )
                );
            }
        } else {
            if (*range).start_lsn != (*tle_i).begin {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "manifest requires WAL from continuation timeline %u starting at %X/%08X, but that timeline begins at %X/%08X",
                        (*range).tli,
                        /* LSN_FORMAT_ARGS(range->start_lsn) */
                        ((*range).start_lsn >> 32) as uint32,
                        (*range).start_lsn as uint32,
                        /* LSN_FORMAT_ARGS(tlep[i]->begin) */
                        ((*tle_i).begin >> 32) as uint32,
                        (*tle_i).begin as uint32
                    )
                );
            }
        }

        if (*range).tli == latest_wal_range_tli {
            /*
             * If the prior backup's final timeline is now historic, its WAL
             * range must not extend past the switch point. Otherwise, the
             * backup may contain changes outside this server's history.
             */
            if XLogRecPtrIsValid((*tle_i).end) && (*range).end_lsn > (*tle_i).end {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "manifest requires WAL from final timeline %u ending at %X/%08X, but this server switched timelines at %X/%08X",
                        (*range).tli,
                        /* LSN_FORMAT_ARGS(range->end_lsn) */
                        ((*range).end_lsn >> 32) as uint32,
                        (*range).end_lsn as uint32,
                        /* LSN_FORMAT_ARGS(tlep[i]->end) */
                        ((*tle_i).end >> 32) as uint32,
                        (*tle_i).end as uint32
                    )
                );
            }

            if (*range).end_lsn > (*backup_state).startpoint {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "manifest requires WAL from final timeline %u ending at %X/%08X, but this backup starts at %X/%08X",
                        (*range).tli,
                        /* LSN_FORMAT_ARGS(range->end_lsn) */
                        ((*range).end_lsn >> 32) as uint32,
                        (*range).end_lsn as uint32,
                        /* LSN_FORMAT_ARGS(backup_state->startpoint) */
                        ((*backup_state).startpoint >> 32) as uint32,
                        (*backup_state).startpoint as uint32
                    ),
                    errhint!(
                        "This can happen for incremental backups on a standby if there was little activity since the previous backup."
                    )
                );
            }
        } else {
            if (*range).end_lsn != (*tle_i).end {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "manifest requires WAL from non-final timeline %u ending at %X/%08X, but this server switched timelines at %X/%08X",
                        (*range).tli,
                        /* LSN_FORMAT_ARGS(range->end_lsn) */
                        ((*range).end_lsn >> 32) as uint32,
                        (*range).end_lsn as uint32,
                        /* LSN_FORMAT_ARGS(tlep[i]->end) */
                        ((*tle_i).end >> 32) as uint32,
                        (*tle_i).end as uint32
                    )
                );
            }
        }

        i += 1;
    }

    /*
     * Wait for WAL summarization to catch up to the backup start LSN. This
     * will throw an error if the WAL summarizer appears to be stuck. If WAL
     * summarization gets disabled while we're waiting, this will return
     * immediately, and we'll error out further down if the WAL summaries are
     * incomplete.
     */
    WaitForWalSummarization((*backup_state).startpoint);

    /*
     * Retrieve a list of all WAL summaries on any timeline that overlap with
     * the LSN range of interest. We could instead call GetWalSummaries() once
     * per timeline in the loop that follows, but that would involve reading
     * the directory multiple times. It should be mildly faster - and perhaps
     * a bit safer - to do it just once.
     */
    all_wslist = GetWalSummaries(0, earliest_wal_range_start_lsn, (*backup_state).startpoint);

    /*
     * We need WAL summaries for everything that happened during the prior
     * backup and everything that happened afterward up until the point where
     * the current backup started.
     */
    foreach!(lc, expectedTLEs, {
        let tle: *mut TimeLineHistoryEntry = (*lfirst(lc)).cast::<TimeLineHistoryEntry>();
        let mut tli_start_lsn: XLogRecPtr = (*tle).begin;
        let mut tli_end_lsn: XLogRecPtr = (*tle).end;
        let mut tli_missing_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
        let tli_wslist: *mut List;

        /*
         * Working through the history of this server from the current
         * timeline backwards, we skip everything until we find the timeline
         * where this backup started. Most of the time, this means we won't
         * skip anything at all, as it's unlikely that the timeline has
         * changed since the beginning of the backup moments ago.
         */
        if (*tle).tli == (*backup_state).starttli {
            found_backup_start_tli = true;
            tli_end_lsn = (*backup_state).startpoint;
        } else if !found_backup_start_tli {
            continue;
        }

        /*
         * Find the summaries that overlap the LSN range of interest for this
         * timeline. If this is the earliest timeline involved, the range of
         * interest begins with the start LSN of the prior backup; otherwise,
         * it begins at the LSN at which this timeline came into existence. If
         * this is the latest TLI involved, the range of interest ends at the
         * start LSN of the current backup; otherwise, it ends at the point
         * where we switched from this timeline to the next one.
         */
        if (*tle).tli == earliest_wal_range_tli {
            tli_start_lsn = earliest_wal_range_start_lsn;
        }
        tli_wslist = FilterWalSummaries(all_wslist, (*tle).tli, tli_start_lsn, tli_end_lsn);

        /*
         * There is no guarantee that the WAL summaries we found cover the
         * entire range of LSNs for which summaries are required, or indeed
         * that we found any WAL summaries at all. Check whether we have a
         * problem of that sort.
         */
        if !WalSummariesAreComplete(
            tli_wslist,
            tli_start_lsn,
            tli_end_lsn,
            &raw mut tli_missing_lsn,
        ) {
            if !XLogRecPtrIsValid(tli_missing_lsn) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "WAL summaries are required on timeline %u from %X/%08X to %X/%08X, but no summaries for that timeline and LSN range exist",
                        (*tle).tli,
                        /* LSN_FORMAT_ARGS(tli_start_lsn) */
                        (tli_start_lsn >> 32) as uint32,
                        tli_start_lsn as uint32,
                        /* LSN_FORMAT_ARGS(tli_end_lsn) */
                        (tli_end_lsn >> 32) as uint32,
                        tli_end_lsn as uint32
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "WAL summaries are required on timeline %u from %X/%08X to %X/%08X, but the summaries for that timeline and LSN range are incomplete",
                        (*tle).tli,
                        /* LSN_FORMAT_ARGS(tli_start_lsn) */
                        (tli_start_lsn >> 32) as uint32,
                        tli_start_lsn as uint32,
                        /* LSN_FORMAT_ARGS(tli_end_lsn) */
                        (tli_end_lsn >> 32) as uint32,
                        tli_end_lsn as uint32
                    ),
                    errdetail!(
                        "The first unsummarized LSN in this range is %X/%08X.",
                        /* LSN_FORMAT_ARGS(tli_missing_lsn) */
                        (tli_missing_lsn >> 32) as uint32,
                        tli_missing_lsn as uint32
                    )
                );
            }
        }

        /*
         * Remember that we need to read these summaries.
         *
         * Technically, it's possible that this could read more files than
         * required, since tli_wslist in theory could contain redundant
         * summaries. For instance, if we have a summary from 0/10000000 to
         * 0/20000000 and also one from 0/00000000 to 0/30000000, then the
         * latter subsumes the former and the former could be ignored.
         *
         * We ignore this possibility because the WAL summarizer only tries to
         * generate summaries that do not overlap. If somehow they exist,
         * we'll do a bit of extra work but the results should still be
         * correct.
         */
        required_wslist = list_concat(required_wslist, tli_wslist);

        /*
         * Timelines earlier than the one in which the prior backup began are
         * not relevant.
         */
        if (*tle).tli == earliest_wal_range_tli {
            break;
        }
    });

    /*
     * Merge summaries in ascending start LSN order so that applying a limit
     * block does not discard block references from later summaries.
     */
    list_sort(required_wslist, Some(compare_wal_summary_start_lsn));

    /*
     * Read all of the required block reference table files and merge all of
     * the data into a single in-memory block reference table.
     *
     * See the comments for struct IncrementalBackupInfo for some thoughts on
     * memory usage.
     */
    (*ib).brtab = CreateEmptyBlockRefTable();
    foreach!(lc, required_wslist, {
        let ws: *mut WalSummaryFile = (*lfirst(lc)).cast::<WalSummaryFile>();
        /* uninitialized in the C */
        let mut wsio: WalSummaryIO = core::mem::zeroed();
        let reader: *mut BlockRefTableReader;
        /* uninitialized in the C; filled in by the reader */
        let mut rlocator: RelFileLocator = core::mem::zeroed();
        let mut forknum: ForkNumber = 0;
        let mut limit_block: BlockNumber = 0;
        /* uninitialized in the C */
        let mut blocks: [BlockNumber; BLOCKS_PER_READ as usize] = [0; BLOCKS_PER_READ as usize];

        wsio.file = OpenWalSummaryFile(ws, false);
        wsio.filepos = 0;
        ereport!(
            DEBUG1,
            errmsg_internal!("reading WAL summary file \"%s\"", FilePathName(wsio.file))
        );
        reader = CreateBlockRefTableReader(
            Some(ReadWalSummary),
            (&raw mut wsio).cast::<c_void>(),
            FilePathName(wsio.file),
            Some(ReportWalSummaryError),
            null_mut(),
        );
        while BlockRefTableReaderNextRelation(
            reader,
            &raw mut rlocator,
            &raw mut forknum,
            &raw mut limit_block,
        ) {
            BlockRefTableSetLimitBlock((*ib).brtab, &raw const rlocator, forknum, limit_block);

            loop {
                let nblocks: c_uint;

                nblocks =
                    BlockRefTableReaderGetBlocks(reader, blocks.as_mut_ptr(), BLOCKS_PER_READ);
                if nblocks == 0 {
                    break;
                }

                let mut i: c_uint = 0;
                while i < nblocks {
                    BlockRefTableMarkBlockModified(
                        (*ib).brtab,
                        &raw const rlocator,
                        forknum,
                        *blocks.as_ptr().add(i as usize),
                    );
                    i += 1;
                }
            }
        }
        DestroyBlockRefTableReader(reader);
        FileClose(wsio.file);
    });

    /* Switch back to previous memory context. */
    MemoryContextSwitchTo(oldcontext);
}

/*
 * Get the pathname that should be used when a file is sent incrementally.
 *
 * The result is a palloc'd string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetIncrementalFilePath(
    dboid: Oid,
    spcoid: Oid,
    relfilenumber: RelFileNumber,
    forknum: ForkNumber,
    segno: c_uint,
) -> *mut c_char {
    let mut path: RelPathStr;
    let lastslash: *mut c_char;
    let ipath: *mut c_char;

    path = GetRelationPath(dboid, spcoid, relfilenumber, INVALID_PROC_NUMBER, forknum);

    lastslash = strrchr(path.str_.as_mut_ptr(), b'/' as c_int);
    Assert!(!lastslash.is_null());
    *lastslash = 0;

    if segno > 0 {
        ipath = psprintf!(
            "%s/INCREMENTAL.%s.%u",
            path.str_.as_ptr(),
            lastslash.add(1),
            segno
        );
    } else {
        ipath = psprintf!("%s/INCREMENTAL.%s", path.str_.as_ptr(), lastslash.add(1));
    }

    ipath
}

/*
 * How should we back up a particular file as part of an incremental backup?
 *
 * If the return value is BACK_UP_FILE_FULLY, caller should back up the whole
 * file just as if this were not an incremental backup.  The contents of the
 * relative_block_numbers array are unspecified in this case.
 *
 * If the return value is BACK_UP_FILE_INCREMENTALLY, caller should include
 * an incremental file in the backup instead of the entire file. On return,
 * *num_blocks_required will be set to the number of blocks that need to be
 * sent, and the actual block numbers will have been stored in
 * relative_block_numbers, which should be an array of at least RELSEG_SIZE.
 * In addition, *truncation_block_length will be set to the value that should
 * be included in the incremental file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetFileBackupMethod(
    ib: *mut pg_sys::IncrementalBackupInfo,
    path: *const c_char,
    dboid: Oid,
    spcoid: Oid,
    relfilenumber: RelFileNumber,
    forknum: ForkNumber,
    segno: c_uint,
    size: usize,
    num_blocks_required: *mut c_uint,
    relative_block_numbers: *mut BlockNumber,
    truncation_block_length: *mut c_uint,
) -> FileBackupMethod {
    pg_func!(GetFileBackupMethod);
    let ib: *mut IncrementalBackupInfo = ib.cast::<IncrementalBackupInfo>();
    let mut limit_block: BlockNumber = 0;
    let start_blkno: BlockNumber;
    let stop_blkno: BlockNumber;
    /* uninitialized in the C */
    let mut rlocator: RelFileLocator = core::mem::zeroed();
    let brtentry: *mut BlockRefTableEntry;
    let mut i: c_uint;
    let nblocks: c_uint;

    /* Should only be called after PrepareForIncrementalBackup. */
    Assert!((*ib).buf.data.is_null());

    /*
     * dboid could be InvalidOid if shared rel, but spcoid and relfilenumber
     * should have legal values.
     */
    Assert!(OidIsValid(spcoid));
    Assert!(RelFileNumberIsValid(relfilenumber));

    /*
     * If the file size is too large or not a multiple of BLCKSZ, then
     * something weird is happening, so give up and send the whole file.
     */
    /* if ((size % BLCKSZ) != 0 || size / BLCKSZ > RELSEG_SIZE); BLCKSZ is not 0 */
    if !size.is_multiple_of(BLCKSZ as usize) || size / BLCKSZ as usize > RELSEG_SIZE as usize {
        return BACK_UP_FILE_FULLY;
    }

    /*
     * The free-space map fork is not properly WAL-logged, so we need to
     * backup the entire file every time.
     */
    if forknum == FSM_FORKNUM {
        return BACK_UP_FILE_FULLY;
    }

    /*
     * If this file was not part of the prior backup, back it up fully.
     *
     * If this file was created after the prior backup and before the start of
     * the current backup, then the WAL summary information will tell us to
     * back up the whole file. However, if this file was created after the
     * start of the current backup, then the WAL summary won't know anything
     * about it. Without this logic, we would erroneously conclude that it was
     * OK to send it incrementally.
     *
     * Note that the file could have existed at the time of the prior backup,
     * gotten deleted, and then a new file with the same name could have been
     * created.  In that case, this logic won't prevent the file from being
     * backed up incrementally. But, if the deletion happened before the start
     * of the current backup, the limit block will be 0, inducing a full
     * backup. If the deletion happened after the start of the current backup,
     * reconstruction will erroneously combine blocks from the current
     * lifespan of the file with blocks from the previous lifespan -- but in
     * this type of case, WAL replay to reach backup consistency should remove
     * and recreate the file anyway, so the initial bogus contents should not
     * matter.
     */
    if backup_file_lookup((*ib).manifest_files, path).is_null() {
        let ipath: *mut c_char;

        ipath = GetIncrementalFilePath(dboid, spcoid, relfilenumber, forknum, segno);
        if backup_file_lookup((*ib).manifest_files, ipath).is_null() {
            pfree(ipath.cast::<c_void>());
            return BACK_UP_FILE_FULLY;
        }
        pfree(ipath.cast::<c_void>());
    }

    /*
     * Look up the special block reference table entry for the database as a
     * whole.
     */
    rlocator.spcOid = spcoid;
    rlocator.dbOid = dboid;
    rlocator.relNumber = 0;
    if !BlockRefTableGetEntry(
        (*ib).brtab,
        &raw const rlocator,
        MAIN_FORKNUM,
        &raw mut limit_block,
    )
    .is_null()
    {
        /*
         * According to the WAL summary, this database OID/tablespace OID
         * pairing has been created since the previous backup. So, everything
         * in it must be backed up fully.
         */
        return BACK_UP_FILE_FULLY;
    }

    /* Look up the block reference table entry for this relfilenode. */
    rlocator.relNumber = relfilenumber;
    brtentry = BlockRefTableGetEntry(
        (*ib).brtab,
        &raw const rlocator,
        forknum,
        &raw mut limit_block,
    );

    /*
     * If there is no entry, then there have been no WAL-logged changes to the
     * relation since the predecessor backup was taken, so we can back it up
     * incrementally and need not include any modified blocks.
     *
     * However, if the file is zero-length, we should do a full backup,
     * because an incremental file is always more than zero length, and it's
     * silly to take an incremental backup when a full backup would be
     * smaller.
     */
    if brtentry.is_null() {
        if size == 0 {
            return BACK_UP_FILE_FULLY;
        }
        *num_blocks_required = 0;
        /* size_t converted to unsigned */
        *truncation_block_length = (size / BLCKSZ as usize) as c_uint;
        return BACK_UP_FILE_INCREMENTALLY;
    }

    /*
     * If the limit_block is less than or equal to the point where this
     * segment starts, send the whole file.
     */
    /* unsigned * int, computed in unsigned */
    if limit_block <= segno.wrapping_mul(RELSEG_SIZE as c_uint) {
        return BACK_UP_FILE_FULLY;
    }

    /*
     * Get relevant entries from the block reference table entry.
     *
     * We shouldn't overflow computing the start or stop block numbers, but if
     * it manages to happen somehow, detect it and throw an error.
     */
    start_blkno = segno.wrapping_mul(RELSEG_SIZE as c_uint);
    /* BlockNumber + size_t, computed in size_t, converted to BlockNumber */
    stop_blkno = (start_blkno as usize).wrapping_add(size / BLCKSZ as usize) as BlockNumber;
    if start_blkno / RELSEG_SIZE as c_uint != segno || stop_blkno < start_blkno {
        ereport!(
            ERROR,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg_internal!(
                "overflow computing block number bounds for segment %u with size %zu",
                segno,
                size
            )
        );
    }

    /*
     * This will write *absolute* block numbers into the output array, but
     * we'll transpose them below.
     */
    nblocks = BlockRefTableEntryGetBlocks(
        brtentry,
        start_blkno,
        stop_blkno,
        relative_block_numbers,
        RELSEG_SIZE,
    ) as c_uint;
    Assert!(nblocks <= RELSEG_SIZE as c_uint);

    /*
     * If we're going to have to send nearly all of the blocks, then just send
     * the whole file, because that won't require much extra storage or
     * transfer and will speed up and simplify backup restoration. It's not
     * clear what threshold is most appropriate here and perhaps it ought to
     * be configurable, but for now we're just going to say that if we'd need
     * to send 90% of the blocks anyway, give up and send the whole file.
     *
     * NB: If you change the threshold here, at least make sure to back up the
     * file fully when every single block must be sent, because there's
     * nothing good about sending an incremental file in that case.
     */
    /* unsigned * int, computed in unsigned, then compared as double */
    if nblocks.wrapping_mul(BLCKSZ as c_uint) as f64 > size as f64 * 0.9 {
        return BACK_UP_FILE_FULLY;
    }

    /*
     * Looks like we can send an incremental file, so sort the block numbers
     * and then transpose them from absolute block numbers to relative block
     * numbers if necessary.
     *
     * NB: If the block reference table was using the bitmap representation
     * for a given chunk, the block numbers in that chunk will already be
     * sorted, but when the array-of-offsets representation is used, we can
     * receive block numbers here out of order.
     */
    qsort(
        relative_block_numbers,
        nblocks as usize,
        size_of::<BlockNumber>(),
        compare_block_numbers,
    );
    if start_blkno != 0 {
        i = 0;
        while i < nblocks {
            *relative_block_numbers.add(i as usize) =
                (*relative_block_numbers.add(i as usize)).wrapping_sub(start_blkno);
            i += 1;
        }
    }
    *num_blocks_required = nblocks;

    /*
     * The truncation block length is the minimum length of the reconstructed
     * file. Any block numbers below this threshold that are not present in
     * the backup need to be fetched from the prior backup. At or above this
     * threshold, blocks should only be included in the result if they are
     * present in the backup. (This may require inserting zero blocks if the
     * blocks included in the backup are non-consecutive.)
     */
    /* size_t converted to unsigned */
    *truncation_block_length = (size / BLCKSZ as usize) as c_uint;
    if BlockNumberIsValid(limit_block) {
        /* BlockNumber - unsigned * int, computed in unsigned */
        let relative_limit: c_uint =
            limit_block.wrapping_sub(segno.wrapping_mul(RELSEG_SIZE as c_uint));

        /*
         * We can't set a truncation_block_length in excess of the limit block
         * number (relativized to the current segment). To do so would be to
         * treat blocks from older backups as valid current contents even if
         * they were subsequently truncated away.
         */
        if *truncation_block_length < relative_limit {
            *truncation_block_length = relative_limit;
        }

        /*
         * We also can't set a truncation_block_length in excess of the
         * segment size, since the reconstructed file can't be larger than
         * that.
         */
        if *truncation_block_length > RELSEG_SIZE as c_uint {
            *truncation_block_length = RELSEG_SIZE as c_uint;
        }
    }

    /* Send it incrementally. */
    BACK_UP_FILE_INCREMENTALLY
}

/*
 * Compute the size for a header of an incremental file containing a given
 * number of blocks. The header is rounded to a multiple of BLCKSZ, but
 * only if the file will store some block data.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetIncrementalHeaderSize(num_blocks_required: c_uint) -> usize {
    let mut result: usize;

    /* Make sure we're not going to overflow. */
    Assert!(num_blocks_required <= RELSEG_SIZE as c_uint);

    /*
     * Three four byte quantities (magic number, truncation block length,
     * block count) followed by block numbers.
     */
    /* size_t arithmetic: the unsigned count is converted to size_t */
    result = (3 * size_of::<uint32>())
        .wrapping_add(size_of::<BlockNumber>().wrapping_mul(num_blocks_required as usize));

    /*
     * Round the header size to a multiple of BLCKSZ - when not a multiple of
     * BLCKSZ, add the missing fraction of a block. But do this only if the
     * file will store data for some blocks, otherwise keep it small.
     */
    /* (result % BLCKSZ != 0); BLCKSZ is not 0 */
    if (num_blocks_required > 0) && !result.is_multiple_of(BLCKSZ as usize) {
        result = result.wrapping_add(BLCKSZ as usize - (result % BLCKSZ as usize));
    }

    result
}

/*
 * Compute the size for an incremental file containing a given number of blocks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetIncrementalFileSize(num_blocks_required: c_uint) -> usize {
    let mut result: usize;

    /* Make sure we're not going to overflow. */
    Assert!(num_blocks_required <= RELSEG_SIZE as c_uint);

    /*
     * Header with three four byte quantities (magic number, truncation block
     * length, block count) followed by block numbers, rounded to a multiple
     * of BLCKSZ (for files with block data), followed by block contents.
     */
    result = GetIncrementalHeaderSize(num_blocks_required);
    /* BLCKSZ * num_blocks_required is int * unsigned, computed in unsigned */
    result = result.wrapping_add((BLCKSZ as c_uint).wrapping_mul(num_blocks_required) as usize);

    result
}

/*
 * Helper function for filemap hash table.
 */
unsafe fn hash_string_pointer(s: *const c_char) -> uint32 {
    let ss: *const c_uchar = s as *const c_uchar;

    hash_bytes(ss, strlen(s) as c_int)
}

/*
 * This callback to validate the manifest version for incremental backup.
 */
unsafe extern "C" fn manifest_process_version(
    context: *mut JsonManifestParseContext,
    manifest_version: c_int,
) {
    /* Incremental backups don't work with manifest version 1 */
    if manifest_version == 1 {
        (*context).error_cb.unwrap_unchecked()(
            context,
            c"backup manifest version 1 does not support incremental backup".as_ptr(),
        );
    }
}

/*
 * This callback to validate the manifest system identifier against the current
 * database server.
 */
unsafe extern "C" fn manifest_process_system_identifier(
    context: *mut JsonManifestParseContext,
    manifest_system_identifier: uint64,
) {
    let system_identifier: uint64;

    /* Get system identifier of current system */
    system_identifier = GetSystemIdentifier();

    if manifest_system_identifier != system_identifier {
        /* "%" PRIu64 is "%llu" here, with uint64 arguments */
        (*context).error_cb.unwrap_unchecked()(
            context,
            c"system identifier in backup manifest is %llu, but database system identifier is %llu"
                .as_ptr(),
            manifest_system_identifier as c_ulonglong,
            system_identifier as c_ulonglong,
        );
    }
}

/*
 * This callback is invoked for each file mentioned in the backup manifest.
 *
 * We store the path to each file and the size of each file for sanity-checking
 * purposes. For further details, see comments for IncrementalBackupInfo.
 */
unsafe extern "C" fn manifest_process_file(
    context: *mut JsonManifestParseContext,
    pathname: *const c_char,
    size: uint64,
    _checksum_type: pg_checksum_type,
    _checksum_length: c_int,
    _checksum_payload: *mut uint8,
) {
    let ib: *mut IncrementalBackupInfo = (*context).private_data.cast::<IncrementalBackupInfo>();
    let entry: *mut backup_file_entry;
    let mut found: bool = false;

    entry = backup_file_insert((*ib).manifest_files, pathname, &raw mut found);
    if !found {
        (*entry).path = MemoryContextStrdup((*(*ib).manifest_files).ctx, pathname);
        (*entry).size = size;
    }
}

/*
 * This callback is invoked for each WAL range mentioned in the backup
 * manifest.
 *
 * We're just interested in learning the oldest LSN and the corresponding TLI
 * that appear in any WAL range.
 */
unsafe extern "C" fn manifest_process_wal_range(
    context: *mut JsonManifestParseContext,
    tli: TimeLineID,
    start_lsn: XLogRecPtr,
    end_lsn: XLogRecPtr,
) {
    let ib: *mut IncrementalBackupInfo = (*context).private_data.cast::<IncrementalBackupInfo>();
    let range: *mut backup_wal_range = palloc_object::<backup_wal_range>();

    (*range).tli = tli;
    (*range).start_lsn = start_lsn;
    (*range).end_lsn = end_lsn;
    (*ib).manifest_wal_ranges = lappend((*ib).manifest_wal_ranges, range.cast::<c_void>());
}

/*
 * This callback is invoked if an error occurs while parsing the backup
 * manifest.
 *
 * (pg_noreturn in the C.)  The C starts the list with va_start(ap, fmt) on
 * each pass of the loop.  Rust starts it once, at entry (`args`), and the
 * list is kept unread in a ManuallyDrop (a VaList has a destructor, and an
 * error leaves this frame by longjmp; RULES.md section 7); each pass hands
 * appendStringInfoVA a va_copy of it (`clone()`), which starts at the same
 * first argument and which the callee consumes, as the C's va_start ...
 * va_end around each call gives it a fresh `ap`.
 */
unsafe extern "C" fn manifest_report_error(
    _context: *mut JsonManifestParseContext,
    fmt: *const c_char,
    args: ...
) {
    pg_func!(manifest_report_error);
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    /* uninitialized in the C */
    let mut errbuf: StringInfoData = core::mem::zeroed();

    initStringInfo(&raw mut errbuf);

    loop {
        /* va_list ap: a copy of args, made at each va_start below */
        let needed: c_int;

        /* va_start(ap, fmt); needed = appendStringInfoVA(&errbuf, fmt, ap); va_end(ap); */
        needed = appendStringInfoVA(&raw mut errbuf, fmt, (*args).clone());
        if needed == 0 {
            break;
        }
        enlargeStringInfo(&raw mut errbuf, needed);
    }

    ereport!(ERROR, errmsg_internal!("%s", errbuf.data));
}

/*
 * List comparator for WAL summary files, ordered by ascending start LSN.
 */
unsafe extern "C" fn compare_wal_summary_start_lsn(
    a: *const ListCell,
    b: *const ListCell,
) -> c_int {
    let ws1: *mut WalSummaryFile = (*lfirst(a)).cast::<WalSummaryFile>();
    let ws2: *mut WalSummaryFile = (*lfirst(b)).cast::<WalSummaryFile>();

    pg_cmp_u64((*ws1).start_lsn, (*ws2).start_lsn)
}

/*
 * Quicksort comparator for block numbers.
 */
unsafe extern "C" fn compare_block_numbers(a: *const c_void, b: *const c_void) -> c_int {
    let aa: BlockNumber = *(a as *const BlockNumber);
    let bb: BlockNumber = *(b as *const BlockNumber);

    pg_cmp_u32(aa, bb)
}

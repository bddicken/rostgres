/*-------------------------------------------------------------------------
 *
 * sharedtuplestore.rs
 *	  Simple mechanism for sharing tuples between backends.
 *
 * This module contains a shared temporary tuple storage mechanism providing
 * a parallel-aware subset of the features of tuplestore.c.  Multiple backends
 * can write to a SharedTuplestore, and then multiple backends can later scan
 * the stored tuples.  Currently, the only scan type supported is a parallel
 * scan where each backend reads an arbitrary subset of the tuples that were
 * written.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/sort/sharedtuplestore.rs
 *
 * Ported from sharedtuplestore.c.
 *
 * utils/sharedtuplestore.h declares struct SharedTuplestore and struct
 * SharedTuplestoreAccessor without defining them, so pg_sys has them as
 * opaque types, and those are the types in the signatures of the exported
 * functions.  The definitions below are private to this file, as they are in
 * the C; each exported function converts its pointer once, on entry or at
 * the return.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset, strcpy, strlen};
use pg_sys::*;

pg_check_decl!(sts_estimate(_));
pg_check_decl!(sts_initialize(_, _, _, _, _, _, _));
pg_check_decl!(sts_attach(_, _, _));
pg_check_decl!(sts_end_write(_));
pg_check_decl!(sts_reinitialize(_));
pg_check_decl!(sts_begin_parallel_scan(_));
pg_check_decl!(sts_end_parallel_scan(_));
pg_check_decl!(sts_puttuple(_, _, _));
pg_check_decl!(sts_parallel_scan_next(_, _));

/*
 * The size of chunks, in pages.  This is somewhat arbitrarily set to match
 * the size of HASH_CHUNK, so that Parallel Hash obtains new chunks of tuples
 * at approximately the same rate as it allocates new chunks of memory to
 * insert them into.
 */
const STS_CHUNK_PAGES: c_int = 4;
const STS_CHUNK_HEADER_SIZE: usize = offset_of!(SharedTuplestoreChunk, data);
const STS_CHUNK_DATA_SIZE: usize = (STS_CHUNK_PAGES * BLCKSZ) as usize - STS_CHUNK_HEADER_SIZE;

/* Chunk written to disk. */
#[repr(C)]
struct SharedTuplestoreChunk {
    ntuples: c_int,  /* Number of tuples in this chunk. */
    overflow: c_int, /* If overflow, how many including this one? */
    data: [c_char; 0],
}

/* Per-participant shared state. */
#[repr(C)]
struct SharedTuplestoreParticipant {
    lock: LWLock,
    read_page: BlockNumber, /* Page number for next read. */
    npages: BlockNumber,    /* Number of pages written. */
    writing: bool,          /* Used only for assertions. */
}

/* The control object that lives in shared memory. */
#[repr(C)]
struct SharedTuplestore {
    nparticipants: c_int,  /* Number of participants that can write. */
    flags: c_int,          /* Flag bits from SHARED_TUPLESTORE_XXX */
    meta_data_size: usize, /* Size of per-tuple header. */
    name: [c_char; NAMEDATALEN as usize], /* A name for this tuplestore. */

    /* Followed by per-participant shared state. */
    participants: [SharedTuplestoreParticipant; 0],
}

/* Per-participant state that lives in backend-local memory. */
#[repr(C)]
struct SharedTuplestoreAccessor {
    participant: c_int,          /* My participant number. */
    sts: *mut SharedTuplestore,  /* The shared state. */
    fileset: *mut SharedFileSet, /* The SharedFileSet holding files. */
    context: MemoryContext,      /* Memory context for buffers. */

    /* State for reading. */
    read_participant: c_int,       /* The current participant to read from. */
    read_file: *mut BufFile,       /* The current file to read from. */
    read_ntuples_available: c_int, /* The number of tuples in chunk. */
    read_ntuples: c_int,           /* How many tuples have we read from chunk? */
    read_bytes: usize,             /* How many bytes have we read from chunk? */
    read_buffer: *mut c_char,      /* A buffer for loading tuples. */
    read_buffer_size: usize,
    read_next_page: BlockNumber, /* Lowest block we'll consider reading. */

    /* State for writing. */
    write_chunk: *mut SharedTuplestoreChunk, /* Buffer for writing. */
    write_file: *mut BufFile,                /* The current file to write to. */
    write_pointer: *mut c_char,              /* Current write pointer within chunk. */
    write_end: *mut c_char,                  /* One past the end of the current chunk. */
}

/*
 * Not in the C: &sts->participants[i], an element of the flexible array
 * member.  The C subscripts it with an int.
 */
#[inline(always)]
unsafe fn participant_at(sts: *mut SharedTuplestore, i: c_int) -> *mut SharedTuplestoreParticipant {
    (&raw mut (*sts).participants)
        .cast::<SharedTuplestoreParticipant>()
        .offset(i as isize)
}

/*
 * Return the amount of shared memory required to hold SharedTuplestore for a
 * given number of participants.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sts_estimate(participants: c_int) -> usize {
    offset_of!(SharedTuplestore, participants)
        .wrapping_add(size_of::<SharedTuplestoreParticipant>().wrapping_mul(participants as usize))
}

/*
 * Initialize a SharedTuplestore in existing shared memory.  There must be
 * space for sts_estimate(participants) bytes.  If flags includes the value
 * SHARED_TUPLESTORE_SINGLE_PASS, the files may in future be removed more
 * eagerly (but this isn't yet implemented).
 *
 * Tuples that are stored may optionally carry a piece of fixed sized
 * meta-data which will be retrieved along with the tuple.  This is useful for
 * the hash values used in multi-batch hash joins, but could have other
 * applications.
 *
 * The caller must supply a SharedFileSet, which is essentially a directory
 * that will be cleaned up automatically, and a name which must be unique
 * across all SharedTuplestores created in the same SharedFileSet.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sts_initialize(
    sts: *mut pg_sys::SharedTuplestore,
    participants: c_int,
    my_participant_number: c_int,
    meta_data_size: usize,
    flags: c_int,
    fileset: *mut SharedFileSet,
    name: *const c_char,
) -> *mut pg_sys::SharedTuplestoreAccessor {
    pg_func!(sts_initialize);
    let sts: *mut SharedTuplestore = sts.cast();
    let accessor: *mut SharedTuplestoreAccessor;
    let mut i: c_int;

    Assert!(my_participant_number < participants);

    (*sts).nparticipants = participants;
    (*sts).meta_data_size = meta_data_size;
    (*sts).flags = flags;

    if strlen(name) > size_of::<[c_char; NAMEDATALEN as usize]>() - 1 {
        elog!(ERROR, "SharedTuplestore name too long");
    }
    strcpy((&raw mut (*sts).name).cast::<c_char>(), name);

    /*
     * Limit meta-data so it + tuple size always fits into a single chunk.
     * sts_puttuple() and sts_read_tuple() could be made to support scenarios
     * where that's not the case, but it's not currently required. If so,
     * meta-data size probably should be made variable, too.
     */
    if meta_data_size.wrapping_add(size_of::<uint32>()) >= STS_CHUNK_DATA_SIZE {
        elog!(ERROR, "meta-data too long");
    }

    i = 0;
    while i < participants {
        LWLockInitialize(
            &raw mut (*participant_at(sts, i)).lock,
            LWTRANCHE_SHARED_TUPLESTORE as c_int,
        );
        (*participant_at(sts, i)).read_page = 0;
        (*participant_at(sts, i)).npages = 0;
        (*participant_at(sts, i)).writing = false;
        i += 1;
    }

    accessor = palloc0_object::<SharedTuplestoreAccessor>();
    (*accessor).participant = my_participant_number;
    (*accessor).sts = sts;
    (*accessor).fileset = fileset;
    (*accessor).context = CurrentMemoryContext;

    accessor.cast()
}

/*
 * Attach to a SharedTuplestore that has been initialized by another backend,
 * so that this backend can read and write tuples.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sts_attach(
    sts: *mut pg_sys::SharedTuplestore,
    my_participant_number: c_int,
    fileset: *mut SharedFileSet,
) -> *mut pg_sys::SharedTuplestoreAccessor {
    let sts: *mut SharedTuplestore = sts.cast();
    let accessor: *mut SharedTuplestoreAccessor;

    Assert!(my_participant_number < (*sts).nparticipants);

    accessor = palloc0_object::<SharedTuplestoreAccessor>();
    (*accessor).participant = my_participant_number;
    (*accessor).sts = sts;
    (*accessor).fileset = fileset;
    (*accessor).context = CurrentMemoryContext;

    accessor.cast()
}

unsafe fn sts_flush_chunk(accessor: *mut SharedTuplestoreAccessor) {
    let size: usize;

    size = (STS_CHUNK_PAGES * BLCKSZ) as usize;
    BufFileWrite(
        (*accessor).write_file,
        (*accessor).write_chunk as *const c_void,
        size,
    );
    memset((*accessor).write_chunk as *mut c_void, 0, size);
    (*accessor).write_pointer = (&raw mut (*(*accessor).write_chunk).data).cast::<c_char>();
    (*participant_at((*accessor).sts, (*accessor).participant)).npages =
        (*participant_at((*accessor).sts, (*accessor).participant))
            .npages
            .wrapping_add(STS_CHUNK_PAGES as BlockNumber);
}

/*
 * Finish writing tuples.  This must be called by all backends that have
 * written data before any backend begins reading it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sts_end_write(accessor: *mut pg_sys::SharedTuplestoreAccessor) {
    let accessor: *mut SharedTuplestoreAccessor = accessor.cast();

    if !(*accessor).write_file.is_null() {
        sts_flush_chunk(accessor);
        BufFileClose((*accessor).write_file);
        pfree((*accessor).write_chunk as *mut c_void);
        (*accessor).write_chunk = null_mut();
        (*accessor).write_file = null_mut();
        (*participant_at((*accessor).sts, (*accessor).participant)).writing = false;
    }
}

/*
 * Prepare to rescan.  Only one participant must call this.  After it returns,
 * all participants may call sts_begin_parallel_scan() and then loop over
 * sts_parallel_scan_next().  This function must not be called concurrently
 * with a scan, and synchronization to avoid that is the caller's
 * responsibility.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sts_reinitialize(accessor: *mut pg_sys::SharedTuplestoreAccessor) {
    let accessor: *mut SharedTuplestoreAccessor = accessor.cast();
    let mut i: c_int;

    /*
     * Reset the shared read head for all participants' files.  Also set the
     * initial chunk size to the minimum (any increases from that size will be
     * recorded in chunk_expansion_log).
     */
    i = 0;
    while i < (*(*accessor).sts).nparticipants {
        (*participant_at((*accessor).sts, i)).read_page = 0;
        i += 1;
    }
}

/*
 * Begin scanning the contents in parallel.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sts_begin_parallel_scan(accessor: *mut pg_sys::SharedTuplestoreAccessor) {
    let accessor: *mut SharedTuplestoreAccessor = accessor.cast();
    let mut i: c_int; /* PG_USED_FOR_ASSERTS_ONLY */

    /* End any existing scan that was in progress. */
    sts_end_parallel_scan(accessor.cast());

    /*
     * Any backend that might have written into this shared tuplestore must
     * have called sts_end_write(), so that all buffers are flushed and the
     * files have stopped growing.
     */
    i = 0;
    while i < (*(*accessor).sts).nparticipants {
        Assert!(!(*participant_at((*accessor).sts, i)).writing);
        i += 1;
    }

    /*
     * We will start out reading the file that THIS backend wrote.  There may
     * be some caching locality advantage to that.
     */
    (*accessor).read_participant = (*accessor).participant;
    (*accessor).read_file = null_mut();
    (*accessor).read_next_page = 0;
}

/*
 * Finish a parallel scan, freeing associated backend-local resources.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sts_end_parallel_scan(accessor: *mut pg_sys::SharedTuplestoreAccessor) {
    let accessor: *mut SharedTuplestoreAccessor = accessor.cast();

    /*
     * Here we could delete all files if SHARED_TUPLESTORE_SINGLE_PASS, but
     * we'd probably need a reference count of current parallel scanners so we
     * could safely do it only when the reference count reaches zero.
     */
    if !(*accessor).read_file.is_null() {
        BufFileClose((*accessor).read_file);
        (*accessor).read_file = null_mut();
    }
}

/*
 * Write a tuple.  If a meta-data size was provided to sts_initialize, then a
 * pointer to meta data of that size must be provided.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sts_puttuple(
    accessor: *mut pg_sys::SharedTuplestoreAccessor,
    meta_data: *mut c_void,
    tuple: MinimalTuple,
) {
    let accessor: *mut SharedTuplestoreAccessor = accessor.cast();
    let mut size: usize;

    /* Do we have our own file yet? */
    if (*accessor).write_file.is_null() {
        let participant: *mut SharedTuplestoreParticipant;
        let mut name: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
        let oldcxt: MemoryContext;

        /* Create one.  Only this backend will write into it. */
        sts_filename(name.as_mut_ptr(), accessor, (*accessor).participant);

        oldcxt = MemoryContextSwitchTo((*accessor).context);
        (*accessor).write_file =
            BufFileCreateFileSet(&raw mut (*(*accessor).fileset).fs, name.as_ptr());
        MemoryContextSwitchTo(oldcxt);

        /* Set up the shared state for this backend's file. */
        participant = participant_at((*accessor).sts, (*accessor).participant);
        (*participant).writing = true; /* for assertions only */
    }

    /* Do we have space? */
    size = (*(*accessor).sts)
        .meta_data_size
        .wrapping_add((*tuple).t_len as usize);
    if (*accessor).write_pointer.is_null()
        || (*accessor).write_pointer.wrapping_add(size) > (*accessor).write_end
    {
        if (*accessor).write_chunk.is_null() {
            /* First time through.  Allocate chunk. */
            (*accessor).write_chunk =
                MemoryContextAllocZero((*accessor).context, (STS_CHUNK_PAGES * BLCKSZ) as Size)
                    as *mut SharedTuplestoreChunk;
            (*(*accessor).write_chunk).ntuples = 0;
            (*accessor).write_pointer = (&raw mut (*(*accessor).write_chunk).data).cast::<c_char>();
            (*accessor).write_end =
                ((*accessor).write_chunk as *mut c_char).add((STS_CHUNK_PAGES * BLCKSZ) as usize);
        } else {
            /* See if flushing helps. */
            sts_flush_chunk(accessor);
        }

        /* It may still not be enough in the case of a gigantic tuple. */
        if (*accessor).write_pointer.wrapping_add(size) > (*accessor).write_end {
            let mut written: usize;

            /*
             * We'll write the beginning of the oversized tuple, and then
             * write the rest in some number of 'overflow' chunks.
             *
             * sts_initialize() verifies that the size of the tuple +
             * meta-data always fits into a chunk. Because the chunk has been
             * flushed above, we can be sure to have all of a chunk's usable
             * space available.
             */
            Assert!(
                (*accessor)
                    .write_pointer
                    .wrapping_add((*(*accessor).sts).meta_data_size)
                    .wrapping_add(size_of::<uint32>())
                    < (*accessor).write_end
            );

            /* Write the meta-data as one chunk. */
            if (*(*accessor).sts).meta_data_size > 0 {
                memcpy(
                    (*accessor).write_pointer as *mut c_void,
                    meta_data,
                    (*(*accessor).sts).meta_data_size,
                );
            }

            /*
             * Write as much of the tuple as we can fit. This includes the
             * tuple's size at the start.
             */
            written = ((*accessor).write_end.offset_from((*accessor).write_pointer) as usize)
                .wrapping_sub((*(*accessor).sts).meta_data_size);
            memcpy(
                (*accessor)
                    .write_pointer
                    .add((*(*accessor).sts).meta_data_size) as *mut c_void,
                tuple as *const c_void,
                written,
            );
            (*(*accessor).write_chunk).ntuples += 1;
            size = size.wrapping_sub((*(*accessor).sts).meta_data_size);
            size = size.wrapping_sub(written);
            /* Now write as many overflow chunks as we need for the rest. */
            while size > 0 {
                let written_this_chunk: usize;

                sts_flush_chunk(accessor);

                /*
                 * How many overflow chunks to go?  This will allow readers to
                 * skip all of them at once instead of reading each one.
                 */
                (*(*accessor).write_chunk).overflow =
                    (size.wrapping_add(STS_CHUNK_DATA_SIZE).wrapping_sub(1) / STS_CHUNK_DATA_SIZE)
                        as c_int;
                written_this_chunk = {
                    /* Min(ptrdiff_t, size_t): both converted to size_t */
                    let room: usize =
                        (*accessor).write_end.offset_from((*accessor).write_pointer) as usize;
                    if room < size { room } else { size }
                };
                memcpy(
                    (*accessor).write_pointer as *mut c_void,
                    (tuple as *const c_char).add(written) as *const c_void,
                    written_this_chunk,
                );
                (*accessor).write_pointer = (*accessor).write_pointer.add(written_this_chunk);
                size = size.wrapping_sub(written_this_chunk);
                written = written.wrapping_add(written_this_chunk);
            }
            return;
        }
    }

    /* Copy meta-data and tuple into buffer. */
    if (*(*accessor).sts).meta_data_size > 0 {
        memcpy(
            (*accessor).write_pointer as *mut c_void,
            meta_data,
            (*(*accessor).sts).meta_data_size,
        );
    }
    memcpy(
        (*accessor)
            .write_pointer
            .add((*(*accessor).sts).meta_data_size) as *mut c_void,
        tuple as *const c_void,
        (*tuple).t_len as usize,
    );
    (*accessor).write_pointer = (*accessor).write_pointer.add(size);
    (*(*accessor).write_chunk).ntuples += 1;
}

unsafe fn sts_read_tuple(
    accessor: *mut SharedTuplestoreAccessor,
    meta_data: *mut c_void,
) -> MinimalTuple {
    pg_func!(sts_read_tuple);
    let tuple: MinimalTuple;
    let mut size: uint32 = 0;
    let mut remaining_size: usize;
    let mut this_chunk_size: usize;
    let mut destination: *mut c_char;

    /*
     * We'll keep track of bytes read from this chunk so that we can detect an
     * overflowing tuple and switch to reading overflow pages.
     */
    if (*(*accessor).sts).meta_data_size > 0 {
        BufFileReadExact(
            (*accessor).read_file,
            meta_data,
            (*(*accessor).sts).meta_data_size,
        );
        (*accessor).read_bytes = (*accessor)
            .read_bytes
            .wrapping_add((*(*accessor).sts).meta_data_size);
    }
    BufFileReadExact(
        (*accessor).read_file,
        (&raw mut size) as *mut c_void,
        size_of::<uint32>(),
    );
    (*accessor).read_bytes = (*accessor).read_bytes.wrapping_add(size_of::<uint32>());
    if size as usize > (*accessor).read_buffer_size {
        let new_read_buffer_size: usize;

        if !(*accessor).read_buffer.is_null() {
            pfree((*accessor).read_buffer as *mut c_void);
        }
        new_read_buffer_size = {
            /* Max(uint32, size_t): both converted to size_t */
            let doubled: usize = (*accessor).read_buffer_size.wrapping_mul(2);
            if size as usize > doubled {
                size as usize
            } else {
                doubled
            }
        };
        (*accessor).read_buffer =
            MemoryContextAlloc((*accessor).context, new_read_buffer_size) as *mut c_char;
        (*accessor).read_buffer_size = new_read_buffer_size;
    }
    remaining_size = (size as usize).wrapping_sub(size_of::<uint32>());
    this_chunk_size = {
        /* Min(size_t, int - size_t): computed in size_t */
        let room: usize =
            ((BLCKSZ * STS_CHUNK_PAGES) as usize).wrapping_sub((*accessor).read_bytes);
        if remaining_size < room {
            remaining_size
        } else {
            room
        }
    };
    destination = (*accessor).read_buffer.add(size_of::<uint32>());
    BufFileReadExact(
        (*accessor).read_file,
        destination as *mut c_void,
        this_chunk_size,
    );
    (*accessor).read_bytes = (*accessor).read_bytes.wrapping_add(this_chunk_size);
    remaining_size = remaining_size.wrapping_sub(this_chunk_size);
    destination = destination.wrapping_add(this_chunk_size);
    (*accessor).read_ntuples += 1;

    /* Check if we need to read any overflow chunks. */
    while remaining_size > 0 {
        /* We are now positioned at the start of an overflow chunk. */
        let mut chunk_header: MaybeUninit<SharedTuplestoreChunk> = MaybeUninit::uninit();

        BufFileReadExact(
            (*accessor).read_file,
            chunk_header.as_mut_ptr() as *mut c_void,
            STS_CHUNK_HEADER_SIZE,
        );
        (*accessor).read_bytes = STS_CHUNK_HEADER_SIZE;
        if (*chunk_header.as_ptr()).overflow == 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("unexpected chunk in shared tuplestore temporary file"),
                errdetail_internal!("Expected overflow chunk.")
            );
        }
        (*accessor).read_next_page = (*accessor)
            .read_next_page
            .wrapping_add(STS_CHUNK_PAGES as BlockNumber);
        this_chunk_size = {
            /* Min(size_t, int - size_t): computed in size_t */
            let room: usize =
                ((BLCKSZ * STS_CHUNK_PAGES) as usize).wrapping_sub(STS_CHUNK_HEADER_SIZE);
            if remaining_size < room {
                remaining_size
            } else {
                room
            }
        };
        BufFileReadExact(
            (*accessor).read_file,
            destination as *mut c_void,
            this_chunk_size,
        );
        (*accessor).read_bytes = (*accessor).read_bytes.wrapping_add(this_chunk_size);
        remaining_size = remaining_size.wrapping_sub(this_chunk_size);
        destination = destination.wrapping_add(this_chunk_size);

        /*
         * These will be used to count regular tuples following the oversized
         * tuple that spilled into this overflow chunk.
         */
        (*accessor).read_ntuples = 0;
        (*accessor).read_ntuples_available = (*chunk_header.as_ptr()).ntuples;
    }

    tuple = (*accessor).read_buffer as MinimalTuple;
    (*tuple).t_len = size;

    tuple
}

/*
 * Get the next tuple in the current parallel scan.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sts_parallel_scan_next(
    accessor: *mut pg_sys::SharedTuplestoreAccessor,
    meta_data: *mut c_void,
) -> MinimalTuple {
    pg_func!(sts_parallel_scan_next);
    let accessor: *mut SharedTuplestoreAccessor = accessor.cast();
    let mut p: *mut SharedTuplestoreParticipant;
    let mut read_page: BlockNumber = 0;
    let mut eof: bool;

    loop {
        /* Can we read more tuples from the current chunk? */
        if (*accessor).read_ntuples < (*accessor).read_ntuples_available {
            return sts_read_tuple(accessor, meta_data);
        }

        /* Find the location of a new chunk to read. */
        p = participant_at((*accessor).sts, (*accessor).read_participant);

        LWLockAcquire(&raw mut (*p).lock, LW_EXCLUSIVE);
        /* We can skip directly past overflow pages we know about. */
        if (*p).read_page < (*accessor).read_next_page {
            (*p).read_page = (*accessor).read_next_page;
        }
        eof = (*p).read_page >= (*p).npages;
        if !eof {
            /* Claim the next chunk. */
            read_page = (*p).read_page;
            /* Advance the read head for the next reader. */
            (*p).read_page = (*p).read_page.wrapping_add(STS_CHUNK_PAGES as BlockNumber);
            (*accessor).read_next_page = (*p).read_page;
        }
        LWLockRelease(&raw mut (*p).lock);

        if !eof {
            let mut chunk_header: MaybeUninit<SharedTuplestoreChunk> = MaybeUninit::uninit();

            /* Make sure we have the file open. */
            if (*accessor).read_file.is_null() {
                let mut name: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
                let oldcxt: MemoryContext;

                sts_filename(name.as_mut_ptr(), accessor, (*accessor).read_participant);

                oldcxt = MemoryContextSwitchTo((*accessor).context);
                (*accessor).read_file = BufFileOpenFileSet(
                    &raw mut (*(*accessor).fileset).fs,
                    name.as_ptr(),
                    O_RDONLY as c_int,
                    false,
                );
                MemoryContextSwitchTo(oldcxt);
            }

            /* Seek and load the chunk header. */
            if BufFileSeekBlock((*accessor).read_file, read_page as int64) != 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not seek to block %u in shared tuplestore temporary file",
                        read_page
                    )
                );
            }
            BufFileReadExact(
                (*accessor).read_file,
                chunk_header.as_mut_ptr() as *mut c_void,
                STS_CHUNK_HEADER_SIZE,
            );

            /*
             * If this is an overflow chunk, we skip it and any following
             * overflow chunks all at once.
             */
            if (*chunk_header.as_ptr()).overflow > 0 {
                (*accessor).read_next_page = read_page.wrapping_add(
                    (*chunk_header.as_ptr())
                        .overflow
                        .wrapping_mul(STS_CHUNK_PAGES) as BlockNumber,
                );
                continue;
            }

            (*accessor).read_ntuples = 0;
            (*accessor).read_ntuples_available = (*chunk_header.as_ptr()).ntuples;
            (*accessor).read_bytes = STS_CHUNK_HEADER_SIZE;

            /* Go around again, so we can get a tuple from this chunk. */
        } else {
            if !(*accessor).read_file.is_null() {
                BufFileClose((*accessor).read_file);
                (*accessor).read_file = null_mut();
            }

            /*
             * Try the next participant's file.  If we've gone full circle,
             * we're done.
             */
            (*accessor).read_participant =
                ((*accessor).read_participant + 1) % (*(*accessor).sts).nparticipants;
            if (*accessor).read_participant == (*accessor).participant {
                break;
            }
            (*accessor).read_next_page = 0;

            /* Go around again, so we can get a chunk from this file. */
        }
    }

    null_mut()
}

/*
 * Create the name used for the BufFile that a given participant will write.
 */
unsafe fn sts_filename(
    name: *mut c_char,
    accessor: *mut SharedTuplestoreAccessor,
    participant: c_int,
) {
    snprintf!(
        name,
        MAXPGPATH as usize,
        "%s.p%d",
        (&raw const (*(*accessor).sts).name).cast::<c_char>(),
        participant
    );
}

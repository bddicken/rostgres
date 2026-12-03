/*-------------------------------------------------------------------------
 *
 * buffile.rs
 *	  Management of large buffered temporary files.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/file/buffile.rs
 *
 * Ported from buffile.c.
 *
 * NOTES:
 *
 * BufFiles provide a very incomplete emulation of stdio atop virtual Files
 * (as managed by fd.c).  Currently, we only support the buffered-I/O
 * aspect of stdio: a read or write of the low-level File occurs only
 * when the buffer is filled or emptied.  This is an even bigger win
 * for virtual Files than for ordinary kernel files, since reducing the
 * frequency with which a virtual File is touched reduces "thrashing"
 * of opening/closing file descriptors.
 *
 * Note that BufFile structs are allocated with palloc(), and therefore
 * will go away automatically at query/transaction end.  Since the underlying
 * virtual Files are made with OpenTemporaryFile, all resources for
 * the file are certain to be cleaned up even if processing is aborted
 * by ereport(ERROR).  The data structures required are made in the
 * palloc context that was current when the BufFile was created, and
 * any external resources such as temp files are owned by the ResourceOwner
 * that was current at that time.
 *
 * BufFile also supports temporary files that exceed the OS file size limit
 * (by opening multiple fd.c temporary files).  This is an essential feature
 * for sorts and hashjoins on large amounts of data.
 *
 * BufFile supports temporary files that can be shared with other backends, as
 * infrastructure for parallel execution.  Such files need to be created as a
 * member of a SharedFileSet that all participants are attached to.
 *
 * BufFile also supports temporary files that can be used by the single backend
 * when the corresponding files need to be survived across the transaction and
 * need to be opened and closed multiple times.  Such files need to be created
 * as a member of a FileSet.
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(BufFileCreateTemp(_));
pg_check_decl!(BufFileCreateFileSet(_, _));
pg_check_decl!(BufFileOpenFileSet(_, _, _, _));
pg_check_decl!(BufFileDeleteFileSet(_, _, _));
pg_check_decl!(BufFileExportFileSet(_));
pg_check_decl!(BufFileClose(_));
pg_check_decl!(BufFileRead(_, _, _));
pg_check_decl!(BufFileReadExact(_, _, _));
pg_check_decl!(BufFileReadMaybeEOF(_, _, _, _));
pg_check_decl!(BufFileWrite(_, _, _));
pg_check_decl!(BufFileSeek(_, _, _, _));
pg_check_decl!(BufFileTell(_, _, _));
pg_check_decl!(BufFileSeekBlock(_, _));
pg_check_decl!(BufFileSize(_));
pg_check_decl!(BufFileAppend(_, _));
pg_check_decl!(BufFileTruncateFileSet(_, _, _));

/*
 * We break BufFiles into gigabyte-sized segments, regardless of RELSEG_SIZE.
 * The reason is that we'd like large BufFiles to be spread across multiple
 * tablespaces when available.
 */
/* #define MAX_PHYSICAL_FILESIZE	0x40000000 */
const MAX_PHYSICAL_FILESIZE: c_int = 0x40000000;
/* #define BUFFILE_SEG_SIZE		(MAX_PHYSICAL_FILESIZE / BLCKSZ) */
const BUFFILE_SEG_SIZE: c_int = MAX_PHYSICAL_FILESIZE / BLCKSZ;

/*
 * This data structure represents a buffered file that consists of one or
 * more physical files (each accessed through a virtual file descriptor
 * managed by fd.c).
 */
#[repr(C)]
struct BufFile {
    numFiles: c_int, /* number of physical files in set */
    /* all files except the last have length exactly MAX_PHYSICAL_FILESIZE */
    files: *mut File, /* palloc'd array with numFiles entries */

    isInterXact: bool, /* keep open over transactions? */
    dirty: bool,       /* does buffer need to be written? */
    readOnly: bool,    /* has the file been set to read only? */

    fileset: *mut FileSet, /* space for fileset based segment files */
    name: *const c_char,   /* name of fileset based BufFile */

    /*
     * resowner is the ResourceOwner to use for underlying temp files.  (We
     * don't need to remember the memory context we're using explicitly,
     * because after creation we only repalloc our arrays larger.)
     */
    resowner: ResourceOwner,

    /*
     * "current pos" is position of start of buffer within the logical file.
     * Position as seen by user of BufFile is (curFile, curOffset + pos).
     */
    curFile: c_int,     /* file index (0..n) part of current pos */
    curOffset: pgoff_t, /* offset part of current pos */
    pos: int64,         /* next read/write position in buffer */
    nbytes: int64,      /* total # of valid bytes in buffer */

    /*
     * XXX Should ideally use PGIOAlignedBlock, but might need a way to avoid
     * wasting per-file alignment padding when some users create many files.
     */
    buffer: PGAlignedBlock,
}

/* sizeof and offsetof as the C compiler gives them (oracle headers) */
const _: () = {
    assert!(size_of::<BufFile>() == 8272);
    assert!(offset_of!(BufFile, numFiles) == 0);
    assert!(offset_of!(BufFile, files) == 8);
    assert!(offset_of!(BufFile, isInterXact) == 16);
    assert!(offset_of!(BufFile, dirty) == 17);
    assert!(offset_of!(BufFile, readOnly) == 18);
    assert!(offset_of!(BufFile, fileset) == 24);
    assert!(offset_of!(BufFile, name) == 32);
    assert!(offset_of!(BufFile, resowner) == 40);
    assert!(offset_of!(BufFile, curFile) == 48);
    assert!(offset_of!(BufFile, curOffset) == 56);
    assert!(offset_of!(BufFile, pos) == 64);
    assert!(offset_of!(BufFile, nbytes) == 72);
    assert!(offset_of!(BufFile, buffer) == 80);
};

/*
 * Create BufFile and perform the common initialization.
 */
unsafe fn makeBufFileCommon(nfiles: c_int) -> *mut BufFile {
    let file: *mut BufFile = palloc_object::<BufFile>();

    (*file).numFiles = nfiles;
    (*file).isInterXact = false;
    (*file).dirty = false;
    (*file).resowner = CurrentResourceOwner;
    (*file).curFile = 0;
    (*file).curOffset = 0;
    (*file).pos = 0;
    (*file).nbytes = 0;

    file
}

/*
 * Create a BufFile given the first underlying physical file.
 * NOTE: caller must set isInterXact if appropriate.
 */
unsafe fn makeBufFile(firstfile: File) -> *mut BufFile {
    let file: *mut BufFile = makeBufFileCommon(1);

    (*file).files = palloc_object::<File>();
    *(*file).files = firstfile;
    (*file).readOnly = false;
    (*file).fileset = null_mut();
    (*file).name = null_mut();

    file
}

/*
 * Add another component temp file.
 */
unsafe fn extendBufFile(file: *mut BufFile) {
    let pfile: File;
    let oldowner: ResourceOwner;

    /* Be sure to associate the file with the BufFile's resource owner */
    oldowner = CurrentResourceOwner;
    CurrentResourceOwner = (*file).resowner;

    if (*file).fileset.is_null() {
        pfile = OpenTemporaryFile((*file).isInterXact);
    } else {
        pfile = MakeNewFileSetSegment(file, (*file).numFiles);
    }

    Assert!(pfile >= 0);

    CurrentResourceOwner = oldowner;

    /* (numFiles + 1) is an int, converted to size_t for the multiplication */
    (*file).files = repalloc(
        (*file).files as *mut c_void,
        ((*file).numFiles.wrapping_add(1) as Size).wrapping_mul(size_of::<File>()),
    ) as *mut File;
    *(*file).files.offset((*file).numFiles as isize) = pfile;
    (*file).numFiles = (*file).numFiles.wrapping_add(1);
}

/*
 * Create a BufFile for a new temporary file (which will expand to become
 * multiple temporary files if more than MAX_PHYSICAL_FILESIZE bytes are
 * written to it).
 *
 * If interXact is true, the temp file will not be automatically deleted
 * at end of transaction.
 *
 * Note: if interXact is true, the caller had better be calling us in a
 * memory context, and with a resource owner, that will survive across
 * transaction boundaries.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileCreateTemp(interXact: bool) -> *mut pg_sys::BufFile {
    let file: *mut BufFile;
    let pfile: File;

    /*
     * Ensure that temp tablespaces are set up for OpenTemporaryFile to use.
     * Possibly the caller will have done this already, but it seems useful to
     * double-check here.  Failure to do this at all would result in the temp
     * files always getting placed in the default tablespace, which is a
     * pretty hard-to-detect bug.  Callers may prefer to do it earlier if they
     * want to be sure that any required catalog access is done in some other
     * resource context.
     */
    PrepareTempTablespaces();

    pfile = OpenTemporaryFile(interXact);
    Assert!(pfile >= 0);

    file = makeBufFile(pfile);
    (*file).isInterXact = interXact;

    file as *mut pg_sys::BufFile
}

/*
 * Build the name for a given segment of a given BufFile.
 */
unsafe fn FileSetSegmentName(name: *mut c_char, buffile_name: *const c_char, segment: c_int) {
    snprintf!(name, MAXPGPATH as usize, "%s.%d", buffile_name, segment);
}

/*
 * Create a new segment file backing a fileset based BufFile.
 */
unsafe fn MakeNewFileSetSegment(buffile: *mut BufFile, segment: c_int) -> File {
    let mut name: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let file: File;

    /*
     * It is possible that there are files left over from before a crash
     * restart with the same name.  In order for BufFileOpenFileSet() not to
     * get confused about how many segments there are, we'll unlink the next
     * segment number if it already exists.
     */
    FileSetSegmentName(name.as_mut_ptr(), (*buffile).name, segment.wrapping_add(1));
    FileSetDelete((*buffile).fileset, name.as_ptr(), true);

    /* Create the new segment. */
    FileSetSegmentName(name.as_mut_ptr(), (*buffile).name, segment);
    file = FileSetCreate((*buffile).fileset, name.as_ptr());

    /* FileSetCreate would've errored out */
    Assert!(file > 0);

    file
}

/*
 * Create a BufFile that can be discovered and opened read-only by other
 * backends that are attached to the same SharedFileSet using the same name.
 *
 * The naming scheme for fileset based BufFiles is left up to the calling code.
 * The name will appear as part of one or more filenames on disk, and might
 * provide clues to administrators about which subsystem is generating
 * temporary file data.  Since each SharedFileSet object is backed by one or
 * more uniquely named temporary directory, names don't conflict with
 * unrelated SharedFileSet objects.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileCreateFileSet(
    fileset: *mut FileSet,
    name: *const c_char,
) -> *mut pg_sys::BufFile {
    let file: *mut BufFile;

    file = makeBufFileCommon(1);
    (*file).fileset = fileset;
    (*file).name = pstrdup(name);
    (*file).files = palloc_object::<File>();
    *(*file).files = MakeNewFileSetSegment(file, 0);
    (*file).readOnly = false;

    file as *mut pg_sys::BufFile
}

/*
 * Open a file that was previously created in another backend (or this one)
 * with BufFileCreateFileSet in the same FileSet using the same name.
 * The backend that created the file must have called BufFileClose() or
 * BufFileExportFileSet() to make sure that it is ready to be opened by other
 * backends and render it read-only.  If missing_ok is true, which indicates
 * that missing files can be safely ignored, then return NULL if the BufFile
 * with the given name is not found, otherwise, throw an error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileOpenFileSet(
    fileset: *mut FileSet,
    name: *const c_char,
    mode: c_int,
    missing_ok: bool,
) -> *mut pg_sys::BufFile {
    pg_func!(BufFileOpenFileSet);

    let file: *mut BufFile;
    let mut segment_name: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut capacity: Size = 16;
    let mut files: *mut File;
    let mut nfiles: c_int = 0;

    files = palloc_array::<File>(capacity);

    /*
     * We don't know how many segments there are, so we'll probe the
     * filesystem to find out.
     */
    loop {
        /* See if we need to expand our file segment array. */
        /* (nfiles + 1) is an int, converted to Size for the comparison */
        if nfiles.wrapping_add(1) as Size > capacity {
            capacity = capacity.wrapping_mul(2);
            files = repalloc_array::<File>(files, capacity);
        }
        /* Try to load a segment. */
        FileSetSegmentName(segment_name.as_mut_ptr(), name, nfiles);
        *files.offset(nfiles as isize) = FileSetOpen(fileset, segment_name.as_ptr(), mode);
        if *files.offset(nfiles as isize) <= 0 {
            break;
        }
        nfiles = nfiles.wrapping_add(1);

        CHECK_FOR_INTERRUPTS();
    }

    /*
     * If we didn't find any files at all, then no BufFile exists with this
     * name.
     */
    if nfiles == 0 {
        /* free the memory */
        pfree(files as *mut c_void);

        if missing_ok {
            return null_mut();
        }

        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not open temporary file \"%s\" from BufFile \"%s\": %m",
                segment_name.as_ptr(),
                name
            )
        );
    }

    file = makeBufFileCommon(nfiles);
    (*file).files = files;
    (*file).readOnly = mode == O_RDONLY;
    (*file).fileset = fileset;
    (*file).name = pstrdup(name);

    file as *mut pg_sys::BufFile
}

/*
 * Delete a BufFile that was created by BufFileCreateFileSet in the given
 * FileSet using the given name.
 *
 * It is not necessary to delete files explicitly with this function.  It is
 * provided only as a way to delete files proactively, rather than waiting for
 * the FileSet to be cleaned up.
 *
 * Only one backend should attempt to delete a given name, and should know
 * that it exists and has been exported or closed otherwise missing_ok should
 * be passed true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileDeleteFileSet(
    fileset: *mut FileSet,
    name: *const c_char,
    missing_ok: bool,
) {
    pg_func!(BufFileDeleteFileSet);

    let mut segment_name: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut segment: c_int = 0;
    let mut found: bool = false;

    /*
     * We don't know how many segments the file has.  We'll keep deleting
     * until we run out.  If we don't manage to find even an initial segment,
     * raise an error.
     */
    loop {
        FileSetSegmentName(segment_name.as_mut_ptr(), name, segment);
        if !FileSetDelete(fileset, segment_name.as_ptr(), true) {
            break;
        }
        found = true;
        segment = segment.wrapping_add(1);

        CHECK_FOR_INTERRUPTS();
    }

    if !found && !missing_ok {
        elog!(ERROR, "could not delete unknown BufFile \"%s\"", name);
    }
}

/*
 * BufFileExportFileSet --- flush and make read-only, in preparation for sharing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileExportFileSet(file: *mut pg_sys::BufFile) {
    let file = file as *mut BufFile;

    /* Must be a file belonging to a FileSet. */
    Assert!(!(*file).fileset.is_null());

    /* It's probably a bug if someone calls this twice. */
    Assert!(!(*file).readOnly);

    BufFileFlush(file);
    (*file).readOnly = true;
}

/*
 * Close a BufFile
 *
 * Like fclose(), this also implicitly FileCloses the underlying File.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileClose(file: *mut pg_sys::BufFile) {
    let file = file as *mut BufFile;
    let mut i: c_int;

    /* flush any unwritten data */
    BufFileFlush(file);
    /* close and delete the underlying file(s) */
    i = 0;
    while i < (*file).numFiles {
        FileClose(*(*file).files.offset(i as isize));
        i += 1;
    }
    /* release the buffer space */
    pfree((*file).files as *mut c_void);
    pfree(file as *mut c_void);
}

/*
 * BufFileLoadBuffer
 *
 * Load some data into buffer, if possible, starting from curOffset.
 * At call, must have dirty = false, pos and nbytes = 0.
 * On exit, nbytes is number of bytes loaded.
 */
unsafe fn BufFileLoadBuffer(file: *mut BufFile) {
    pg_func!(BufFileLoadBuffer);

    let thisfile: File;
    /* uninitialized in the C */
    let mut io_start: instr_time = MaybeUninit::zeroed().assume_init();
    /* uninitialized in the C */
    let mut io_time: instr_time = MaybeUninit::zeroed().assume_init();

    /*
     * Advance to next component file if necessary and possible.
     */
    if (*file).curOffset >= MAX_PHYSICAL_FILESIZE as pgoff_t
        && (*file).curFile.wrapping_add(1) < (*file).numFiles
    {
        (*file).curFile = (*file).curFile.wrapping_add(1);
        (*file).curOffset = 0;
    }

    thisfile = *(*file).files.offset((*file).curFile as isize);

    if track_io_timing {
        INSTR_TIME_SET_CURRENT(&raw mut io_start);
    } else {
        INSTR_TIME_SET_ZERO(&raw mut io_start);
    }

    /*
     * Read whatever we can get, up to a full bufferload.
     */
    (*file).nbytes = FileRead(
        thisfile,
        (&raw mut (*file).buffer.data) as *mut c_void,
        size_of_val(&(*file).buffer.data),
        (*file).curOffset,
        WAIT_EVENT_BUFFILE_READ,
    ) as int64;
    if (*file).nbytes < 0 {
        (*file).nbytes = 0;
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not read file \"%s\": %m", FilePathName(thisfile))
        );
    }

    if track_io_timing {
        INSTR_TIME_SET_CURRENT(&raw mut io_time);
        INSTR_TIME_ACCUM_DIFF(&raw mut pgBufferUsage.temp_blk_read_time, io_time, io_start);
    }

    /* we choose not to advance curOffset here */

    if (*file).nbytes > 0 {
        pgBufferUsage.temp_blks_read = pgBufferUsage.temp_blks_read.wrapping_add(1);
    }
}

/*
 * BufFileDumpBuffer
 *
 * Dump buffer contents starting at curOffset.
 * At call, should have dirty = true, nbytes > 0.
 * On exit, dirty is cleared if successful write, and curOffset is advanced.
 */
unsafe fn BufFileDumpBuffer(file: *mut BufFile) {
    pg_func!(BufFileDumpBuffer);

    let mut wpos: int64 = 0;
    let mut bytestowrite: int64;
    let mut thisfile: File;

    /*
     * Unlike BufFileLoadBuffer, we must dump the whole buffer even if it
     * crosses a component-file boundary; so we need a loop.
     */
    while wpos < (*file).nbytes {
        let availbytes: int64;
        /* uninitialized in the C */
        let mut io_start: instr_time = MaybeUninit::zeroed().assume_init();
        /* uninitialized in the C */
        let mut io_time: instr_time = MaybeUninit::zeroed().assume_init();

        /*
         * Advance to next component file if necessary and possible.
         */
        if (*file).curOffset >= MAX_PHYSICAL_FILESIZE as pgoff_t {
            while (*file).curFile.wrapping_add(1) >= (*file).numFiles {
                extendBufFile(file);
            }
            (*file).curFile = (*file).curFile.wrapping_add(1);
            (*file).curOffset = 0;
        }

        /*
         * Determine how much we need to write into this file.
         */
        bytestowrite = (*file).nbytes.wrapping_sub(wpos);
        /* int - pgoff_t is computed in pgoff_t */
        availbytes = (MAX_PHYSICAL_FILESIZE as pgoff_t).wrapping_sub((*file).curOffset) as int64;

        if bytestowrite > availbytes {
            bytestowrite = availbytes;
        }

        thisfile = *(*file).files.offset((*file).curFile as isize);

        if track_io_timing {
            INSTR_TIME_SET_CURRENT(&raw mut io_start);
        } else {
            INSTR_TIME_SET_ZERO(&raw mut io_start);
        }

        bytestowrite = FileWrite(
            thisfile,
            ((&raw mut (*file).buffer.data) as *mut c_char).offset(wpos as isize) as *const c_void,
            bytestowrite as usize,
            (*file).curOffset,
            WAIT_EVENT_BUFFILE_WRITE,
        ) as int64;
        if bytestowrite <= 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not write to file \"%s\": %m", FilePathName(thisfile))
            );
        }

        if track_io_timing {
            INSTR_TIME_SET_CURRENT(&raw mut io_time);
            INSTR_TIME_ACCUM_DIFF(
                &raw mut pgBufferUsage.temp_blk_write_time,
                io_time,
                io_start,
            );
        }

        (*file).curOffset = (*file).curOffset.wrapping_add(bytestowrite as pgoff_t);
        wpos = wpos.wrapping_add(bytestowrite);

        pgBufferUsage.temp_blks_written = pgBufferUsage.temp_blks_written.wrapping_add(1);
    }
    (*file).dirty = false;

    /*
     * At this point, curOffset has been advanced to the end of the buffer,
     * ie, its original value + nbytes.  We need to make it point to the
     * logical file position, ie, original value + pos, in case that is less
     * (as could happen due to a small backwards seek in a dirty buffer!)
     */
    (*file).curOffset = (*file)
        .curOffset
        .wrapping_sub((*file).nbytes.wrapping_sub((*file).pos) as pgoff_t);
    if (*file).curOffset < 0 {
        /* handle possible segment crossing */
        (*file).curFile = (*file).curFile.wrapping_sub(1);
        Assert!((*file).curFile >= 0);
        (*file).curOffset = (*file)
            .curOffset
            .wrapping_add(MAX_PHYSICAL_FILESIZE as pgoff_t);
    }

    /*
     * Now we can set the buffer empty without changing the logical position
     */
    (*file).pos = 0;
    (*file).nbytes = 0;
}

/*
 * BufFileRead variants
 *
 * Like fread() except we assume 1-byte element size and report I/O errors via
 * ereport().
 *
 * If 'exact' is true, then an error is also raised if the number of bytes
 * read is not exactly 'size' (no short reads).  If 'exact' and 'eofOK' are
 * true, then reading zero bytes is ok.
 */
unsafe fn BufFileReadCommon(
    file: *mut BufFile,
    mut ptr: *mut c_void,
    mut size: usize,
    exact: bool,
    eofOK: bool,
) -> usize {
    pg_func!(BufFileReadCommon);

    let start_size: usize = size;
    let mut nread: usize = 0;
    let mut nthistime: usize;

    BufFileFlush(file);

    while size > 0 {
        if (*file).pos >= (*file).nbytes {
            /* Try to load more data into buffer. */
            (*file).curOffset = (*file).curOffset.wrapping_add((*file).pos as pgoff_t);
            (*file).pos = 0;
            (*file).nbytes = 0;
            BufFileLoadBuffer(file);
            if (*file).nbytes <= 0 {
                break; /* no more data available */
            }
        }

        /* int64 - int64, converted to size_t */
        nthistime = (*file).nbytes.wrapping_sub((*file).pos) as usize;
        if nthistime > size {
            nthistime = size;
        }
        Assert!(nthistime > 0);

        memcpy(
            ptr,
            ((&raw mut (*file).buffer.data) as *mut c_char).offset((*file).pos as isize)
                as *const c_void,
            nthistime,
        );

        /* int64 += size_t is computed in size_t, then converted to int64 */
        (*file).pos = ((*file).pos as usize).wrapping_add(nthistime) as int64;
        ptr = (ptr as *mut c_char).add(nthistime) as *mut c_void;
        size = size.wrapping_sub(nthistime);
        nread = nread.wrapping_add(nthistime);
    }

    if exact && (nread != start_size && !(nread == 0 && eofOK)) {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            if !(*file).name.is_null() {
                errmsg!(
                    "could not read from file set \"%s\": read only %zu of %zu bytes",
                    (*file).name,
                    nread,
                    start_size
                )
            } else {
                errmsg!(
                    "could not read from temporary file: read only %zu of %zu bytes",
                    nread,
                    start_size
                )
            }
        );
    }

    nread
}

/*
 * Legacy interface where the caller needs to check for end of file or short
 * reads.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileRead(
    file: *mut pg_sys::BufFile,
    ptr: *mut c_void,
    size: usize,
) -> usize {
    BufFileReadCommon(file as *mut BufFile, ptr, size, false, false)
}

/*
 * Require read of exactly the specified size.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileReadExact(
    file: *mut pg_sys::BufFile,
    ptr: *mut c_void,
    size: usize,
) {
    BufFileReadCommon(file as *mut BufFile, ptr, size, true, false);
}

/*
 * Require read of exactly the specified size, but optionally allow end of
 * file (in which case 0 is returned).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileReadMaybeEOF(
    file: *mut pg_sys::BufFile,
    ptr: *mut c_void,
    size: usize,
    eofOK: bool,
) -> usize {
    BufFileReadCommon(file as *mut BufFile, ptr, size, true, eofOK)
}

/*
 * BufFileWrite
 *
 * Like fwrite() except we assume 1-byte element size and report errors via
 * ereport().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileWrite(file: *mut pg_sys::BufFile, ptr: *const c_void, size: usize) {
    let file = file as *mut BufFile;
    let mut ptr = ptr;
    let mut size = size;
    let mut nthistime: usize;

    Assert!(!(*file).readOnly);

    while size > 0 {
        if (*file).pos >= BLCKSZ as int64 {
            /* Buffer full, dump it out */
            if (*file).dirty {
                BufFileDumpBuffer(file);
            } else {
                /* Hmm, went directly from reading to writing? */
                (*file).curOffset = (*file).curOffset.wrapping_add((*file).pos as pgoff_t);
                (*file).pos = 0;
                (*file).nbytes = 0;
            }
        }

        /* int - int64 is computed in int64, then converted to size_t */
        nthistime = (BLCKSZ as int64).wrapping_sub((*file).pos) as usize;
        if nthistime > size {
            nthistime = size;
        }
        Assert!(nthistime > 0);

        memcpy(
            ((&raw mut (*file).buffer.data) as *mut c_char).offset((*file).pos as isize)
                as *mut c_void,
            ptr,
            nthistime,
        );

        (*file).dirty = true;
        (*file).pos = ((*file).pos as usize).wrapping_add(nthistime) as int64;
        if (*file).nbytes < (*file).pos {
            (*file).nbytes = (*file).pos;
        }
        ptr = (ptr as *const c_char).add(nthistime) as *const c_void;
        size = size.wrapping_sub(nthistime);
    }
}

/*
 * BufFileFlush
 *
 * Like fflush(), except that I/O errors are reported with ereport().
 */
unsafe fn BufFileFlush(file: *mut BufFile) {
    if (*file).dirty {
        BufFileDumpBuffer(file);
    }

    Assert!(!(*file).dirty);
}

/*
 * BufFileSeek
 *
 * Like fseek(), except that target position needs two values in order to
 * work when logical filesize exceeds maximum value representable by pgoff_t.
 * We do not support relative seeks across more than that, however.
 * I/O errors are reported by ereport().
 *
 * Result is 0 if OK, EOF if not.  Logical position is not moved if an
 * impossible seek is attempted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileSeek(
    file: *mut pg_sys::BufFile,
    fileno: c_int,
    offset: pgoff_t,
    whence: c_int,
) -> c_int {
    pg_func!(BufFileSeek);

    let file = file as *mut BufFile;
    let mut newFile: c_int;
    let mut newOffset: pgoff_t;

    match whence {
        SEEK_SET => {
            if fileno < 0 {
                return EOF;
            }
            newFile = fileno;
            newOffset = offset;
        }
        SEEK_CUR => {
            /*
             * Relative seek considers only the signed offset, ignoring
             * fileno.
             */
            newFile = (*file).curFile;
            newOffset = (*file)
                .curOffset
                .wrapping_add((*file).pos as pgoff_t)
                .wrapping_add(offset);
        }
        SEEK_END => {
            /*
             * The file size of the last file gives us the end offset of that
             * file.
             */
            newFile = (*file).numFiles.wrapping_sub(1);
            newOffset = FileSize(
                *(*file)
                    .files
                    .offset((*file).numFiles.wrapping_sub(1) as isize),
            );
            if newOffset < 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not determine size of temporary file \"%s\" from BufFile \"%s\": %m",
                        FilePathName(
                            *(*file)
                                .files
                                .offset((*file).numFiles.wrapping_sub(1) as isize)
                        ),
                        (*file).name
                    )
                );
            }
        }
        _ => {
            elog!(ERROR, "invalid whence: %d", whence);
            /* return EOF; */
        }
    }
    while newOffset < 0 {
        newFile = newFile.wrapping_sub(1);
        if newFile < 0 {
            return EOF;
        }
        newOffset = newOffset.wrapping_add(MAX_PHYSICAL_FILESIZE as pgoff_t);
    }
    if newFile == (*file).curFile
        && newOffset >= (*file).curOffset
        && newOffset <= (*file).curOffset.wrapping_add((*file).nbytes as pgoff_t)
    {
        /*
         * Seek is to a point within existing buffer; we can just adjust
         * pos-within-buffer, without flushing buffer.  Note this is OK
         * whether reading or writing, but buffer remains dirty if we were
         * writing.
         */
        (*file).pos = newOffset.wrapping_sub((*file).curOffset) as int64;
        return 0;
    }
    /* Otherwise, must reposition buffer, so flush any dirty data */
    BufFileFlush(file);

    /*
     * At this point and no sooner, check for seek past last segment. The
     * above flush could have created a new segment, so checking sooner would
     * not work (at least not with this code).
     */

    /* convert seek to "start of next seg" to "end of last seg" */
    if newFile == (*file).numFiles && newOffset == 0 {
        newFile = newFile.wrapping_sub(1);
        newOffset = MAX_PHYSICAL_FILESIZE as pgoff_t;
    }
    while newOffset > MAX_PHYSICAL_FILESIZE as pgoff_t {
        newFile = newFile.wrapping_add(1);
        if newFile >= (*file).numFiles {
            return EOF;
        }
        newOffset = newOffset.wrapping_sub(MAX_PHYSICAL_FILESIZE as pgoff_t);
    }
    if newFile >= (*file).numFiles {
        return EOF;
    }
    /* Seek is OK! */
    (*file).curFile = newFile;
    (*file).curOffset = newOffset;
    (*file).pos = 0;
    (*file).nbytes = 0;
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileTell(
    file: *mut pg_sys::BufFile,
    fileno: *mut c_int,
    offset: *mut pgoff_t,
) {
    let file = file as *mut BufFile;

    *fileno = (*file).curFile;
    *offset = (*file).curOffset.wrapping_add((*file).pos as pgoff_t);
}

/*
 * BufFileSeekBlock --- block-oriented seek
 *
 * Performs absolute seek to the start of the n'th BLCKSZ-sized block of
 * the file.  Note that users of this interface will fail if their files
 * exceed BLCKSZ * PG_INT64_MAX bytes, but that is quite a lot; we don't
 * work with tables bigger than that, either...
 *
 * Result is 0 if OK, EOF if not.  Logical position is not moved if an
 * impossible seek is attempted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileSeekBlock(file: *mut pg_sys::BufFile, blknum: int64) -> c_int {
    BufFileSeek(
        file,
        (blknum / BUFFILE_SEG_SIZE as int64) as c_int,
        ((blknum % BUFFILE_SEG_SIZE as int64) as pgoff_t).wrapping_mul(BLCKSZ as pgoff_t),
        SEEK_SET,
    )
}

/*
 * Returns the amount of data in the given BufFile, in bytes.
 *
 * Returned value includes the size of any holes left behind by BufFileAppend.
 * ereport()s on failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileSize(file: *mut pg_sys::BufFile) -> int64 {
    pg_func!(BufFileSize);

    let file = file as *mut BufFile;
    let lastFileSize: int64;

    /* Get the size of the last physical file. */
    lastFileSize = FileSize(
        *(*file)
            .files
            .offset((*file).numFiles.wrapping_sub(1) as isize),
    ) as int64;
    if lastFileSize < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not determine size of temporary file \"%s\" from BufFile \"%s\": %m",
                FilePathName(
                    *(*file)
                        .files
                        .offset((*file).numFiles.wrapping_sub(1) as isize)
                ),
                (*file).name
            )
        );
    }

    (((*file).numFiles.wrapping_sub(1) as int64).wrapping_mul(MAX_PHYSICAL_FILESIZE as int64))
        .wrapping_add(lastFileSize)
}

/*
 * Append the contents of the source file to the end of the target file.
 *
 * Note that operation subsumes ownership of underlying resources from
 * "source".  Caller should never call BufFileClose against source having
 * called here first.  Resource owners for source and target must match,
 * too.
 *
 * This operation works by manipulating lists of segment files, so the
 * file content is always appended at a MAX_PHYSICAL_FILESIZE-aligned
 * boundary, typically creating empty holes before the boundary.  These
 * areas do not contain any interesting data, and cannot be read from by
 * caller.
 *
 * Returns the block number within target where the contents of source
 * begins.  Caller should apply this as an offset when working off block
 * positions that are in terms of the original BufFile space.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileAppend(
    target: *mut pg_sys::BufFile,
    source: *mut pg_sys::BufFile,
) -> int64 {
    pg_func!(BufFileAppend);

    let target = target as *mut BufFile;
    let source = source as *mut BufFile;
    let startBlock: int64 = ((*target).numFiles as int64).wrapping_mul(BUFFILE_SEG_SIZE as int64);
    let newNumFiles: c_int = (*target).numFiles.wrapping_add((*source).numFiles);
    let mut i: c_int;

    Assert!((*source).readOnly);
    Assert!(!(*source).dirty);

    if (*target).resowner != (*source).resowner {
        elog!(
            ERROR,
            "could not append BufFile with non-matching resource owner"
        );
    }

    /* sizeof(File) * newNumFiles: the int is converted to size_t */
    (*target).files = repalloc(
        (*target).files as *mut c_void,
        size_of::<File>().wrapping_mul(newNumFiles as Size),
    ) as *mut File;
    i = (*target).numFiles;
    while i < newNumFiles {
        *(*target).files.offset(i as isize) =
            *(*source).files.offset((i - (*target).numFiles) as isize);
        i += 1;
    }
    (*target).numFiles = newNumFiles;

    startBlock
}

/*
 * Truncate a BufFile created by BufFileCreateFileSet up to the given fileno
 * and the offset.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufFileTruncateFileSet(
    file: *mut pg_sys::BufFile,
    fileno: c_int,
    offset: pgoff_t,
) {
    pg_func!(BufFileTruncateFileSet);

    let file = file as *mut BufFile;
    let mut numFiles: c_int = (*file).numFiles;
    let mut newFile: c_int = fileno;
    let mut newOffset: pgoff_t = (*file).curOffset;
    let mut segment_name: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut i: c_int;

    /*
     * Loop over all the files up to the given fileno and remove the files
     * that are greater than the fileno and truncate the given file up to the
     * offset. Note that we also remove the given fileno if the offset is 0
     * provided it is not the first file in which we truncate it.
     */
    i = (*file).numFiles.wrapping_sub(1);
    while i >= fileno {
        if (i != fileno || offset == 0) && i != 0 {
            FileSetSegmentName(segment_name.as_mut_ptr(), (*file).name, i);
            FileClose(*(*file).files.offset(i as isize));
            if !FileSetDelete((*file).fileset, segment_name.as_ptr(), true) {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not delete fileset \"%s\": %m", segment_name.as_ptr())
                );
            }
            numFiles = numFiles.wrapping_sub(1);
            newOffset = MAX_PHYSICAL_FILESIZE as pgoff_t;

            /*
             * This is required to indicate that we have deleted the given
             * fileno.
             */
            if i == fileno {
                newFile = newFile.wrapping_sub(1);
            }
        } else {
            if FileTruncate(
                *(*file).files.offset(i as isize),
                offset,
                WAIT_EVENT_BUFFILE_TRUNCATE,
            ) < 0
            {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not truncate file \"%s\": %m",
                        FilePathName(*(*file).files.offset(i as isize))
                    )
                );
            }
            newOffset = offset;
        }
        i -= 1;
    }

    (*file).numFiles = numFiles;

    /*
     * If the truncate point is within existing buffer then we can just adjust
     * pos within buffer.
     */
    if newFile == (*file).curFile
        && newOffset >= (*file).curOffset
        && newOffset <= (*file).curOffset.wrapping_add((*file).nbytes as pgoff_t)
    {
        /* No need to reset the current pos if the new pos is greater. */
        if newOffset <= (*file).curOffset.wrapping_add((*file).pos as pgoff_t) {
            (*file).pos = (newOffset as int64).wrapping_sub((*file).curOffset as int64);
        }

        /* Adjust the nbytes for the current buffer. */
        (*file).nbytes = (newOffset as int64).wrapping_sub((*file).curOffset as int64);
    } else if newFile == (*file).curFile && newOffset < (*file).curOffset {
        /*
         * The truncate point is within the existing file but prior to the
         * current position, so we can forget the current buffer and reset the
         * current position.
         */
        (*file).curOffset = newOffset;
        (*file).pos = 0;
        (*file).nbytes = 0;
    } else if newFile < (*file).curFile {
        /*
         * The truncate point is prior to the current file, so need to reset
         * the current position accordingly.
         */
        (*file).curFile = newFile;
        (*file).curOffset = newOffset;
        (*file).pos = 0;
        (*file).nbytes = 0;
    }
    /* Nothing to do, if the truncate point is beyond current file. */
}

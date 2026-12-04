//! Twins for src/include/backup/basebackup_sink.h (added by e50).
//!
//! The callers go through these wrappers rather than calling a sink's
//! callbacks directly; each one makes the header's Asserts and calls through
//! the sink's `bbs_ops` table.  The table's slots are called as the C calls
//! them, without a NULL test (port/RULES.md section 3).

#[allow(unused_imports)]
use core::ffi::*;

#[allow(unused_imports)]
use crate::*;

/* added by e50 */

/// Begin a backup.
///
/// ```c
/// static inline void
/// bbsink_begin_backup(bbsink *sink, bbsink_state *state, int buffer_length)
/// {
///     Assert(sink != NULL);
///
///     Assert(buffer_length > 0);
///
///     sink->bbs_state = state;
///     sink->bbs_buffer_length = buffer_length;
///     sink->bbs_ops->begin_backup(sink);
///
///     Assert(sink->bbs_buffer != NULL);
///     Assert((sink->bbs_buffer_length % BLCKSZ) == 0);
/// }
/// ```
///
/// The int `buffer_length` is converted to the size_t field, sign-extended
/// as the C's conversion does; BLCKSZ is converted to size_t for the `%`.
#[inline(always)]
pub unsafe fn bbsink_begin_backup(
    sink: *mut bbsink,
    state: *mut bbsink_state,
    buffer_length: c_int,
) {
    Assert!(!sink.is_null());

    Assert!(buffer_length > 0);

    (*sink).bbs_state = state;
    (*sink).bbs_buffer_length = buffer_length as usize;
    (*(*sink).bbs_ops).begin_backup.unwrap_unchecked()(sink);

    Assert!(!(*sink).bbs_buffer.is_null());
    /* Assert((sink->bbs_buffer_length % BLCKSZ) == 0); BLCKSZ is never 0 */
    Assert!((*sink).bbs_buffer_length.is_multiple_of(BLCKSZ as usize));
}

/// Begin an archive.
///
/// ```c
/// static inline void
/// bbsink_begin_archive(bbsink *sink, const char *archive_name)
/// {
///     Assert(sink != NULL);
///
///     sink->bbs_ops->begin_archive(sink, archive_name);
/// }
/// ```
#[inline(always)]
pub unsafe fn bbsink_begin_archive(sink: *mut bbsink, archive_name: *const c_char) {
    Assert!(!sink.is_null());

    (*(*sink).bbs_ops).begin_archive.unwrap_unchecked()(sink, archive_name);
}

/// Process some of the contents of an archive.
///
/// ```c
/// static inline void
/// bbsink_archive_contents(bbsink *sink, size_t len)
/// {
///     Assert(sink != NULL);
///
///     /*
///      * The caller should make a reasonable attempt to fill the buffer before
///      * calling this function, so it shouldn't be completely empty. Nor should
///      * it be filled beyond capacity.
///      */
///     Assert(len > 0 && len <= sink->bbs_buffer_length);
///
///     sink->bbs_ops->archive_contents(sink, len);
/// }
/// ```
#[inline(always)]
pub unsafe fn bbsink_archive_contents(sink: *mut bbsink, len: usize) {
    Assert!(!sink.is_null());

    /*
     * The caller should make a reasonable attempt to fill the buffer before
     * calling this function, so it shouldn't be completely empty. Nor should
     * it be filled beyond capacity.
     */
    Assert!(len > 0 && len <= (*sink).bbs_buffer_length);

    (*(*sink).bbs_ops).archive_contents.unwrap_unchecked()(sink, len);
}

/// Finish an archive.
///
/// ```c
/// static inline void
/// bbsink_end_archive(bbsink *sink)
/// {
///     Assert(sink != NULL);
///
///     sink->bbs_ops->end_archive(sink);
/// }
/// ```
#[inline(always)]
pub unsafe fn bbsink_end_archive(sink: *mut bbsink) {
    Assert!(!sink.is_null());

    (*(*sink).bbs_ops).end_archive.unwrap_unchecked()(sink);
}

/// Begin the backup manifest.
///
/// ```c
/// static inline void
/// bbsink_begin_manifest(bbsink *sink)
/// {
///     Assert(sink != NULL);
///
///     sink->bbs_ops->begin_manifest(sink);
/// }
/// ```
#[inline(always)]
pub unsafe fn bbsink_begin_manifest(sink: *mut bbsink) {
    Assert!(!sink.is_null());

    (*(*sink).bbs_ops).begin_manifest.unwrap_unchecked()(sink);
}

/// Process some of the manifest contents.
///
/// ```c
/// static inline void
/// bbsink_manifest_contents(bbsink *sink, size_t len)
/// {
///     Assert(sink != NULL);
///
///     /* See comments in bbsink_archive_contents. */
///     Assert(len > 0 && len <= sink->bbs_buffer_length);
///
///     sink->bbs_ops->manifest_contents(sink, len);
/// }
/// ```
#[inline(always)]
pub unsafe fn bbsink_manifest_contents(sink: *mut bbsink, len: usize) {
    Assert!(!sink.is_null());

    /* See comments in bbsink_archive_contents. */
    Assert!(len > 0 && len <= (*sink).bbs_buffer_length);

    (*(*sink).bbs_ops).manifest_contents.unwrap_unchecked()(sink, len);
}

/// Finish the backup manifest.
///
/// ```c
/// static inline void
/// bbsink_end_manifest(bbsink *sink)
/// {
///     Assert(sink != NULL);
///
///     sink->bbs_ops->end_manifest(sink);
/// }
/// ```
#[inline(always)]
pub unsafe fn bbsink_end_manifest(sink: *mut bbsink) {
    Assert!(!sink.is_null());

    (*(*sink).bbs_ops).end_manifest.unwrap_unchecked()(sink);
}

/// Finish a backup.
///
/// ```c
/// static inline void
/// bbsink_end_backup(bbsink *sink, XLogRecPtr endptr, TimeLineID endtli)
/// {
///     Assert(sink != NULL);
///     Assert(sink->bbs_state->tablespace_num == list_length(sink->bbs_state->tablespaces));
///
///     sink->bbs_ops->end_backup(sink, endptr, endtli);
/// }
/// ```
#[inline(always)]
pub unsafe fn bbsink_end_backup(sink: *mut bbsink, endptr: XLogRecPtr, endtli: TimeLineID) {
    Assert!(!sink.is_null());
    Assert!((*(*sink).bbs_state).tablespace_num == list_length((*(*sink).bbs_state).tablespaces));

    (*(*sink).bbs_ops).end_backup.unwrap_unchecked()(sink, endptr, endtli);
}

/// Release resources before destruction.
///
/// ```c
/// static inline void
/// bbsink_cleanup(bbsink *sink)
/// {
///     Assert(sink != NULL);
///
///     sink->bbs_ops->cleanup(sink);
/// }
/// ```
#[inline(always)]
pub unsafe fn bbsink_cleanup(sink: *mut bbsink) {
    Assert!(!sink.is_null());

    (*(*sink).bbs_ops).cleanup.unwrap_unchecked()(sink);
}

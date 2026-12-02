//! Twins of the static data, macros and inline functions in
//! src/include/utils/pgstat_internal.h.

use core::ffi::*;
use core::ptr::{read_volatile, write_volatile};

use crate::*;

/// ```c
/// static const char *const slru_names[] = {
///     "commit_timestamp",
///     "multixact_member",
///     "multixact_offset",
///     "notify",
///     "serializable",
///     "subtransaction",
///     "transaction",
///     "other"                     /* has to be last */
/// };
/// ```
///
/// A static array of the header, so each C file including it has its own
/// copy, and there is no external symbol to bind to; it is in BLOCKLIST in
/// build.rs.  A Rust static must be Sync, which a raw
/// pointer is not, so the elements are `&CStr`; a use of `slru_names[i]` is
/// written `slru_names[i].as_ptr()`.
pub static slru_names: [&CStr; 8] = [
    c"commit_timestamp",
    c"multixact_member",
    c"multixact_offset",
    c"notify",
    c"serializable",
    c"subtransaction",
    c"transaction",
    c"other", /* has to be last */
];

/// `#define SLRU_NUM_ELEMENTS lengthof(slru_names)`
///
/// lengthof() is `(sizeof (array) / sizeof ((array)[0]))`, a size_t (usize), which
/// bindgen would make an i32; it is in BLOCKLIST in build.rs.
pub const SLRU_NUM_ELEMENTS: usize = slru_names.len();

/* The header's arrays of SLRU_NUM_ELEMENTS elements have the same length. */
const _: () = {
    #[allow(dead_code)]
    fn check(s: PgStatShared_SLRU) {
        let _: [PgStat_SLRUStats; SLRU_NUM_ELEMENTS] = s.stats;
    }
};

/// ```c
/// #ifdef USE_ASSERT_CHECKING
/// extern void pgstat_assert_is_up(void);
/// #else
/// #define pgstat_assert_is_up() ((void)true)
/// #endif
/// ```
///
/// Without assertions, a macro that does nothing; with them, the function
/// of pgstat.c, which bindgen declares.
#[cfg(not(USE_ASSERT_CHECKING))]
#[inline(always)]
pub fn pgstat_assert_is_up() {}

/*
 * Helpers for changecount manipulation. See comments around struct
 * PgBackendStatus for details.
 */

/// ```c
/// static inline void
/// pgstat_begin_changecount_write(uint32 *cc)
/// {
///     Assert((*cc & 1) == 0);
///
///     START_CRIT_SECTION();
///     (*cc)++;
///     pg_write_barrier();
/// }
/// ```
///
/// `*cc` is in shared memory, read concurrently by other processes; the
/// loads and stores are volatile so that each happens where the C's does,
/// between the barriers.
#[inline(always)]
pub unsafe fn pgstat_begin_changecount_write(cc: *mut uint32) {
    Assert!((read_volatile(cc) & 1) == 0);

    START_CRIT_SECTION();
    write_volatile(cc, read_volatile(cc).wrapping_add(1));
    pg_write_barrier();
}

/// ```c
/// static inline void
/// pgstat_end_changecount_write(uint32 *cc)
/// {
///     Assert((*cc & 1) == 1);
///
///     pg_write_barrier();
///
///     (*cc)++;
///
///     END_CRIT_SECTION();
/// }
/// ```
#[inline(always)]
pub unsafe fn pgstat_end_changecount_write(cc: *mut uint32) {
    Assert!((read_volatile(cc) & 1) == 1);

    pg_write_barrier();

    write_volatile(cc, read_volatile(cc).wrapping_add(1));

    END_CRIT_SECTION();
}

/// ```c
/// static inline uint32
/// pgstat_begin_changecount_read(uint32 *cc)
/// {
///     uint32      before_cc = *cc;
///
///     CHECK_FOR_INTERRUPTS();
///
///     pg_read_barrier();
///
///     return before_cc;
/// }
/// ```
#[inline(always)]
pub unsafe fn pgstat_begin_changecount_read(cc: *mut uint32) -> uint32 {
    let before_cc: uint32 = read_volatile(cc);

    CHECK_FOR_INTERRUPTS();

    pg_read_barrier();

    before_cc
}

/// Returns true if the read succeeded, false if it needs to be repeated.
///
/// ```c
/// static inline bool
/// pgstat_end_changecount_read(uint32 *cc, uint32 before_cc)
/// {
///     uint32      after_cc;
///
///     pg_read_barrier();
///
///     after_cc = *cc;
///
///     /* was a write in progress when we started? */
///     if (before_cc & 1)
///         return false;
///
///     /* did writes start and complete while we read? */
///     return before_cc == after_cc;
/// }
/// ```
#[inline(always)]
pub unsafe fn pgstat_end_changecount_read(cc: *mut uint32, before_cc: uint32) -> bool {
    let after_cc: uint32;

    pg_read_barrier();

    after_cc = read_volatile(cc);

    /* was a write in progress when we started? */
    if before_cc & 1 != 0 {
        return false;
    }

    /* did writes start and complete while we read? */
    before_cc == after_cc
}

/// helper function for PgStat_KindInfo->snapshot_cb
/// PgStat_KindInfo->reset_all_cb callbacks.
///
/// Copies out the specified memory area following change-count protocol.
///
/// ```c
/// static inline void
/// pgstat_copy_changecounted_stats(void *dst, void *src, size_t len,
///                                 uint32 *cc)
/// {
///     uint32      cc_before;
///
///     do
///     {
///         cc_before = pgstat_begin_changecount_read(cc);
///
///         memcpy(dst, src, len);
///     }
///     while (!pgstat_end_changecount_read(cc, cc_before));
/// }
/// ```
#[inline(always)]
pub unsafe fn pgstat_copy_changecounted_stats<D, S>(
    dst: *mut D,
    src: *mut S,
    len: usize,
    cc: *mut uint32,
) {
    let mut cc_before: uint32;

    loop {
        cc_before = pgstat_begin_changecount_read(cc);

        crate::libc::memcpy(dst as *mut c_void, src as *const c_void, len);

        if pgstat_end_changecount_read(cc, cc_before) {
            break;
        }
    }
}

/* helpers for dshash / simplehash hashtables */

/// ```c
/// static inline int
/// pgstat_cmp_hash_key(const void *a, const void *b, size_t size, void *arg)
/// {
///     Assert(size == sizeof(PgStat_HashKey) && arg == NULL);
///     return memcmp(a, b, sizeof(PgStat_HashKey));
/// }
/// ```
#[inline(always)]
pub unsafe extern "C" fn pgstat_cmp_hash_key(
    a: *const c_void,
    b: *const c_void,
    size: usize,
    arg: *mut c_void,
) -> c_int {
    Assert!(size == core::mem::size_of::<PgStat_HashKey>() && arg.is_null());
    crate::libc::memcmp(a, b, core::mem::size_of::<PgStat_HashKey>() as _)
}

/// ```c
/// static inline uint32
/// pgstat_hash_hash_key(const void *d, size_t size, void *arg)
/// {
///     const char *key = (const char *) d;
///
///     Assert(size == sizeof(PgStat_HashKey) && arg == NULL);
///     return fasthash32(key, size, 0);
/// }
/// ```
#[inline(always)]
pub unsafe extern "C" fn pgstat_hash_hash_key(
    d: *const c_void,
    size: usize,
    arg: *mut c_void,
) -> uint32 {
    let key: *const c_char = d.cast::<c_char>();

    Assert!(size == core::mem::size_of::<PgStat_HashKey>() && arg.is_null());
    fasthash32(key, size, 0)
}

/*
 * The length of the data portion of a shared memory stats entry (i.e. without
 * transient data such as refcounts, lwlocks, ...).
 */
/// ```c
/// static inline size_t
/// pgstat_get_entry_len(PgStat_Kind kind)
/// {
///     return pgstat_get_kind_info(kind)->shared_data_len;
/// }
/// ```
#[inline(always)]
pub unsafe fn pgstat_get_entry_len(kind: PgStat_Kind) -> usize {
    (*pgstat_get_kind_info(kind)).shared_data_len as usize
}

/*
 * Returns a pointer to the data portion of a shared memory stats entry.
 */
/// ```c
/// static inline void *
/// pgstat_get_entry_data(PgStat_Kind kind, PgStatShared_Common *entry)
/// {
///     size_t      off = pgstat_get_kind_info(kind)->shared_data_off;
///
///     Assert(off != 0 && off < PG_UINT32_MAX);
///
///     return ((char *) (entry)) + off;
/// }
/// ```
#[inline(always)]
pub unsafe fn pgstat_get_entry_data(
    kind: PgStat_Kind,
    entry: *mut PgStatShared_Common,
) -> *mut c_void {
    let off: usize = (*pgstat_get_kind_info(kind)).shared_data_off as usize;

    Assert!(off != 0 && off < PG_UINT32_MAX as usize);

    entry.cast::<c_char>().add(off).cast::<c_void>()
}

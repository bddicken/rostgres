//! Twins of the macros and static inline functions in
//! src/include/storage/buf_internals.h.
//!
//! The constants defined with UINT64CONST are uint64 in the C; bindgen gives
//! them i32 or i64, so each has a typed twin here and its name in BLOCKLIST.
//! The constants defined as plain ints (BUF_REFCOUNT_ONE,
//! BUF_USAGECOUNT_SHIFT, BUF_FLAG_SHIFT, BM_LOCK_SHIFT, BM_MAX_USAGE_COUNT
//! and the *_BITS) come from the bindings as i32, which is their C type.

use core::ffi::*;

use crate::*;

/* refcount related definitions */

/// ```c
/// #define BUF_REFCOUNT_MASK \
///     ((UINT64CONST(1) << BUF_REFCOUNT_BITS) - 1)
/// ```
pub const BUF_REFCOUNT_MASK: uint64 = (1u64 << BUF_REFCOUNT_BITS) - 1;

/* usage count related definitions */

/// ```c
/// #define BUF_USAGECOUNT_MASK \
///     (((UINT64CONST(1) << BUF_USAGECOUNT_BITS) - 1) << (BUF_USAGECOUNT_SHIFT))
/// ```
pub const BUF_USAGECOUNT_MASK: uint64 = ((1u64 << BUF_USAGECOUNT_BITS) - 1) << BUF_USAGECOUNT_SHIFT;

/// ```c
/// #define BUF_USAGECOUNT_ONE \
///     (UINT64CONST(1) << BUF_REFCOUNT_BITS)
/// ```
pub const BUF_USAGECOUNT_ONE: uint64 = 1u64 << BUF_REFCOUNT_BITS;

/* flags related definitions */

/// ```c
/// #define BUF_FLAG_MASK \
///     (((UINT64CONST(1) << BUF_FLAG_BITS) - 1) << BUF_FLAG_SHIFT)
/// ```
pub const BUF_FLAG_MASK: uint64 = ((1u64 << BUF_FLAG_BITS) - 1) << BUF_FLAG_SHIFT;

/* lock state related definitions */

/// ```c
/// #define BM_LOCK_VAL_SHARED \
///     (UINT64CONST(1) << (BM_LOCK_SHIFT))
/// ```
pub const BM_LOCK_VAL_SHARED: uint64 = 1u64 << BM_LOCK_SHIFT;

/// ```c
/// #define BM_LOCK_VAL_SHARE_EXCLUSIVE \
///     (UINT64CONST(1) << (BM_LOCK_SHIFT + MAX_BACKENDS_BITS))
/// ```
pub const BM_LOCK_VAL_SHARE_EXCLUSIVE: uint64 = 1u64 << (BM_LOCK_SHIFT + MAX_BACKENDS_BITS);

/// ```c
/// #define BM_LOCK_VAL_EXCLUSIVE \
///     (UINT64CONST(1) << (BM_LOCK_SHIFT + MAX_BACKENDS_BITS + 1))
/// ```
pub const BM_LOCK_VAL_EXCLUSIVE: uint64 = 1u64 << (BM_LOCK_SHIFT + MAX_BACKENDS_BITS + 1);

/// ```c
/// #define BM_LOCK_MASK \
///     ((((uint64) MAX_BACKENDS) << BM_LOCK_SHIFT) | BM_LOCK_VAL_SHARE_EXCLUSIVE | BM_LOCK_VAL_EXCLUSIVE)
/// ```
pub const BM_LOCK_MASK: uint64 = ((MAX_BACKENDS as uint64) << BM_LOCK_SHIFT)
    | BM_LOCK_VAL_SHARE_EXCLUSIVE
    | BM_LOCK_VAL_EXCLUSIVE;

/* Get refcount and usagecount from buffer state */

/// ```c
/// #define BUF_STATE_GET_REFCOUNT(state) \
///     ((uint32)((state) & BUF_REFCOUNT_MASK))
/// ```
///
/// Every caller passes a uint64 buffer state.
#[inline(always)]
pub const fn BUF_STATE_GET_REFCOUNT(state: uint64) -> uint32 {
    (state & BUF_REFCOUNT_MASK) as uint32
}

/// ```c
/// #define BUF_STATE_GET_USAGECOUNT(state) \
///     ((uint32)(((state) & BUF_USAGECOUNT_MASK) >> BUF_USAGECOUNT_SHIFT))
/// ```
///
/// Every caller passes a uint64 buffer state.
#[inline(always)]
pub const fn BUF_STATE_GET_USAGECOUNT(state: uint64) -> uint32 {
    ((state & BUF_USAGECOUNT_MASK) >> BUF_USAGECOUNT_SHIFT) as uint32
}

/*
 * Flags for buffer descriptors
 *
 * Note: BM_TAG_VALID essentially means that there is a buffer hashtable
 * entry associated with the buffer's tag.
 */

/// ```c
/// #define BUF_DEFINE_FLAG(flagno) \
///     (UINT64CONST(1) << (BUF_FLAG_SHIFT + (flagno)))
/// ```
///
/// The header applies it to int constants only.
#[inline(always)]
pub const fn BUF_DEFINE_FLAG(flagno: c_int) -> uint64 {
    1u64 << (BUF_FLAG_SHIFT + flagno)
}

/* buffer header is locked */
/// `#define BM_LOCKED BUF_DEFINE_FLAG( 0)`
pub const BM_LOCKED: uint64 = BUF_DEFINE_FLAG(0);
/* data needs writing */
/// `#define BM_DIRTY BUF_DEFINE_FLAG( 1)`
pub const BM_DIRTY: uint64 = BUF_DEFINE_FLAG(1);
/* data is valid */
/// `#define BM_VALID BUF_DEFINE_FLAG( 2)`
pub const BM_VALID: uint64 = BUF_DEFINE_FLAG(2);
/* tag is assigned */
/// `#define BM_TAG_VALID BUF_DEFINE_FLAG( 3)`
pub const BM_TAG_VALID: uint64 = BUF_DEFINE_FLAG(3);
/* read or write in progress */
/// `#define BM_IO_IN_PROGRESS BUF_DEFINE_FLAG( 4)`
pub const BM_IO_IN_PROGRESS: uint64 = BUF_DEFINE_FLAG(4);
/* previous I/O failed */
/// `#define BM_IO_ERROR BUF_DEFINE_FLAG( 5)`
pub const BM_IO_ERROR: uint64 = BUF_DEFINE_FLAG(5);
/* flag bit 6 is not used anymore */
/* have waiter for sole pin */
/// `#define BM_PIN_COUNT_WAITER BUF_DEFINE_FLAG( 7)`
pub const BM_PIN_COUNT_WAITER: uint64 = BUF_DEFINE_FLAG(7);
/* must write for checkpoint */
/// `#define BM_CHECKPOINT_NEEDED BUF_DEFINE_FLAG( 8)`
pub const BM_CHECKPOINT_NEEDED: uint64 = BUF_DEFINE_FLAG(8);
/* permanent buffer (not unlogged, or init fork) */
/// `#define BM_PERMANENT BUF_DEFINE_FLAG( 9)`
pub const BM_PERMANENT: uint64 = BUF_DEFINE_FLAG(9);
/* content lock has waiters */
/// `#define BM_LOCK_HAS_WAITERS BUF_DEFINE_FLAG(10)`
pub const BM_LOCK_HAS_WAITERS: uint64 = BUF_DEFINE_FLAG(10);
/* waiter for content lock has been signalled but not yet run */
/// `#define BM_LOCK_WAKE_IN_PROGRESS BUF_DEFINE_FLAG(11)`
pub const BM_LOCK_WAKE_IN_PROGRESS: uint64 = BUF_DEFINE_FLAG(11);

/* the values bindgen computed for the untyped forms */
const _: () = assert!(BUF_REFCOUNT_MASK == 262143);
const _: () = assert!(BUF_USAGECOUNT_MASK == 3932160);
const _: () = assert!(BUF_USAGECOUNT_ONE == 262144);
const _: () = assert!(BUF_FLAG_MASK == 17175674880);
const _: () = assert!(BM_LOCK_VAL_SHARED == 17179869184);
const _: () = assert!(BM_LOCK_VAL_SHARE_EXCLUSIVE == 4503599627370496);
const _: () = assert!(BM_LOCK_VAL_EXCLUSIVE == 9007199254740992);
const _: () = assert!(BM_LOCK_MASK == 18014381329612800);
const _: () = assert!(BM_LOCKED == 4194304);
const _: () = assert!(BM_LOCK_WAKE_IN_PROGRESS == 8589934592);

/// ```c
/// static inline RelFileNumber
/// BufTagGetRelNumber(const BufferTag *tag)
/// {
///     return tag->relNumber;
/// }
/// ```
#[inline(always)]
pub unsafe fn BufTagGetRelNumber(tag: *const BufferTag) -> RelFileNumber {
    (*tag).relNumber
}

/// ```c
/// static inline ForkNumber
/// BufTagGetForkNum(const BufferTag *tag)
/// {
///     return tag->forkNum;
/// }
/// ```
#[inline(always)]
pub unsafe fn BufTagGetForkNum(tag: *const BufferTag) -> ForkNumber {
    (*tag).forkNum
}

/// ```c
/// static inline void
/// BufTagSetRelForkDetails(BufferTag *tag, RelFileNumber relnumber,
///                         ForkNumber forknum)
/// {
///     tag->relNumber = relnumber;
///     tag->forkNum = forknum;
/// }
/// ```
#[inline(always)]
pub unsafe fn BufTagSetRelForkDetails(
    tag: *mut BufferTag,
    relnumber: RelFileNumber,
    forknum: ForkNumber,
) {
    (*tag).relNumber = relnumber;
    (*tag).forkNum = forknum;
}

/// ```c
/// static inline RelFileLocator
/// BufTagGetRelFileLocator(const BufferTag *tag)
/// {
///     RelFileLocator rlocator;
///
///     rlocator.spcOid = tag->spcOid;
///     rlocator.dbOid = tag->dbOid;
///     rlocator.relNumber = BufTagGetRelNumber(tag);
///
///     return rlocator;
/// }
/// ```
#[inline(always)]
pub unsafe fn BufTagGetRelFileLocator(tag: *const BufferTag) -> RelFileLocator {
    let mut rlocator: RelFileLocator = core::mem::zeroed(); /* uninitialized in the C */

    rlocator.spcOid = (*tag).spcOid;
    rlocator.dbOid = (*tag).dbOid;
    rlocator.relNumber = BufTagGetRelNumber(tag);

    rlocator
}

/// ```c
/// static inline void
/// ClearBufferTag(BufferTag *tag)
/// {
///     tag->spcOid = InvalidOid;
///     tag->dbOid = InvalidOid;
///     BufTagSetRelForkDetails(tag, InvalidRelFileNumber, InvalidForkNumber);
///     tag->blockNum = InvalidBlockNumber;
/// }
/// ```
#[inline(always)]
pub unsafe fn ClearBufferTag(tag: *mut BufferTag) {
    (*tag).spcOid = InvalidOid;
    (*tag).dbOid = InvalidOid;
    BufTagSetRelForkDetails(tag, InvalidRelFileNumber, InvalidForkNumber);
    (*tag).blockNum = InvalidBlockNumber;
}

/// ```c
/// static inline void
/// InitBufferTag(BufferTag *tag, const RelFileLocator *rlocator,
///               ForkNumber forkNum, BlockNumber blockNum)
/// {
///     tag->spcOid = rlocator->spcOid;
///     tag->dbOid = rlocator->dbOid;
///     BufTagSetRelForkDetails(tag, rlocator->relNumber, forkNum);
///     tag->blockNum = blockNum;
/// }
/// ```
#[inline(always)]
pub unsafe fn InitBufferTag(
    tag: *mut BufferTag,
    rlocator: *const RelFileLocator,
    forkNum: ForkNumber,
    blockNum: BlockNumber,
) {
    (*tag).spcOid = (*rlocator).spcOid;
    (*tag).dbOid = (*rlocator).dbOid;
    BufTagSetRelForkDetails(tag, (*rlocator).relNumber, forkNum);
    (*tag).blockNum = blockNum;
}

/// ```c
/// static inline bool
/// BufferTagsEqual(const BufferTag *tag1, const BufferTag *tag2)
/// {
///     return (tag1->spcOid == tag2->spcOid) &&
///         (tag1->dbOid == tag2->dbOid) &&
///         (tag1->relNumber == tag2->relNumber) &&
///         (tag1->blockNum == tag2->blockNum) &&
///         (tag1->forkNum == tag2->forkNum);
/// }
/// ```
#[inline(always)]
pub unsafe fn BufferTagsEqual(tag1: *const BufferTag, tag2: *const BufferTag) -> bool {
    ((*tag1).spcOid == (*tag2).spcOid)
        && ((*tag1).dbOid == (*tag2).dbOid)
        && ((*tag1).relNumber == (*tag2).relNumber)
        && ((*tag1).blockNum == (*tag2).blockNum)
        && ((*tag1).forkNum == (*tag2).forkNum)
}

/// ```c
/// static inline bool
/// BufTagMatchesRelFileLocator(const BufferTag *tag,
///                             const RelFileLocator *rlocator)
/// {
///     return (tag->spcOid == rlocator->spcOid) &&
///         (tag->dbOid == rlocator->dbOid) &&
///         (BufTagGetRelNumber(tag) == rlocator->relNumber);
/// }
/// ```
#[inline(always)]
pub unsafe fn BufTagMatchesRelFileLocator(
    tag: *const BufferTag,
    rlocator: *const RelFileLocator,
) -> bool {
    ((*tag).spcOid == (*rlocator).spcOid)
        && ((*tag).dbOid == (*rlocator).dbOid)
        && (BufTagGetRelNumber(tag) == (*rlocator).relNumber)
}

/// The shared buffer mapping table is partitioned to reduce contention.
/// To determine which partition lock a given tag requires, compute the tag's
/// hash code with BufTableHashCode(), then apply BufMappingPartitionLock().
/// NB: NUM_BUFFER_PARTITIONS must be a power of 2!
///
/// ```c
/// static inline uint32
/// BufTableHashPartition(uint32 hashcode)
/// {
///     return hashcode % NUM_BUFFER_PARTITIONS;
/// }
/// ```
///
/// NUM_BUFFER_PARTITIONS (an int, 128) is converted to uint32.
#[inline(always)]
pub const fn BufTableHashPartition(hashcode: uint32) -> uint32 {
    hashcode % NUM_BUFFER_PARTITIONS as uint32
}

/// ```c
/// static inline LWLock *
/// BufMappingPartitionLock(uint32 hashcode)
/// {
///     return &MainLWLockArray[BUFFER_MAPPING_LWLOCK_OFFSET +
///                             BufTableHashPartition(hashcode)].lock;
/// }
/// ```
///
/// The index is computed in uint32 (the int offset is converted); it is
/// below BUFFER_MAPPING_LWLOCK_OFFSET + NUM_BUFFER_PARTITIONS.
#[inline(always)]
pub unsafe fn BufMappingPartitionLock(hashcode: uint32) -> *mut LWLock {
    &raw mut (*MainLWLockArray
        .add((BUFFER_MAPPING_LWLOCK_OFFSET as uint32 + BufTableHashPartition(hashcode)) as usize))
    .lock
}

/// ```c
/// static inline LWLock *
/// BufMappingPartitionLockByIndex(uint32 index)
/// {
///     return &MainLWLockArray[BUFFER_MAPPING_LWLOCK_OFFSET + index].lock;
/// }
/// ```
///
/// The index is computed in uint32, as in the C, wrapping as it does.
#[inline(always)]
pub unsafe fn BufMappingPartitionLockByIndex(index: uint32) -> *mut LWLock {
    &raw mut (*MainLWLockArray
        .add((BUFFER_MAPPING_LWLOCK_OFFSET as uint32).wrapping_add(index) as usize))
    .lock
}

/// ```c
/// static inline BufferDesc *
/// GetBufferDescriptor(uint32 id)
/// {
///     return &(BufferDescriptors[id]).bufferdesc;
/// }
/// ```
#[inline(always)]
pub unsafe fn GetBufferDescriptor(id: uint32) -> *mut BufferDesc {
    &raw mut (*BufferDescriptors.add(id as usize)).bufferdesc
}

/// ```c
/// static inline BufferDesc *
/// GetLocalBufferDescriptor(uint32 id)
/// {
///     return &LocalBufferDescriptors[id];
/// }
/// ```
#[inline(always)]
pub unsafe fn GetLocalBufferDescriptor(id: uint32) -> *mut BufferDesc {
    LocalBufferDescriptors.add(id as usize)
}

/// ```c
/// static inline Buffer
/// BufferDescriptorGetBuffer(const BufferDesc *bdesc)
/// {
///     return (Buffer) (bdesc->buf_id + 1);
/// }
/// ```
///
/// The sum is computed in int, wrapping as -fwrapv does.
#[inline(always)]
pub unsafe fn BufferDescriptorGetBuffer(bdesc: *const BufferDesc) -> Buffer {
    (*bdesc).buf_id.wrapping_add(1) as Buffer
}

/// ```c
/// static inline ConditionVariable *
/// BufferDescriptorGetIOCV(const BufferDesc *bdesc)
/// {
///     return &(BufferIOCVArray[bdesc->buf_id]).cv;
/// }
/// ```
#[inline(always)]
pub unsafe fn BufferDescriptorGetIOCV(bdesc: *const BufferDesc) -> *mut ConditionVariable {
    &raw mut (*BufferIOCVArray.offset((*bdesc).buf_id as isize)).cv
}

/// Unlock the buffer header.
///
/// This can only be used if the caller did not modify BufferDesc.state. To
/// set/unset flag bits or change the refcount use UnlockBufHdrExt().
///
/// ```c
/// static inline void
/// UnlockBufHdr(BufferDesc *desc)
/// {
///     Assert(pg_atomic_read_u64(&desc->state) & BM_LOCKED);
///
///     pg_atomic_fetch_sub_u64(&desc->state, BM_LOCKED);
/// }
/// ```
///
/// BM_LOCKED (a uint64) is converted to the parameter's int64.
#[inline(always)]
pub unsafe fn UnlockBufHdr(desc: *mut BufferDesc) {
    Assert!((pg_atomic_read_u64(&raw mut (*desc).state) & BM_LOCKED) != 0);

    pg_atomic_fetch_sub_u64(&raw mut (*desc).state, BM_LOCKED as int64);
}

/// Unlock the buffer header, while atomically unsetting the ones in
/// unset_bits, adding the flags in set_bits, and changing the refcount by
/// refcount_change. If a flag is both cleared and added, it will end up being
/// set.
///
/// Note that this approach would not trivially work for usagecount, since we
/// need to cap the usagecount at BM_MAX_USAGE_COUNT.
///
/// ```c
/// static inline uint64
/// UnlockBufHdrExt(BufferDesc *desc, uint64 old_buf_state,
///                 uint64 set_bits, uint64 unset_bits,
///                 int refcount_change)
/// {
///     for (;;)
///     {
///         uint64      buf_state = old_buf_state;
///
///         Assert(buf_state & BM_LOCKED);
///
///         /*
///          * Set bits after clearing bits, so that a cleared and re-added flag
///          * survives.
///          */
///         buf_state &= ~unset_bits;
///         buf_state |= set_bits;
///         buf_state &= ~BM_LOCKED;
///
///         if (refcount_change != 0)
///             buf_state += BUF_REFCOUNT_ONE * refcount_change;
///
///         if (pg_atomic_compare_exchange_u64(&desc->state, &old_buf_state,
///                                            buf_state))
///         {
///             return old_buf_state;
///         }
///     }
/// }
/// ```
///
/// `BUF_REFCOUNT_ONE * refcount_change` is an int, converted (sign-extended)
/// to uint64 for the addition, which wraps as the C's unsigned addition
/// does.
#[inline(always)]
pub unsafe fn UnlockBufHdrExt(
    desc: *mut BufferDesc,
    mut old_buf_state: uint64,
    set_bits: uint64,
    unset_bits: uint64,
    refcount_change: c_int,
) -> uint64 {
    loop {
        let mut buf_state: uint64 = old_buf_state;

        Assert!((buf_state & BM_LOCKED) != 0);

        /*
         * Set bits after clearing bits, so that a cleared and re-added flag
         * survives.
         */
        buf_state &= !unset_bits;
        buf_state |= set_bits;
        buf_state &= !BM_LOCKED;

        if refcount_change != 0 {
            buf_state =
                buf_state.wrapping_add(BUF_REFCOUNT_ONE.wrapping_mul(refcount_change) as uint64);
        }

        if pg_atomic_compare_exchange_u64(&raw mut (*desc).state, &raw mut old_buf_state, buf_state)
        {
            return old_buf_state;
        }
    }
}

/* Convenience wrappers over ResourceOwnerRemember/Forget */

/// ```c
/// static inline void
/// ResourceOwnerRememberBuffer(ResourceOwner owner, Buffer buffer)
/// {
///     ResourceOwnerRemember(owner, Int32GetDatum(buffer), &buffer_resowner_desc);
/// }
/// ```
#[inline(always)]
pub unsafe fn ResourceOwnerRememberBuffer(owner: ResourceOwner, buffer: Buffer) {
    ResourceOwnerRemember(
        owner,
        Int32GetDatum(buffer),
        &raw const buffer_resowner_desc,
    );
}

/// ```c
/// static inline void
/// ResourceOwnerForgetBuffer(ResourceOwner owner, Buffer buffer)
/// {
///     ResourceOwnerForget(owner, Int32GetDatum(buffer), &buffer_resowner_desc);
/// }
/// ```
#[inline(always)]
pub unsafe fn ResourceOwnerForgetBuffer(owner: ResourceOwner, buffer: Buffer) {
    ResourceOwnerForget(
        owner,
        Int32GetDatum(buffer),
        &raw const buffer_resowner_desc,
    );
}

/// ```c
/// static inline void
/// ResourceOwnerRememberBufferIO(ResourceOwner owner, Buffer buffer)
/// {
///     ResourceOwnerRemember(owner, Int32GetDatum(buffer), &buffer_io_resowner_desc);
/// }
/// ```
#[inline(always)]
pub unsafe fn ResourceOwnerRememberBufferIO(owner: ResourceOwner, buffer: Buffer) {
    ResourceOwnerRemember(
        owner,
        Int32GetDatum(buffer),
        &raw const buffer_io_resowner_desc,
    );
}

/// ```c
/// static inline void
/// ResourceOwnerForgetBufferIO(ResourceOwner owner, Buffer buffer)
/// {
///     ResourceOwnerForget(owner, Int32GetDatum(buffer), &buffer_io_resowner_desc);
/// }
/// ```
#[inline(always)]
pub unsafe fn ResourceOwnerForgetBufferIO(owner: ResourceOwner, buffer: Buffer) {
    ResourceOwnerForget(
        owner,
        Int32GetDatum(buffer),
        &raw const buffer_io_resowner_desc,
    );
}

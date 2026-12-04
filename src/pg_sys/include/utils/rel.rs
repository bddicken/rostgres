//! Twins of the macros in src/include/utils/rel.h.

use core::ffi::*;

use crate::*;

/// RelationIsValid
///      True iff relation descriptor is valid.
///
/// `#define RelationIsValid(relation) ((relation) != NULL)`
#[inline(always)]
pub fn RelationIsValid(relation: Relation) -> bool {
    !relation.is_null()
}

/// RelationHasReferenceCountZero
///      True iff relation reference count is zero.
///
/// Note:
///      Assumes relation descriptor is valid.
///
/// ```c
/// #define RelationHasReferenceCountZero(relation) \
///         ((bool)((relation)->rd_refcnt == 0))
/// ```
#[inline(always)]
pub unsafe fn RelationHasReferenceCountZero(relation: Relation) -> bool {
    (*relation).rd_refcnt == 0
}

/// RelationGetRelid
///      Returns the OID of the relation
///
/// `#define RelationGetRelid(relation) ((relation)->rd_id)`
#[inline(always)]
pub unsafe fn RelationGetRelid(relation: Relation) -> Oid {
    (*relation).rd_id
}

/// RelationGetDescr
///      Returns tuple descriptor for a relation.
///
/// `#define RelationGetDescr(relation) ((relation)->rd_att)`
#[inline(always)]
pub unsafe fn RelationGetDescr(relation: Relation) -> TupleDesc {
    (*relation).rd_att
}

/// RelationGetRelationName
///      Returns the rel's name.
///
/// Note that the name is only unique within the containing namespace.
///
/// ```c
/// #define RelationGetRelationName(relation) \
///     (NameStr((relation)->rd_rel->relname))
/// ```
#[inline(always)]
pub unsafe fn RelationGetRelationName(relation: Relation) -> *mut c_char {
    NameStr(&raw const (*(*relation).rd_rel).relname)
}

/// RelationGetNamespace
///      Returns the rel's namespace OID.
///
/// ```c
/// #define RelationGetNamespace(relation) \
///     ((relation)->rd_rel->relnamespace)
/// ```
#[inline(always)]
pub unsafe fn RelationGetNamespace(relation: Relation) -> Oid {
    (*(*relation).rd_rel).relnamespace
}

/// RelationIsPermanent
///      True if relation is permanent.
///
/// ```c
/// #define RelationIsPermanent(relation) \
///     ((relation)->rd_rel->relpersistence == RELPERSISTENCE_PERMANENT)
/// ```
///
/// relpersistence is a char and RELPERSISTENCE_PERMANENT an ASCII character
/// constant, so comparing as char gives the C's answer.
#[inline(always)]
pub unsafe fn RelationIsPermanent(relation: Relation) -> bool {
    (*(*relation).rd_rel).relpersistence == RELPERSISTENCE_PERMANENT as c_char
}

/// RelationGetForm
///      Returns pg_class tuple for a relation.
///
/// `#define RelationGetForm(relation) ((relation)->rd_rel)`
#[inline(always)]
pub unsafe fn RelationGetForm(relation: Relation) -> Form_pg_class {
    (*relation).rd_rel
}

/// RelationIsMapped
///      True if the relation uses the relfilenumber map.  Note multiple eval
///      of argument!
///
/// ```c
/// #define RelationIsMapped(relation) \
///     (RELKIND_HAS_STORAGE((relation)->rd_rel->relkind) && \
///      ((relation)->rd_rel->relfilenode == InvalidRelFileNumber))
/// ```
#[inline(always)]
pub unsafe fn RelationIsMapped(relation: Relation) -> bool {
    RELKIND_HAS_STORAGE((*(*relation).rd_rel).relkind)
        && ((*(*relation).rd_rel).relfilenode == InvalidRelFileNumber)
}

/// RelationGetNumberOfAttributes
///      Returns the total number of attributes in a relation.
///
/// `#define RelationGetNumberOfAttributes(relation) ((relation)->rd_rel->relnatts)`
///
/// relnatts is an int16, the type of the C expression.
#[inline(always)]
pub unsafe fn RelationGetNumberOfAttributes(relation: Relation) -> int16 {
    (*(*relation).rd_rel).relnatts
}

/// IndexRelationGetNumberOfAttributes
///      Returns the number of attributes in an index.
///
/// ```c
/// #define IndexRelationGetNumberOfAttributes(relation) \
///         ((relation)->rd_index->indnatts)
/// ```
///
/// indnatts is an int16, the type of the C expression.
#[inline(always)]
pub unsafe fn IndexRelationGetNumberOfAttributes(relation: Relation) -> int16 {
    (*(*relation).rd_index).indnatts
}

/// IndexRelationGetNumberOfKeyAttributes
///      Returns the number of key attributes in an index.
///
/// ```c
/// #define IndexRelationGetNumberOfKeyAttributes(relation) \
///         ((relation)->rd_index->indnkeyatts)
/// ```
///
/// indnkeyatts is an int16, the type of the C expression.
#[inline(always)]
pub unsafe fn IndexRelationGetNumberOfKeyAttributes(relation: Relation) -> int16 {
    (*(*relation).rd_index).indnkeyatts
}

/// RelationIsUsedAsCatalogTable
///      Returns whether the relation should be treated as a catalog table
///      from the pov of logical decoding.  Note multiple eval of argument!
///
/// ```c
/// #define RelationIsUsedAsCatalogTable(relation) \
///     ((relation)->rd_options && \
///      ((relation)->rd_rel->relkind == RELKIND_RELATION || \
///       (relation)->rd_rel->relkind == RELKIND_MATVIEW) ? \
///      ((StdRdOptions *) (relation)->rd_options)->user_catalog_table : false)
/// ```
#[inline(always)]
pub unsafe fn RelationIsUsedAsCatalogTable(relation: Relation) -> bool {
    if !(*relation).rd_options.is_null()
        && ((*(*relation).rd_rel).relkind == RELKIND_RELATION as c_char
            || (*(*relation).rd_rel).relkind == RELKIND_MATVIEW as c_char)
    {
        (*((*relation).rd_options as *mut StdRdOptions)).user_catalog_table
    } else {
        false
    }
}

/// RelationGetFillFactor
///      Returns the relation's fillfactor.  Note multiple eval of argument!
///
/// ```c
/// #define RelationGetFillFactor(relation, defaultff) \
///     ((relation)->rd_options ? \
///      ((StdRdOptions *) (relation)->rd_options)->fillfactor : (defaultff))
/// ```
///
/// fillfactor is an int; every caller passes an int default.
#[inline(always)]
pub unsafe fn RelationGetFillFactor(relation: Relation, defaultff: c_int) -> c_int {
    if !(*relation).rd_options.is_null() {
        (*((*relation).rd_options as *mut StdRdOptions)).fillfactor
    } else {
        defaultff
    }
}

/// RelationGetParallelWorkers
///      Returns the relation's parallel_workers reloption setting.
///      Note multiple eval of argument!
///
/// ```c
/// #define RelationGetParallelWorkers(relation, defaultpw) \
///     ((relation)->rd_options ? \
///      ((StdRdOptions *) (relation)->rd_options)->parallel_workers : (defaultpw))
/// ```
///
/// parallel_workers is an int; every caller passes an int default.
#[inline(always)]
pub unsafe fn RelationGetParallelWorkers(relation: Relation, defaultpw: c_int) -> c_int {
    if !(*relation).rd_options.is_null() {
        (*((*relation).rd_options as *mut StdRdOptions)).parallel_workers
    } else {
        defaultpw
    }
}

/// RelationIsSecurityView
///      Returns whether the relation is security view, or not.  Note multiple
///      eval of argument!
///
/// ```c
/// #define RelationIsSecurityView(relation) \
///     (AssertMacro(relation->rd_rel->relkind == RELKIND_VIEW), \
///      (relation)->rd_options ? \
///       ((ViewOptions *) (relation)->rd_options)->security_barrier : false)
/// ```
#[inline(always)]
pub unsafe fn RelationIsSecurityView(relation: Relation) -> bool {
    Assert!((*(*relation).rd_rel).relkind == RELKIND_VIEW as c_char);
    if !(*relation).rd_options.is_null() {
        (*((*relation).rd_options as *mut ViewOptions)).security_barrier
    } else {
        false
    }
}

/// RelationHasSecurityInvoker
///      Returns true if the relation has the security_invoker property set.
///      Note multiple eval of argument!
///
/// ```c
/// #define RelationHasSecurityInvoker(relation) \
///     (AssertMacro(relation->rd_rel->relkind == RELKIND_VIEW), \
///      (relation)->rd_options ? \
///       ((ViewOptions *) (relation)->rd_options)->security_invoker : false)
/// ```
#[inline(always)]
pub unsafe fn RelationHasSecurityInvoker(relation: Relation) -> bool {
    Assert!((*(*relation).rd_rel).relkind == RELKIND_VIEW as c_char);
    if !(*relation).rd_options.is_null() {
        (*((*relation).rd_options as *mut ViewOptions)).security_invoker
    } else {
        false
    }
}

/// RelationHasCheckOption
///      Returns true if the relation is a view defined with either the local
///      or the cascaded check option.  Note multiple eval of argument!
///
/// ```c
/// #define RelationHasCheckOption(relation) \
///     (AssertMacro(relation->rd_rel->relkind == RELKIND_VIEW), \
///      (relation)->rd_options && \
///      ((ViewOptions *) (relation)->rd_options)->check_option != \
///      VIEW_OPTION_CHECK_OPTION_NOT_SET)
/// ```
#[inline(always)]
pub unsafe fn RelationHasCheckOption(relation: Relation) -> bool {
    Assert!((*(*relation).rd_rel).relkind == RELKIND_VIEW as c_char);
    !(*relation).rd_options.is_null()
        && (*((*relation).rd_options as *mut ViewOptions)).check_option
            != VIEW_OPTION_CHECK_OPTION_NOT_SET
}

/// RelationHasCascadedCheckOption
///      Returns true if the relation is a view defined with the cascaded check
///      option.  Note multiple eval of argument!
///
/// ```c
/// #define RelationHasCascadedCheckOption(relation) \
///     (AssertMacro(relation->rd_rel->relkind == RELKIND_VIEW), \
///      (relation)->rd_options && \
///      ((ViewOptions *) (relation)->rd_options)->check_option == \
///       VIEW_OPTION_CHECK_OPTION_CASCADED)
/// ```
#[inline(always)]
pub unsafe fn RelationHasCascadedCheckOption(relation: Relation) -> bool {
    Assert!((*(*relation).rd_rel).relkind == RELKIND_VIEW as c_char);
    !(*relation).rd_options.is_null()
        && (*((*relation).rd_options as *mut ViewOptions)).check_option
            == VIEW_OPTION_CHECK_OPTION_CASCADED
}

/// RelationGetSmgr
///      Returns smgr file handle for a relation, opening it if needed.
///
/// Very little code is authorized to touch rel->rd_smgr directly.  Instead
/// use this function to fetch its value.
///
/// ```c
/// static inline SMgrRelation
/// RelationGetSmgr(Relation rel)
/// {
///     if (unlikely(rel->rd_smgr == NULL))
///     {
///         rel->rd_smgr = smgropen(rel->rd_locator, rel->rd_backend);
///         smgrpin(rel->rd_smgr);
///     }
///     return rel->rd_smgr;
/// }
/// ```
#[inline(always)]
pub unsafe fn RelationGetSmgr(rel: Relation) -> SMgrRelation {
    if unlikely((*rel).rd_smgr.is_null()) {
        (*rel).rd_smgr = smgropen((*rel).rd_locator, (*rel).rd_backend);
        smgrpin((*rel).rd_smgr);
    }
    (*rel).rd_smgr
}

/// RelationCloseSmgr
///      Close the relation at the smgr level, if not already done.
///
/// ```c
/// static inline void
/// RelationCloseSmgr(Relation relation)
/// {
///     if (relation->rd_smgr != NULL)
///     {
///         smgrunpin(relation->rd_smgr);
///         smgrclose(relation->rd_smgr);
///         relation->rd_smgr = NULL;
///     }
/// }
/// ```
#[inline(always)]
pub unsafe fn RelationCloseSmgr(relation: Relation) {
    if !(*relation).rd_smgr.is_null() {
        smgrunpin((*relation).rd_smgr);
        smgrclose((*relation).rd_smgr);
        (*relation).rd_smgr = core::ptr::null_mut();
    }
}

/// RelationGetTargetBlock
///      Fetch relation's current insertion target block.
///
/// Returns InvalidBlockNumber if there is no current target block.  Note
/// that the target block status is discarded on any smgr-level invalidation,
/// so there's no need to re-open the smgr handle if it's not currently open.
///
/// ```c
/// #define RelationGetTargetBlock(relation) \
///     ( (relation)->rd_smgr != NULL ? (relation)->rd_smgr->smgr_targblock : InvalidBlockNumber )
/// ```
#[inline(always)]
pub unsafe fn RelationGetTargetBlock(relation: Relation) -> BlockNumber {
    if !(*relation).rd_smgr.is_null() {
        (*(*relation).rd_smgr).smgr_targblock
    } else {
        InvalidBlockNumber
    }
}

/// RelationSetTargetBlock
///      Set relation's current insertion target block.
///
/// ```c
/// #define RelationSetTargetBlock(relation, targblock) \
///     do { \
///         RelationGetSmgr(relation)->smgr_targblock = (targblock); \
///     } while (0)
/// ```
#[inline(always)]
pub unsafe fn RelationSetTargetBlock(relation: Relation, targblock: BlockNumber) {
    (*RelationGetSmgr(relation)).smgr_targblock = targblock;
}

/// RelationNeedsWAL
///      True if relation needs WAL.
///
/// Returns false if wal_level = minimal and this relation is created or
/// truncated in the current transaction.  See "Skipping WAL for New
/// RelFileLocator" in src/backend/access/transam/README.
///
/// ```c
/// #define RelationNeedsWAL(relation)                                      \
///     (RelationIsPermanent(relation) && (XLogIsNeeded() ||                \
///       (relation->rd_createSubid == InvalidSubTransactionId &&           \
///        relation->rd_firstRelfilelocatorSubid == InvalidSubTransactionId)))
/// ```
#[inline(always)]
pub unsafe fn RelationNeedsWAL(relation: Relation) -> bool {
    RelationIsPermanent(relation)
        && (XLogIsNeeded()
            || ((*relation).rd_createSubid == InvalidSubTransactionId
                && (*relation).rd_firstRelfilelocatorSubid == InvalidSubTransactionId))
}

/// RelationUsesLocalBuffers
///      True if relation's pages are stored in local buffers.
///
/// ```c
/// #define RelationUsesLocalBuffers(relation) \
///     ((relation)->rd_rel->relpersistence == RELPERSISTENCE_TEMP)
/// ```
#[inline(always)]
pub unsafe fn RelationUsesLocalBuffers(relation: Relation) -> bool {
    (*(*relation).rd_rel).relpersistence == RELPERSISTENCE_TEMP as c_char
}

/// RELATION_IS_OTHER_TEMP
///      Test for a temporary relation that belongs to some other session.
///
/// ```c
/// #define RELATION_IS_OTHER_TEMP(relation) \
///     ((relation)->rd_rel->relpersistence == RELPERSISTENCE_TEMP && \
///      !(relation)->rd_islocaltemp)
/// ```
#[inline(always)]
pub unsafe fn RELATION_IS_OTHER_TEMP(relation: Relation) -> bool {
    (*(*relation).rd_rel).relpersistence == RELPERSISTENCE_TEMP as c_char
        && !(*relation).rd_islocaltemp
}

/// RelationIsScannable
///      Currently can only be false for a materialized view which has not been
///      populated by its query.  This is likely to get more complicated later,
///      so use a macro which looks like a function.
///
/// `#define RelationIsScannable(relation) ((relation)->rd_rel->relispopulated)`
#[inline(always)]
pub unsafe fn RelationIsScannable(relation: Relation) -> bool {
    (*(*relation).rd_rel).relispopulated
}

/// RelationIsPopulated
///      Currently, we don't physically distinguish the "populated" and
///      "scannable" properties of matviews, but that may change later.
///      Hence, use the appropriate one of these macros in code tests.
///
/// `#define RelationIsPopulated(relation) ((relation)->rd_rel->relispopulated)`
#[inline(always)]
pub unsafe fn RelationIsPopulated(relation: Relation) -> bool {
    (*(*relation).rd_rel).relispopulated
}

/// RelationIsAccessibleInLogicalDecoding
///      True if we need to log enough information to have access via
///      decoding snapshot.
///
/// ```c
/// #define RelationIsAccessibleInLogicalDecoding(relation) \
///     (XLogLogicalInfoActive() && \
///      RelationNeedsWAL(relation) && \
///      (IsCatalogRelation(relation) || RelationIsUsedAsCatalogTable(relation)))
/// ```
#[inline(always)]
pub unsafe fn RelationIsAccessibleInLogicalDecoding(relation: Relation) -> bool {
    XLogLogicalInfoActive()
        && RelationNeedsWAL(relation)
        && (IsCatalogRelation(relation) || RelationIsUsedAsCatalogTable(relation))
}

/// RelationIsLogicallyLogged
///      True if we need to log enough information to extract the data from the
///      WAL stream.
///
/// We don't log information for unlogged tables (since they don't WAL log
/// anyway), for foreign tables (since they don't WAL log, either),
/// and for system tables (their content is hard to make sense of, and
/// it would complicate decoding slightly for little gain). Note that we *do*
/// log information for user defined catalog tables since they presumably are
/// interesting to the user...
///
/// ```c
/// #define RelationIsLogicallyLogged(relation) \
///     (XLogLogicalInfoActive() && \
///      RelationNeedsWAL(relation) && \
///      (relation)->rd_rel->relkind != RELKIND_FOREIGN_TABLE &&    \
///      !IsCatalogRelation(relation))
/// ```
#[inline(always)]
pub unsafe fn RelationIsLogicallyLogged(relation: Relation) -> bool {
    XLogLogicalInfoActive()
        && RelationNeedsWAL(relation)
        && (*(*relation).rd_rel).relkind != RELKIND_FOREIGN_TABLE as c_char
        && !IsCatalogRelation(relation)
}

/// RELATION_IS_LOCAL
///     If a rel is either temp or newly created in the current transaction,
///     it can be assumed to be accessible only to the current backend.
///     This is typically used to decide that we can skip acquiring locks.
///
/// ```c
/// #define RELATION_IS_LOCAL(relation) \
///     ((relation)->rd_islocaltemp || \
///      (relation)->rd_createSubid != InvalidSubTransactionId)
/// ```
#[inline(always)]
pub unsafe fn RELATION_IS_LOCAL(relation: Relation) -> bool {
    (*relation).rd_islocaltemp || (*relation).rd_createSubid != InvalidSubTransactionId
}

/// RelationGetToastTupleTarget
///      Returns the relation's toast_tuple_target.  Note multiple eval of
///      argument!
///
/// ```c
/// #define RelationGetToastTupleTarget(relation, defaulttarg) \
///     ((relation)->rd_options ? \
///      ((StdRdOptions *) (relation)->rd_options)->toast_tuple_target : (defaulttarg))
/// ```
///
/// The only caller (heaptoast.c) passes TOAST_TUPLE_TARGET, a size_t, so the
/// conditional expression has type size_t: the int toast_tuple_target is
/// converted to it.
#[inline(always)]
pub unsafe fn RelationGetToastTupleTarget(relation: Relation, defaulttarg: Size) -> Size {
    if !(*relation).rd_options.is_null() {
        (*((*relation).rd_options as *mut StdRdOptions)).toast_tuple_target as Size
    } else {
        defaulttarg
    }
}

/// RelationGetTargetPageFreeSpace
///      Returns the relation's desired freespace per page in bytes.
///
/// ```c
/// #define RelationGetTargetPageFreeSpace(relation, defaultff) \
///     (BLCKSZ * (100 - RelationGetFillFactor(relation, defaultff)) / 100)
/// ```
///
/// Computed in int; callers convert the result to Size.  The fill factor is
/// 10 to 100 (reloptions), so the product cannot overflow.
#[inline(always)]
pub unsafe fn RelationGetTargetPageFreeSpace(relation: Relation, defaultff: c_int) -> c_int {
    BLCKSZ * (100 - RelationGetFillFactor(relation, defaultff)) / 100
}

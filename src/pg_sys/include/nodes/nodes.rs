//! Twins of the macros in src/include/nodes/nodes.h.

use crate::*;

/// `#define nodeTag(nodeptr) (((const Node*)(nodeptr))->type)`
///
/// The first field of a node of any type is guaranteed to be the NodeTag.
/// Hence the type of any node can be gotten by casting it to Node.
#[inline(always)]
pub unsafe fn nodeTag<T>(nodeptr: *const T) -> NodeTag {
    (*(nodeptr as *const Node)).type_
}

/// `#define IsA(nodeptr,_type_) (nodeTag(nodeptr) == T_##_type_)`
///
/// The C macro pastes `T_` onto the type name.  Rust has no token pasting,
/// so the caller writes the tag out: `IsA(ptr, TriggerData)` becomes
/// `IsA(ptr, T_TriggerData)`.
#[inline(always)]
pub unsafe fn IsA<T>(nodeptr: *const T, tag: NodeTag) -> bool {
    nodeTag(nodeptr) == tag
}

/// `#define NodeSetTag(nodeptr,t) (((Node*)(nodeptr))->type = (t))`
///
/// The C expression's value (the tag) is never used by callers; the twin
/// returns it all the same.
#[inline(always)]
pub unsafe fn NodeSetTag<T>(nodeptr: *mut T, t: NodeTag) -> NodeTag {
    (*(nodeptr as *mut Node)).type_ = t;
    t
}

/// castNode(type, ptr) casts ptr to "type *", and if assertions are enabled,
/// verifies that the node has the appropriate type (using its nodeTag()).
///
/// Use an inline function when assertions are enabled, to avoid multiple
/// evaluations of the ptr argument (which could e.g. be a function call).
///
/// ```c
/// #ifdef USE_ASSERT_CHECKING
/// static inline Node *
/// castNodeImpl(NodeTag type, void *ptr)
/// {
///     Assert(ptr == NULL || nodeTag(ptr) == type);
///     return (Node *) ptr;
/// }
/// #define castNode(_type_, nodeptr) ((_type_ *) castNodeImpl(T_##_type_, nodeptr))
/// #else
/// #define castNode(_type_, nodeptr) ((_type_ *) (nodeptr))
/// #endif
/// ```
///
/// The type is the twin's first type parameter and the tag is written out
/// by the caller, as for IsA: `castNode(Float, node)` becomes
/// `castNode::<Float, _>(T_Float, node)`.  Assert! is compiled in exactly
/// when USE_ASSERT_CHECKING is defined, so one body covers both branches.
#[inline(always)]
pub unsafe fn castNode<T, U>(type_: NodeTag, nodeptr: *const U) -> *mut T {
    Assert!(nodeptr.is_null() || nodeTag(nodeptr) == type_);
    nodeptr as *mut T
}

/// newNode -
///   create a new node of the specified size and tag the node with the
///   specified tag.
///
/// !WARNING!: Avoid using newNode directly. You should be using the
///   macro makeNode.  eg. to create a Query node, use makeNode(Query)
///
/// ```c
/// static inline Node *
/// newNode(size_t size, NodeTag tag)
/// {
///     Node       *result;
///
///     Assert(size >= sizeof(Node));   /* need the tag, at least */
///     result = (Node *) palloc0(size);
///     result->type = tag;
///
///     return result;
/// }
/// ```
#[inline(always)]
pub unsafe fn newNode(size: usize, tag: NodeTag) -> *mut Node {
    let result: *mut Node;

    Assert!(size >= core::mem::size_of::<Node>()); /* need the tag, at least */
    result = palloc0(size) as *mut Node;
    (*result).type_ = tag;

    result
}

/// `#define makeNode(_type_) ((_type_ *) newNode(sizeof(_type_),T_##_type_))`
///
/// As for IsA, the caller writes the type as the type parameter and the
/// tag out: `makeNode(Aggref)` becomes `makeNode::<Aggref>(T_Aggref)`.
#[inline(always)]
pub unsafe fn makeNode<T>(tag: NodeTag) -> *mut T {
    newNode(core::mem::size_of::<T>(), tag) as *mut T
}

/// cast result back to argument type, if supported by compiler
///
/// ```c
/// #ifdef HAVE_TYPEOF_UNQUAL
/// #define copyObject(obj) ((typeof_unqual(*(obj)) *) copyObjectImpl(obj))
/// #else
/// #define copyObject(obj) copyObjectImpl(obj)
/// #endif
/// ```
///
/// The two branches differ only in the C type of the result: without
/// typeof_unqual the `void *` is converted to the type of whatever it is
/// assigned to.  The generic twin returns a pointer of the argument's type,
/// which is what both branches give the caller, so it needs no cfg.
#[inline(always)]
pub unsafe fn copyObject<T>(obj: *const T) -> *mut T {
    copyObjectImpl(obj as *const core::ffi::c_void) as *mut T
}

/// Test whether an AggSplit value selects each primitive option:
///
/// `#define DO_AGGSPLIT_COMBINE(as) (((as) & AGGSPLITOP_COMBINE) != 0)`
///
/// The operand is an AggSplit, whose type (an enum with no negative
/// member) is unsigned int; the int constant is converted to it.
#[inline(always)]
pub fn DO_AGGSPLIT_COMBINE(as_: AggSplit) -> bool {
    (as_ & AGGSPLITOP_COMBINE as AggSplit) != 0
}

/// `#define DO_AGGSPLIT_SKIPFINAL(as) (((as) & AGGSPLITOP_SKIPFINAL) != 0)`
#[inline(always)]
pub fn DO_AGGSPLIT_SKIPFINAL(as_: AggSplit) -> bool {
    (as_ & AGGSPLITOP_SKIPFINAL as AggSplit) != 0
}

/// OUTER joins are those for which pushed-down quals must behave differently
/// from the join's own quals.  This is in fact everything except INNER and
/// SEMI joins.
///
/// ```c
/// #define IS_OUTER_JOIN(jointype) \
///     (((1 << (jointype)) & \
///       ((1 << JOIN_LEFT) | \
///        (1 << JOIN_FULL) | \
///        (1 << JOIN_RIGHT) | \
///        (1 << JOIN_ANTI) | \
///        (1 << JOIN_RIGHT_ANTI))) != 0)
/// ```
///
/// The shifts are of the int constant 1, so computed in int, as in C.
#[inline(always)]
pub fn IS_OUTER_JOIN(jointype: JoinType) -> bool {
    ((1 as core::ffi::c_int) << jointype)
        & ((1 << JOIN_LEFT)
            | (1 << JOIN_FULL)
            | (1 << JOIN_RIGHT)
            | (1 << JOIN_ANTI)
            | (1 << JOIN_RIGHT_ANTI))
        != 0
}

/// `#define DO_AGGSPLIT_SERIALIZE(as) (((as) & AGGSPLITOP_SERIALIZE) != 0)`
#[inline(always)]
pub fn DO_AGGSPLIT_SERIALIZE(as_: AggSplit) -> bool {
    (as_ & AGGSPLITOP_SERIALIZE as AggSplit) != 0
}

/// `#define DO_AGGSPLIT_DESERIALIZE(as) (((as) & AGGSPLITOP_DESERIALIZE) != 0)`
#[inline(always)]
pub fn DO_AGGSPLIT_DESERIALIZE(as_: AggSplit) -> bool {
    (as_ & AGGSPLITOP_DESERIALIZE as AggSplit) != 0
}

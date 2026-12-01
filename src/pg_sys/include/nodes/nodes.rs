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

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

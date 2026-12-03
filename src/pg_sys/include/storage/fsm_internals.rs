//! Twins of the macros in src/include/storage/fsm_internals.h.

use core::ffi::*;
use core::mem::offset_of;

use crate::*;

/// Number of non-leaf and leaf nodes, and nodes in total, on an FSM page.
/// These definitions are internal to fsmpage.c.
///
/// ```c
/// #define NodesPerPage (BLCKSZ - MAXALIGN(SizeOfPageHeaderData) - \
///                       offsetof(FSMPageData, fp_nodes))
/// ```
///
/// BLCKSZ (an int) is converted to uintptr_t by the subtraction of
/// MAXALIGN's result; the whole is a size_t.
pub const NodesPerPage: usize =
    (BLCKSZ as usize) - MAXALIGN(SizeOfPageHeaderData) - offset_of!(FSMPageData, fp_nodes);

/// `#define NonLeafNodesPerPage (BLCKSZ / 2 - 1)`
///
/// An int, as bindgen also gives it; repeated here so that the three
/// definitions of the header read together.
const _: () = assert!(NonLeafNodesPerPage == BLCKSZ as c_int / 2 - 1);

/// `#define LeafNodesPerPage (NodesPerPage - NonLeafNodesPerPage)`
///
/// NonLeafNodesPerPage (an int) is converted to size_t.
pub const LeafNodesPerPage: usize = NodesPerPage - NonLeafNodesPerPage as usize;

/// Number of FSM "slots" on a FSM page. This is what should be used
/// outside fsmpage.c.
///
/// `#define SlotsPerFSMPage LeafNodesPerPage`
pub const SlotsPerFSMPage: usize = LeafNodesPerPage;

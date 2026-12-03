//! Twin of src/include/lib/radixtree.h, the template for an adaptive radix
//! tree.
//!
//! The header is a template: a C file #defines RT_PREFIX, RT_VALUE_TYPE and
//! the rest, includes the header, and gets a tree type and its functions,
//! named `<prefix>_create`, `<prefix>_set` and so on.  Here the template is
//! the macro [`radixtree_template!`], which a ported file invokes once per
//! inclusion of the header.  Each invocation generates a module named after
//! RT_PREFIX holding the types and functions of that instantiation, under
//! the names the header gives them before RT_MAKE_NAME pastes the prefix on
//! (`RT_RADIX_TREE`, `RT_CREATE`, `RT_SET`, ...).  The file that
//! instantiates the template writes, for each function it calls, a private
//! function with the C's name that calls the generated one, and a type alias
//! with the C's name for each type it uses:
//!
//! ```ignore
//! radixtree_template! {
//!     RT_PREFIX: local_ts,
//!     RT_SHMEM: no,
//!     RT_VALUE_TYPE: BlocktableEntry,
//!     RT_VARLEN_VALUE_SIZE: BlocktableEntry_RT_VARLEN_VALUE_SIZE,
//!     RT_RUNTIME_EMBEDDABLE_VALUE: yes,
//! }
//! type local_ts_radix_tree = local_ts::RT_RADIX_TREE;
//! unsafe fn local_ts_create(ctx: MemoryContext) -> *mut local_ts_radix_tree {
//!     local_ts::RT_CREATE(ctx)
//! }
//! ```
//!
//! The generated module does `use super::*;`, so RT_VALUE_TYPE and the
//! RT_VARLEN_VALUE_SIZE function are named as the instantiating file names
//! them.  RT_SCOPE, RT_DECLARE and RT_DEFINE have no counterpart: the
//! functions are private to the instantiating file (`pub(super)`), as with
//! `RT_SCOPE static`.
//!
//! The header's `#ifdef RT_SHMEM` blocks are written once each, both
//! branches, through [`__rt_select!`]: `RT_SHMEM: yes` takes the first and
//! `RT_SHMEM: no` the second.  Every other `#if` of the header is carried
//! over as the rules say (`USE_ASSERT_CHECKING` as `if ASSERT_CHECKING`,
//! `USE_NO_SIMD` as the cfgs of port/simd.rs).
//!
//! What is here is what tidstore.c, so far the one instantiation in the
//! backend, needs: a variable-length value (RT_VARLEN_VALUE_SIZE) that may
//! be embedded in a child slot (RT_RUNTIME_EMBEDDABLE_VALUE), in local or in
//! shared memory.  Not here, to be added by the first port that needs them:
//! fixed-size values (no RT_VARLEN_VALUE_SIZE), variable-length values that
//! are never embedded (no RT_RUNTIME_EMBEDDABLE_VALUE), RT_USE_DELETE
//! (RT_DELETE and the remove/shrink functions) and RT_DEBUG (RT_STATS,
//! RT_DUMP_NODE and the statistics counters).  The macro accepts only the
//! configuration it implements, so an instantiation that needs another one
//! fails to compile.
//!
//! Layouts: every struct is `#[repr(C)]` with the C's members in the C's
//! order; the module asserts at compile time the sizes, offsets and
//! fanouts the C compiler gives for a 64-bit build (oracle headers).

/// Chooses between the two branches of an `#ifdef RT_SHMEM` in the template.
#[doc(hidden)]
#[macro_export]
macro_rules! __rt_select {
    (yes, { $($shmem:tt)* }, { $($local:tt)* }) => { $($shmem)* };
    (no, { $($shmem:tt)* }, { $($local:tt)* }) => { $($local)* };
}

/// The template; see the module documentation.
#[macro_export]
macro_rules! radixtree_template {
    (
        RT_PREFIX: $prefix:ident,
        RT_SHMEM: $shmem:tt,
        RT_VALUE_TYPE: $value_type:ty,
        RT_VARLEN_VALUE_SIZE: $varlen_value_size:path,
        RT_RUNTIME_EMBEDDABLE_VALUE: yes $(,)?
    ) => {
        #[allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code, unused_imports)]
        mod $prefix {
            use core::ffi::*;
            use core::mem::{MaybeUninit, offset_of, size_of};
            use core::ptr::null_mut;

            use $crate::libc::{memcpy, memset};
            use $crate::*;

            use super::*;

            /* RT_VALUE_TYPE */
            pub(super) type RT_VALUE_TYPE = $value_type;

            /* The number of bits encoded in one tree level */
            /* #define RT_SPAN	BITS_PER_BYTE */
            pub(super) const RT_SPAN: c_int = BITS_PER_BYTE;

            /*
             * The number of possible partial keys, and thus the maximum number of
             * child pointers, for a node.
             */
            /* #define RT_NODE_MAX_SLOTS (1 << RT_SPAN) */
            const RT_NODE_MAX_SLOTS: c_int = 1 << RT_SPAN;

            /* Mask for extracting a chunk from a key */
            /* #define RT_CHUNK_MASK ((1 << RT_SPAN) - 1) */
            const RT_CHUNK_MASK: c_int = (1 << RT_SPAN) - 1;

            /* Maximum shift needed to extract a chunk from a key */
            /*
             * #define RT_MAX_SHIFT	RT_KEY_GET_SHIFT(UINT64_MAX)
             *
             * pg_leftmost_one_pos64(UINT64_MAX) is 63, so with RT_SPAN 8 this is
             * 56; a constant here, as the C compiler folds it.
             */
            const RT_MAX_SHIFT: c_int = (63 / RT_SPAN) * RT_SPAN;

            /* Maximum level a tree can reach for a key */
            /* #define RT_MAX_LEVEL	((sizeof(uint64) * BITS_PER_BYTE) / RT_SPAN): a size_t */
            const RT_MAX_LEVEL: usize = (size_of::<uint64>() * BITS_PER_BYTE as usize) / RT_SPAN as usize;

            /* Get a chunk from the key */
            /* #define RT_GET_KEY_CHUNK(key, shift) ((uint8) (((key) >> (shift)) & RT_CHUNK_MASK)) */
            #[inline(always)]
            fn RT_GET_KEY_CHUNK(key: uint64, shift: c_int) -> uint8 {
                ((key >> shift) & RT_CHUNK_MASK as uint64) as uint8
            }

            /* For accessing bitmaps */
            /* #define RT_BM_IDX(x)	((x) / BITS_PER_BITMAPWORD) */
            #[inline(always)]
            fn RT_BM_IDX(x: c_int) -> c_int {
                x / BITS_PER_BITMAPWORD
            }
            /* #define RT_BM_BIT(x)	((x) % BITS_PER_BITMAPWORD) */
            #[inline(always)]
            fn RT_BM_BIT(x: c_int) -> c_int {
                x % BITS_PER_BITMAPWORD
            }

            /*
             * Node kinds
             *
             * The different node kinds are what make the tree "adaptive".
             *
             * Each node kind is associated with a different datatype and different
             * search/set/delete/iterate algorithms adapted for its size. The largest
             * kind, node256 is basically the same as a traditional radix tree,
             * and would be most wasteful of memory when sparsely populated. The
             * smaller nodes expend some additional CPU time to enable a smaller
             * memory footprint.
             *
             * NOTE: There are 4 node kinds, and this should never be increased,
             * for several reasons:
             * 1. With 5 or more kinds, gcc tends to use a jump table for switch
             *    statements.
             * 2. The 4 kinds can be represented with 2 bits, so we have the option
             *    in the future to tag the node pointer with the kind, even on
             *    platforms with 32-bit pointers. That would touch fewer cache lines
             *    during traversal and allow faster recovery from branch mispredicts.
             * 3. We can have multiple size classes per node kind.
             */
            const RT_NODE_KIND_4: c_int = 0x00;
            const RT_NODE_KIND_16: c_int = 0x01;
            const RT_NODE_KIND_48: c_int = 0x02;
            const RT_NODE_KIND_256: c_int = 0x03;
            const RT_NODE_KIND_COUNT: c_int = 4;

            /*
             * Calculate the slab block size so that we can allocate at least 32 chunks
             * from the block.
             */
            /*
             * #define RT_SLAB_BLOCK_SIZE(size)	\
             *	Max(SLAB_DEFAULT_BLOCK_SIZE, pg_nextpower2_32(size * 32))
             *
             * size is a size_t; size * 32 is converted to the uint32 parameter.
             * Max() compares the int and the uint32 in unsigned int, and that is
             * its type.
             */
            #[inline(always)]
            unsafe fn RT_SLAB_BLOCK_SIZE(size: usize) -> c_uint {
                Max(
                    SLAB_DEFAULT_BLOCK_SIZE as c_uint,
                    pg_nextpower2_32(size.wrapping_mul(32) as uint32),
                )
            }

            /* Common header for all nodes */
            #[repr(C)]
            pub(super) struct RT_NODE {
                /* Node kind, one per search/set algorithm */
                kind: uint8,

                /*
                 * Max capacity for the current size class. Storing this in the node
                 * enables multiple size classes per node kind. uint8 is sufficient for
                 * all node kinds, because we only use this number to test if the node
                 * needs to grow. Since node256 never needs to grow, we let this overflow
                 * to zero.
                 */
                fanout: uint8,

                /*
                 * Number of children. uint8 is sufficient for all node kinds, because
                 * nodes shrink when this number gets lower than some threshold. Since
                 * node256 cannot possibly have zero children, we let the counter overflow
                 * and we interpret zero as "256" for this node kind.
                 */
                count: uint8,
            }

            /* pointer returned by allocation */
            $crate::__rt_select!($shmem, {
                /* #define RT_PTR_ALLOC dsa_pointer */
                pub(super) type RT_PTR_ALLOC = dsa_pointer;
                /* #define RT_INVALID_PTR_ALLOC InvalidDsaPointer */
                const RT_INVALID_PTR_ALLOC: RT_PTR_ALLOC = InvalidDsaPointer;
                /* #define RT_PTR_ALLOC_IS_VALID(ptr) DsaPointerIsValid(ptr) */
                #[inline(always)]
                fn RT_PTR_ALLOC_IS_VALID(ptr: RT_PTR_ALLOC) -> bool {
                    DsaPointerIsValid(ptr)
                }
            }, {
                /* #define RT_PTR_ALLOC RT_NODE * */
                pub(super) type RT_PTR_ALLOC = *mut RT_NODE;
                /* #define RT_INVALID_PTR_ALLOC NULL */
                const RT_INVALID_PTR_ALLOC: RT_PTR_ALLOC = null_mut();
                /* #define RT_PTR_ALLOC_IS_VALID(ptr) ((ptr) != NULL) */
                #[inline(always)]
                fn RT_PTR_ALLOC_IS_VALID(ptr: RT_PTR_ALLOC) -> bool {
                    !ptr.is_null()
                }
            });

            /*
             * A convenience type used when we need to work with a DSA pointer as well
             * as its local pointer. For local memory, both members are the same, so
             * we use a union.
             */
            $crate::__rt_select!($shmem, {
                #[repr(C)]
                #[derive(Clone, Copy)]
                pub(super) struct RT_CHILD_PTR {
                    alloc: RT_PTR_ALLOC,
                    local: *mut RT_NODE,
                }
            }, {
                #[repr(C)]
                #[derive(Clone, Copy)]
                pub(super) union RT_CHILD_PTR {
                    alloc: RT_PTR_ALLOC,
                    local: *mut RT_NODE,
                }
            });

            /*
             * Helper macros and functions for value storage.
             * We either embed values in the child slots of the last level
             * node or store pointers to values to the child slots,
             * depending on the value size.
             */

            /* #define RT_GET_VALUE_SIZE(v) RT_VARLEN_VALUE_SIZE(v) */
            #[inline(always)]
            unsafe fn RT_GET_VALUE_SIZE(v: *mut RT_VALUE_TYPE) -> usize {
                $varlen_value_size(v)
            }

            /*
             * Return true if the value can be stored in the child array
             * of the lowest-level node, false otherwise.
             */
            #[inline(always)]
            unsafe fn RT_VALUE_IS_EMBEDDABLE(value_p: *mut RT_VALUE_TYPE) -> bool {
                /* RT_VARLEN_VALUE_SIZE and RT_RUNTIME_EMBEDDABLE_VALUE */
                RT_GET_VALUE_SIZE(value_p) <= size_of::<RT_PTR_ALLOC>()
            }

            /*
             * Return true if the child pointer contains the value, false
             * if the child pointer is a leaf pointer.
             */
            #[inline(always)]
            fn RT_CHILDPTR_IS_VALUE(child: RT_PTR_ALLOC) -> bool {
                /* RT_VARLEN_VALUE_SIZE and RT_RUNTIME_EMBEDDABLE_VALUE */
                /* check for pointer tag */
                $crate::__rt_select!($shmem, {
                    (child & 1) != 0
                }, {
                    (child.addr() & 1) != 0
                })
            }

            /*
             * Symbols for maximum possible fanout are declared first as they are
             * required to declare each node kind. The declarations of other fanout
             * values are followed as they need the struct sizes of each node kind.
             */

            /* max possible key chunks without struct padding */
            /* #define RT_FANOUT_4_MAX (8 - sizeof(RT_NODE)): a size_t */
            const RT_FANOUT_4_MAX: usize = 8 - size_of::<RT_NODE>();

            /* equal to two 128-bit SIMD registers, regardless of availability */
            const RT_FANOUT_16_MAX: c_int = 32;

            /*
             * This also determines the number of bits necessary for the isset array,
             * so we need to be mindful of the size of bitmapword.  Since bitmapword
             * can be 64 bits, the only values that make sense here are 64 and 128.
             * The ART paper uses at most 64 for this node kind, and one advantage
             * for us is that "isset" is a single bitmapword on most platforms,
             * rather than an array, allowing the compiler to get rid of loops.
             */
            const RT_FANOUT_48_MAX: c_int = 64;

            const RT_FANOUT_256: c_int = RT_NODE_MAX_SLOTS;

            /*
             * Node structs, one for each "kind"
             */

            /*
             * node4 and node16 use one array for key chunks and another
             * array of the same length for children. The keys and children
             * are stored at corresponding positions, sorted by chunk.
             */

            #[repr(C)]
            pub(super) struct RT_NODE_4 {
                base: RT_NODE,

                chunks: [uint8; RT_FANOUT_4_MAX],

                /* number of children depends on size class */
                children: [RT_PTR_ALLOC; 0],
            }

            #[repr(C)]
            pub(super) struct RT_NODE_16 {
                base: RT_NODE,

                chunks: [uint8; RT_FANOUT_16_MAX as usize],

                /* number of children depends on size class */
                children: [RT_PTR_ALLOC; 0],
            }

            /*
             * node48 uses a 256-element array indexed by key chunks. This array
             * stores indexes into a second array containing the children.
             */
            #[repr(C)]
            pub(super) struct RT_NODE_48 {
                base: RT_NODE,

                /* bitmap to track which slots are in use */
                isset: [bitmapword; (RT_FANOUT_48_MAX / BITS_PER_BITMAPWORD) as usize],

                /*
                 * Lookup table for indexes into the children[] array. We make this the
                 * last fixed-size member so that it's convenient to memset separately
                 * from the previous members.
                 */
                slot_idxs: [uint8; RT_NODE_MAX_SLOTS as usize],

                /* number of children depends on size class */
                children: [RT_PTR_ALLOC; 0],
            }

            /* Invalid index */
            /* #define RT_INVALID_SLOT_IDX	0xFF */
            const RT_INVALID_SLOT_IDX: c_int = 0xFF;

            /*
             * node256 is the largest node type. This node has an array of
             * children directly indexed by chunk.  Unlike other node kinds,
             * its array size is by definition fixed.
             */
            #[repr(C)]
            pub(super) struct RT_NODE_256 {
                base: RT_NODE,

                /* bitmap to track which slots are in use */
                isset: [bitmapword; (RT_FANOUT_256 / BITS_PER_BITMAPWORD) as usize],

                /* slots for 256 children */
                children: [RT_PTR_ALLOC; RT_FANOUT_256 as usize],
            }

            /* sizeof and offsetof as the C compiler gives them (oracle headers, 64-bit) */
            const _: () = {
                assert!(size_of::<RT_NODE>() == 3);
                assert!(offset_of!(RT_NODE_4, chunks) == 3);
                assert!(offset_of!(RT_NODE_4, children) == 8);
                assert!(size_of::<RT_NODE_4>() == 8);
                assert!(offset_of!(RT_NODE_16, chunks) == 3);
                assert!(offset_of!(RT_NODE_16, children) == 40);
                assert!(size_of::<RT_NODE_16>() == 40);
                assert!(offset_of!(RT_NODE_48, isset) == 8);
                assert!(offset_of!(RT_NODE_48, slot_idxs) == 16);
                assert!(offset_of!(RT_NODE_48, children) == 272);
                assert!(size_of::<RT_NODE_48>() == 272);
                assert!(offset_of!(RT_NODE_256, isset) == 8);
                assert!(offset_of!(RT_NODE_256, children) == 40);
                assert!(size_of::<RT_NODE_256>() == 2088);
            };

            /*
             * Make sure the all nodes (except for node256) fit neatly into a DSA
             * size class.  We assume the RT_FANOUT_4 is in the range where DSA size
             * classes increment by 8 (as of PG17 up to 64 bytes), so we just hard
             * code that one.
             *
             * In the RT_SHMEM build these three are size_t in C (offsetof and
             * sizeof), ints otherwise.  They are ints here in both: every use
             * compares them with, assigns them to or multiplies them into a value
             * of at most 256 that the C converts the same way, and the products
             * with sizeof are written in size_t.
             */
            $crate::__rt_select!($shmem, {
                /* #if SIZEOF_DSA_POINTER < 8 ... #else ... #endif */
                const RT_FANOUT_16_LO: c_int = if SIZEOF_DSA_POINTER < 8 {
                    ((96 - offset_of!(RT_NODE_16, children)) / size_of::<RT_PTR_ALLOC>()) as c_int
                } else {
                    ((160 - offset_of!(RT_NODE_16, children)) / size_of::<RT_PTR_ALLOC>()) as c_int
                };
                const RT_FANOUT_16_HI: c_int = if SIZEOF_DSA_POINTER < 8 {
                    let b = (160 - offset_of!(RT_NODE_16, children)) / size_of::<RT_PTR_ALLOC>();
                    if (RT_FANOUT_16_MAX as usize) < b { RT_FANOUT_16_MAX } else { b as c_int }
                } else {
                    let b = (320 - offset_of!(RT_NODE_16, children)) / size_of::<RT_PTR_ALLOC>();
                    if (RT_FANOUT_16_MAX as usize) < b { RT_FANOUT_16_MAX } else { b as c_int }
                };
                const RT_FANOUT_48: c_int = if SIZEOF_DSA_POINTER < 8 {
                    let b = (512 - offset_of!(RT_NODE_48, children)) / size_of::<RT_PTR_ALLOC>();
                    if (RT_FANOUT_48_MAX as usize) < b { RT_FANOUT_48_MAX } else { b as c_int }
                } else {
                    let b = (768 - offset_of!(RT_NODE_48, children)) / size_of::<RT_PTR_ALLOC>();
                    if (RT_FANOUT_48_MAX as usize) < b { RT_FANOUT_48_MAX } else { b as c_int }
                };
                /* the values the C compiler gives (64-bit) */
                const _: () = {
                    assert!(RT_FANOUT_16_LO == 15);
                    assert!(RT_FANOUT_16_HI == 32);
                    assert!(RT_FANOUT_48 == 62);
                };
            }, {
                /* doesn't really matter, but may as well use the namesake */
                const RT_FANOUT_16_LO: c_int = 16;
                /* use maximum possible */
                const RT_FANOUT_16_HI: c_int = RT_FANOUT_16_MAX;
                const RT_FANOUT_48: c_int = RT_FANOUT_48_MAX;
            });

            /*
             * To save memory in trees with sparse keys, it would make sense to have two
             * size classes for the smallest kind (perhaps a high class of 5 and a low class
             * of 2), but it would be more effective to utilize lazy expansion and
             * path compression.
             */
            const RT_FANOUT_4: c_int = 4;

            const _: () = assert!(RT_FANOUT_4 as usize <= RT_FANOUT_4_MAX, "watch struct padding");
            const _: () = assert!(RT_FANOUT_16_LO < RT_FANOUT_16_HI, "LO subclass bigger than HI");
            const _: () = assert!(RT_FANOUT_48 <= RT_FANOUT_48_MAX, "more slots than isset bits");

            /*
             * Node size classes
             *
             * Nodes of different kinds necessarily belong to different size classes.
             * One innovation in our implementation compared to the ART paper is
             * decoupling the notion of size class from kind.
             *
             * The size classes within a given node kind have the same underlying
             * type, but a variable number of children/values. This is possible
             * because each type (except node256) contains metadata that work the
             * same way regardless of how many child slots there are. The nodes
             * can introspect their allocated capacity at runtime.
             */
            type RT_SIZE_CLASS = c_uint;
            const RT_CLASS_4: RT_SIZE_CLASS = 0;
            const RT_CLASS_16_LO: RT_SIZE_CLASS = 1;
            const RT_CLASS_16_HI: RT_SIZE_CLASS = 2;
            const RT_CLASS_48: RT_SIZE_CLASS = 3;
            const RT_CLASS_256: RT_SIZE_CLASS = 4;

            /* Information for each size class */
            #[repr(C)]
            struct RT_SIZE_CLASS_ELEM {
                name: *const c_char,
                fanout: c_int,
                allocsize: usize,
            }

            /* the array holds string literals and constants only */
            unsafe impl Sync for RT_SIZE_CLASS_ELEM {}

            static RT_SIZE_CLASS_INFO: [RT_SIZE_CLASS_ELEM; 5] = [
                /* [RT_CLASS_4] */
                RT_SIZE_CLASS_ELEM {
                    name: concat!(stringify!($prefix), "_radix_tree node4\0").as_ptr() as *const c_char,
                    fanout: RT_FANOUT_4,
                    allocsize: size_of::<RT_NODE_4>() + RT_FANOUT_4 as usize * size_of::<RT_PTR_ALLOC>(),
                },
                /* [RT_CLASS_16_LO] */
                RT_SIZE_CLASS_ELEM {
                    name: concat!(stringify!($prefix), "_radix_tree node16_lo\0").as_ptr() as *const c_char,
                    fanout: RT_FANOUT_16_LO,
                    allocsize: size_of::<RT_NODE_16>() + RT_FANOUT_16_LO as usize * size_of::<RT_PTR_ALLOC>(),
                },
                /* [RT_CLASS_16_HI] */
                RT_SIZE_CLASS_ELEM {
                    name: concat!(stringify!($prefix), "_radix_tree node16_hi\0").as_ptr() as *const c_char,
                    fanout: RT_FANOUT_16_HI,
                    allocsize: size_of::<RT_NODE_16>() + RT_FANOUT_16_HI as usize * size_of::<RT_PTR_ALLOC>(),
                },
                /* [RT_CLASS_48] */
                RT_SIZE_CLASS_ELEM {
                    name: concat!(stringify!($prefix), "_radix_tree node48\0").as_ptr() as *const c_char,
                    fanout: RT_FANOUT_48,
                    allocsize: size_of::<RT_NODE_48>() + RT_FANOUT_48 as usize * size_of::<RT_PTR_ALLOC>(),
                },
                /* [RT_CLASS_256] */
                RT_SIZE_CLASS_ELEM {
                    name: concat!(stringify!($prefix), "_radix_tree node256\0").as_ptr() as *const c_char,
                    fanout: RT_FANOUT_256,
                    allocsize: size_of::<RT_NODE_256>(),
                },
            ];

            /* #define RT_NUM_SIZE_CLASSES lengthof(RT_SIZE_CLASS_INFO): a size_t */
            const RT_NUM_SIZE_CLASSES: usize = 5;

            /* RT_SIZE_CLASS_INFO[size_class], for a size_class below RT_NUM_SIZE_CLASSES */
            #[inline(always)]
            unsafe fn RT_SIZE_CLASS_INFO_at(size_class: usize) -> *const RT_SIZE_CLASS_ELEM {
                RT_SIZE_CLASS_INFO.as_ptr().add(size_class)
            }

            $crate::__rt_select!($shmem, {
                /* A magic value used to identify our radix tree */
                const RT_RADIX_TREE_MAGIC: c_int = 0x54A48167;

                /* typedef dsa_pointer RT_HANDLE; */
                pub(super) type RT_HANDLE = dsa_pointer;

                /* Contains the actual tree, plus ancillary info */
                #[repr(C)]
                struct RT_RADIX_TREE_CONTROL {
                    handle: RT_HANDLE,
                    magic: uint32,
                    lock: LWLock,

                    root: RT_PTR_ALLOC,
                    max_val: uint64,
                    num_keys: int64,
                    start_shift: c_int,
                }

                /* Entry point for allocating and accessing the tree */
                #[repr(C)]
                pub(super) struct RT_RADIX_TREE {
                    /* pointing to either local memory or DSA */
                    ctl: *mut RT_RADIX_TREE_CONTROL,

                    dsa: *mut dsa_area,
                }
            }, {
                /* Contains the actual tree, plus ancillary info */
                #[repr(C)]
                struct RT_RADIX_TREE_CONTROL {
                    root: RT_PTR_ALLOC,
                    max_val: uint64,
                    num_keys: int64,
                    start_shift: c_int,
                }

                /* Entry point for allocating and accessing the tree */
                #[repr(C)]
                pub(super) struct RT_RADIX_TREE {
                    /* pointing to either local memory or DSA */
                    ctl: *mut RT_RADIX_TREE_CONTROL,

                    node_slabs: [*mut MemoryContextData; RT_NUM_SIZE_CLASSES],

                    /* leaf_context is used only for single-value leaves */
                    leaf_context: *mut MemoryContextData,
                }
            });

            /*
             * Iteration support.
             *
             * Iterating over the radix tree produces each key/value pair in ascending
             * order of the key.
             */

            /* state for iterating over a single node */
            #[repr(C)]
            #[derive(Clone, Copy)]
            struct RT_NODE_ITER {
                node: RT_CHILD_PTR,

                /*
                 * The next index of the chunk array in RT_NODE_KIND_4 and RT_NODE_KIND_16
                 * nodes, or the next chunk in RT_NODE_KIND_48 and RT_NODE_KIND_256 nodes.
                 * 0 for the initial value.
                 */
                idx: c_int,
            }

            /* state for iterating over the whole radix tree */
            #[repr(C)]
            pub(super) struct RT_ITER {
                tree: *mut RT_RADIX_TREE,

                /*
                 * A stack to track iteration for each level. Level 0 is the lowest (or
                 * leaf) level
                 */
                node_iters: [RT_NODE_ITER; RT_MAX_LEVEL],
                top_level: c_int,
                cur_level: c_int,

                /* The key constructed during iteration */
                key: uint64,
            }

            /* sizeof and offsetof as the C compiler gives them (oracle headers, 64-bit) */
            $crate::__rt_select!($shmem, {
                const _: () = {
                    assert!(size_of::<RT_CHILD_PTR>() == 16);
                    assert!(size_of::<RT_NODE_ITER>() == 24);
                    assert!(offset_of!(RT_ITER, node_iters) == 8);
                    assert!(offset_of!(RT_ITER, top_level) == 200);
                    assert!(offset_of!(RT_ITER, cur_level) == 204);
                    assert!(offset_of!(RT_ITER, key) == 208);
                    assert!(size_of::<RT_ITER>() == 216);
                    assert!(offset_of!(RT_RADIX_TREE_CONTROL, magic) == 8);
                    assert!(offset_of!(RT_RADIX_TREE_CONTROL, lock) == 12);
                    assert!(offset_of!(RT_RADIX_TREE_CONTROL, root) == 32);
                    assert!(offset_of!(RT_RADIX_TREE_CONTROL, max_val) == 40);
                    assert!(offset_of!(RT_RADIX_TREE_CONTROL, num_keys) == 48);
                    assert!(offset_of!(RT_RADIX_TREE_CONTROL, start_shift) == 56);
                    assert!(size_of::<RT_RADIX_TREE_CONTROL>() == 64);
                    assert!(size_of::<RT_RADIX_TREE>() == 16);
                };
            }, {
                const _: () = {
                    assert!(size_of::<RT_CHILD_PTR>() == 8);
                    assert!(size_of::<RT_NODE_ITER>() == 16);
                    assert!(offset_of!(RT_ITER, node_iters) == 8);
                    assert!(offset_of!(RT_ITER, top_level) == 136);
                    assert!(offset_of!(RT_ITER, cur_level) == 140);
                    assert!(offset_of!(RT_ITER, key) == 144);
                    assert!(size_of::<RT_ITER>() == 152);
                    assert!(size_of::<RT_RADIX_TREE_CONTROL>() == 32);
                    assert!(offset_of!(RT_RADIX_TREE, leaf_context) == 48);
                    assert!(size_of::<RT_RADIX_TREE>() == 56);
                };
            });

            /* Accessors for the node arrays, by address: &n->chunks[0], &n->children[0] */
            #[inline(always)]
            unsafe fn n4_chunks(n4: *mut RT_NODE_4) -> *mut uint8 {
                (&raw mut (*n4).chunks).cast::<uint8>()
            }
            #[inline(always)]
            unsafe fn n4_children(n4: *mut RT_NODE_4) -> *mut RT_PTR_ALLOC {
                (&raw mut (*n4).children).cast::<RT_PTR_ALLOC>()
            }
            #[inline(always)]
            unsafe fn n16_chunks(n16: *mut RT_NODE_16) -> *mut uint8 {
                (&raw mut (*n16).chunks).cast::<uint8>()
            }
            #[inline(always)]
            unsafe fn n16_children(n16: *mut RT_NODE_16) -> *mut RT_PTR_ALLOC {
                (&raw mut (*n16).children).cast::<RT_PTR_ALLOC>()
            }
            #[inline(always)]
            unsafe fn n48_isset(n48: *mut RT_NODE_48) -> *mut bitmapword {
                (&raw mut (*n48).isset).cast::<bitmapword>()
            }
            #[inline(always)]
            unsafe fn n48_slot_idxs(n48: *mut RT_NODE_48) -> *mut uint8 {
                (&raw mut (*n48).slot_idxs).cast::<uint8>()
            }
            #[inline(always)]
            unsafe fn n48_children(n48: *mut RT_NODE_48) -> *mut RT_PTR_ALLOC {
                (&raw mut (*n48).children).cast::<RT_PTR_ALLOC>()
            }
            #[inline(always)]
            unsafe fn n256_isset(n256: *mut RT_NODE_256) -> *mut bitmapword {
                (&raw mut (*n256).isset).cast::<bitmapword>()
            }
            #[inline(always)]
            unsafe fn n256_children(n256: *mut RT_NODE_256) -> *mut RT_PTR_ALLOC {
                (&raw mut (*n256).children).cast::<RT_PTR_ALLOC>()
            }
            /* &iter->node_iters[level] */
            #[inline(always)]
            unsafe fn node_iters_at(iter: *mut RT_ITER, level: c_int) -> *mut RT_NODE_ITER {
                (&raw mut (*iter).node_iters).cast::<RT_NODE_ITER>().offset(level as isize)
            }

            #[inline(always)]
            unsafe fn RT_PTR_SET_LOCAL(tree: *mut RT_RADIX_TREE, node: *mut RT_CHILD_PTR) {
                $crate::__rt_select!($shmem, {
                    (*node).local = dsa_get_address((*tree).dsa, (*node).alloc) as *mut RT_NODE;
                }, {
                    let _ = tree;
                    let _ = node;
                });
            }

            /* Convenience functions for node48 and node256 */

            /* Return true if there is an entry for "chunk" */
            #[inline(always)]
            unsafe fn RT_NODE_48_IS_CHUNK_USED(node: *mut RT_NODE_48, chunk: uint8) -> bool {
                *n48_slot_idxs(node).add(chunk as usize) as c_int != RT_INVALID_SLOT_IDX
            }

            #[inline(always)]
            unsafe fn RT_NODE_48_GET_CHILD(node: *mut RT_NODE_48, chunk: uint8) -> *mut RT_PTR_ALLOC {
                n48_children(node).add(*n48_slot_idxs(node).add(chunk as usize) as usize)
            }

            /* Return true if there is an entry for "chunk" */
            #[inline(always)]
            unsafe fn RT_NODE_256_IS_CHUNK_USED(node: *mut RT_NODE_256, chunk: uint8) -> bool {
                let idx: c_int = RT_BM_IDX(chunk as c_int);
                let bitnum: c_int = RT_BM_BIT(chunk as c_int);

                (*n256_isset(node).offset(idx as isize) & ((1 as bitmapword) << bitnum)) != 0
            }

            #[inline(always)]
            unsafe fn RT_NODE_256_GET_CHILD(node: *mut RT_NODE_256, chunk: uint8) -> *mut RT_PTR_ALLOC {
                $crate::Assert!(RT_NODE_256_IS_CHUNK_USED(node, chunk));
                n256_children(node).add(chunk as usize)
            }

            /*
             * Return the smallest shift that will allowing storing the given key.
             */
            #[inline(always)]
            unsafe fn RT_KEY_GET_SHIFT(key: uint64) -> c_int {
                if key == 0 {
                    0
                } else {
                    (pg_leftmost_one_pos64(key) / RT_SPAN) * RT_SPAN
                }
            }

            /*
             * Return the max value that can be stored in the tree with the given shift.
             */
            unsafe fn RT_SHIFT_GET_MAX_VAL(shift: c_int) -> uint64 {
                if shift == RT_MAX_SHIFT {
                    PG_UINT64_MAX
                } else {
                    /* shift is a multiple of RT_SPAN below RT_MAX_SHIFT: at most 48 */
                    ((1 as uint64) << (shift + RT_SPAN)) - 1
                }
            }

            /*
             * Allocate a new node with the given node kind and size class.
             */
            #[inline(always)]
            unsafe fn RT_ALLOC_NODE(tree: *mut RT_RADIX_TREE, kind: uint8, size_class: RT_SIZE_CLASS) -> RT_CHILD_PTR {
                /* uninitialized in the C */
                let mut allocnode: RT_CHILD_PTR = MaybeUninit::zeroed().assume_init();
                let node: *mut RT_NODE;
                let allocsize: usize;

                allocsize = (*RT_SIZE_CLASS_INFO_at(size_class as usize)).allocsize;

                $crate::__rt_select!($shmem, {
                    allocnode.alloc = dsa_allocate((*tree).dsa, allocsize);
                }, {
                    allocnode.alloc = MemoryContextAlloc(
                        *(&raw mut (*tree).node_slabs).cast::<*mut MemoryContextData>().add(size_class as usize),
                        allocsize,
                    ) as RT_PTR_ALLOC;
                });

                RT_PTR_SET_LOCAL(tree, &raw mut allocnode);
                node = allocnode.local;

                /* initialize contents */

                match kind as c_int {
                    RT_NODE_KIND_4 => {
                        memset(node as *mut c_void, 0, offset_of!(RT_NODE_4, children));
                    }
                    RT_NODE_KIND_16 => {
                        memset(node as *mut c_void, 0, offset_of!(RT_NODE_16, children));
                    }
                    RT_NODE_KIND_48 => {
                        let n48: *mut RT_NODE_48 = node as *mut RT_NODE_48;

                        memset(n48 as *mut c_void, 0, offset_of!(RT_NODE_48, slot_idxs));
                        memset(
                            n48_slot_idxs(n48) as *mut c_void,
                            RT_INVALID_SLOT_IDX,
                            size_of::<[uint8; RT_NODE_MAX_SLOTS as usize]>(),
                        );
                    }
                    RT_NODE_KIND_256 => {
                        memset(node as *mut c_void, 0, offset_of!(RT_NODE_256, children));
                    }
                    _ => {
                        pg_unreachable();
                    }
                }

                (*node).kind = kind;

                /*
                 * For node256, this will actually overflow to zero, but that's okay
                 * because that node doesn't need to introspect this value.
                 */
                (*node).fanout = (*RT_SIZE_CLASS_INFO_at(size_class as usize)).fanout as uint8;

                allocnode
            }

            /*
             * Allocate a new leaf.
             */
            unsafe fn RT_ALLOC_LEAF(tree: *mut RT_RADIX_TREE, allocsize: usize) -> RT_CHILD_PTR {
                /* uninitialized in the C */
                let mut leaf: RT_CHILD_PTR = MaybeUninit::zeroed().assume_init();

                $crate::__rt_select!($shmem, {
                    leaf.alloc = dsa_allocate((*tree).dsa, allocsize);
                    RT_PTR_SET_LOCAL(tree, &raw mut leaf);
                }, {
                    leaf.alloc = MemoryContextAlloc((*tree).leaf_context, allocsize) as RT_PTR_ALLOC;
                });

                leaf
            }

            /*
             * Copy relevant members of the node header.
             * This is a separate function in case other fields are added.
             */
            #[inline(always)]
            unsafe fn RT_COPY_COMMON(newnode: RT_CHILD_PTR, oldnode: RT_CHILD_PTR) {
                (*newnode.local).count = (*oldnode.local).count;
            }

            /* Free the given node */
            unsafe fn RT_FREE_NODE(tree: *mut RT_RADIX_TREE, node: RT_CHILD_PTR) {
                $crate::__rt_select!($shmem, {
                    dsa_free((*tree).dsa, node.alloc);
                }, {
                    let _ = tree;
                    pfree(node.alloc as *mut c_void);
                });
            }

            #[inline(always)]
            unsafe fn RT_FREE_LEAF(tree: *mut RT_RADIX_TREE, leaf: RT_PTR_ALLOC) {
                $crate::Assert!(leaf != (*(*tree).ctl).root);

                $crate::__rt_select!($shmem, {
                    dsa_free((*tree).dsa, leaf);
                }, {
                    pfree(leaf as *mut c_void);
                });
            }

            /***************** SEARCH *****************/

            /*
             * Return the address of the child corresponding to "chunk",
             * or NULL if there is no such element.
             */
            #[inline(always)]
            unsafe fn RT_NODE_16_SEARCH_EQ(node: *mut RT_NODE_16, chunk: uint8) -> *mut RT_PTR_ALLOC {
                let count: c_int = (*node).base.count as c_int;
                /* #ifndef USE_NO_SIMD */
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let spread_chunk: Vector8;
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let mut haystack1: Vector8 = MaybeUninit::zeroed().assume_init(); /* uninitialized in the C */
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let mut haystack2: Vector8 = MaybeUninit::zeroed().assume_init(); /* uninitialized in the C */
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let cmp1: Vector8;
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let cmp2: Vector8;
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let mut bitfield: uint32;
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let mut slot_simd: *mut RT_PTR_ALLOC = null_mut();
                /* #endif */

                /* #if defined(USE_NO_SIMD) || defined(USE_ASSERT_CHECKING) */
                let mut slot: *mut RT_PTR_ALLOC = null_mut();

                if cfg!(not(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon"))))
                    || ASSERT_CHECKING
                {
                    let mut i: c_int = 0;
                    while i < count {
                        if *n16_chunks(node).offset(i as isize) == chunk {
                            slot = n16_children(node).offset(i as isize);
                            break;
                        }
                        i += 1;
                    }
                }
                /* #endif */

                /* #ifndef USE_NO_SIMD */
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                {
                    /* replicate the search key */
                    spread_chunk = vector8_broadcast(chunk);

                    /* compare to all 32 keys stored in the node */
                    vector8_load(&raw mut haystack1, n16_chunks(node));
                    vector8_load(&raw mut haystack2, n16_chunks(node).add(size_of::<Vector8>()));
                    cmp1 = vector8_eq(spread_chunk, haystack1);
                    cmp2 = vector8_eq(spread_chunk, haystack2);

                    /* convert comparison to a bitfield */
                    bitfield = vector8_highbit_mask(cmp1) | (vector8_highbit_mask(cmp2) << size_of::<Vector8>());

                    /* mask off invalid entries */
                    /* uint32 &= uint64: computed in uint64, the result truncated */
                    bitfield = (bitfield as uint64 & (((1 as uint64) << count) - 1)) as uint32;

                    /* convert bitfield to index by counting trailing zeros */
                    if bitfield != 0 {
                        slot_simd = n16_children(node).offset(pg_rightmost_one_pos32(bitfield) as isize);
                    }

                    $crate::Assert!(slot_simd == slot);
                    let _ = slot;
                    return slot_simd;
                }
                /* #else */
                #[cfg(not(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon"))))]
                {
                    return slot;
                }
                /* #endif */
            }

            /*
             * Search for the child pointer corresponding to "key" in the given node.
             *
             * Return child if the key is found, otherwise return NULL.
             */
            #[inline(always)]
            unsafe fn RT_NODE_SEARCH(node: *mut RT_NODE, chunk: uint8) -> *mut RT_PTR_ALLOC {
                /* Make sure we already converted to local pointer */
                $crate::Assert!(!node.is_null());

                match (*node).kind as c_int {
                    RT_NODE_KIND_4 => {
                        let n4: *mut RT_NODE_4 = node as *mut RT_NODE_4;

                        let mut i: c_int = 0;
                        while i < (*n4).base.count as c_int {
                            if *n4_chunks(n4).offset(i as isize) == chunk {
                                return n4_children(n4).offset(i as isize);
                            }
                            i += 1;
                        }
                        null_mut()
                    }
                    RT_NODE_KIND_16 => RT_NODE_16_SEARCH_EQ(node as *mut RT_NODE_16, chunk),
                    RT_NODE_KIND_48 => {
                        let n48: *mut RT_NODE_48 = node as *mut RT_NODE_48;
                        let slotpos: c_int = *n48_slot_idxs(n48).add(chunk as usize) as c_int;

                        if slotpos == RT_INVALID_SLOT_IDX {
                            return null_mut();
                        }

                        RT_NODE_48_GET_CHILD(n48, chunk)
                    }
                    RT_NODE_KIND_256 => {
                        let n256: *mut RT_NODE_256 = node as *mut RT_NODE_256;

                        if !RT_NODE_256_IS_CHUNK_USED(n256, chunk) {
                            return null_mut();
                        }

                        RT_NODE_256_GET_CHILD(n256, chunk)
                    }
                    _ => pg_unreachable(),
                }
            }

            /*
             * Search the given key in the radix tree. Return the pointer to the value if found,
             * otherwise return NULL.
             *
             * Since the function returns a pointer (to support variable-length values),
             * the caller is responsible for locking until it's finished with the value.
             */
            pub(super) unsafe fn RT_FIND(tree: *mut RT_RADIX_TREE, key: uint64) -> *mut RT_VALUE_TYPE {
                /* uninitialized in the C */
                let mut node: RT_CHILD_PTR = MaybeUninit::zeroed().assume_init();
                let mut slot: *mut RT_PTR_ALLOC = null_mut();
                let mut shift: c_int;

                $crate::__rt_select!($shmem, {
                    $crate::Assert!((*(*tree).ctl).magic == RT_RADIX_TREE_MAGIC as uint32);
                }, {});

                if key > (*(*tree).ctl).max_val {
                    return null_mut();
                }

                $crate::Assert!(RT_PTR_ALLOC_IS_VALID((*(*tree).ctl).root));
                node.alloc = (*(*tree).ctl).root;
                shift = (*(*tree).ctl).start_shift;

                /* Descend the tree */
                while shift >= 0 {
                    RT_PTR_SET_LOCAL(tree, &raw mut node);
                    slot = RT_NODE_SEARCH(node.local, RT_GET_KEY_CHUNK(key, shift));
                    if slot.is_null() {
                        return null_mut();
                    }

                    node.alloc = *slot;
                    shift -= RT_SPAN;
                }

                if RT_CHILDPTR_IS_VALUE(*slot) {
                    slot as *mut RT_VALUE_TYPE
                } else {
                    RT_PTR_SET_LOCAL(tree, &raw mut node);
                    node.local as *mut RT_VALUE_TYPE
                }
            }

            /***************** INSERTION *****************/

            /*
             * #define RT_NODE_MUST_GROW(node) \
             *	((node)->count == (node)->fanout)
             */
            #[inline(always)]
            unsafe fn RT_NODE_MUST_GROW(node: *mut RT_NODE) -> bool {
                (*node).count == (*node).fanout
            }

            /*
             * Return index of the chunk and slot arrays for inserting into the node,
             * such that the arrays remain ordered.
             */
            #[inline(always)]
            unsafe fn RT_NODE_4_GET_INSERTPOS(node: *mut RT_NODE_4, chunk: uint8, count: c_int) -> c_int {
                let mut idx: c_int;

                idx = 0;
                while idx < count {
                    if *n4_chunks(node).offset(idx as isize) >= chunk {
                        break;
                    }
                    idx += 1;
                }

                idx
            }

            /*
             * Return index of the chunk and slot arrays for inserting into the node,
             * such that the arrays remain ordered.
             */
            #[inline(always)]
            unsafe fn RT_NODE_16_GET_INSERTPOS(node: *mut RT_NODE_16, chunk: uint8) -> c_int {
                let count: c_int = (*node).base.count as c_int;
                /* #if defined(USE_NO_SIMD) || defined(USE_ASSERT_CHECKING) */
                let mut index: c_int = 0; /* uninitialized in the C */
                /* #endif */

                /* #ifndef USE_NO_SIMD */
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let spread_chunk: Vector8;
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let mut haystack1: Vector8 = MaybeUninit::zeroed().assume_init(); /* uninitialized in the C */
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let mut haystack2: Vector8 = MaybeUninit::zeroed().assume_init(); /* uninitialized in the C */
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let cmp1: Vector8;
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let cmp2: Vector8;
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let min1: Vector8;
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let min2: Vector8;
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let bitfield: uint32;
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                let index_simd: c_int;
                /* #endif */

                /*
                 * First compare the last element. There are two reasons to branch here:
                 *
                 * 1) A realistic pattern is inserting ordered keys. In that case,
                 * non-SIMD platforms must do a linear search to the last chunk to find
                 * the insert position. This will get slower as the node fills up.
                 *
                 * 2) On SIMD platforms, we must branch anyway to make sure we don't bit
                 * scan an empty bitfield. Doing the branch here eliminates some work that
                 * we might otherwise throw away.
                 */
                $crate::Assert!(count > 0);
                if *n16_chunks(node).offset((count - 1) as isize) < chunk {
                    return count;
                }

                /* #if defined(USE_NO_SIMD) || defined(USE_ASSERT_CHECKING) */
                if cfg!(not(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon"))))
                    || ASSERT_CHECKING
                {
                    index = 0;
                    while index < count {
                        if *n16_chunks(node).offset(index as isize) > chunk {
                            break;
                        }
                        index += 1;
                    }
                }
                /* #endif */

                /* #ifndef USE_NO_SIMD */
                #[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon")))]
                {
                    /*
                     * This is a bit more complicated than RT_NODE_16_SEARCH_EQ(), because no
                     * unsigned uint8 comparison instruction exists, at least for SSE2. So we
                     * need to play some trickery using vector8_min() to effectively get >=.
                     * There'll never be any equal elements in current uses, but that's what
                     * we get here...
                     */
                    spread_chunk = vector8_broadcast(chunk);
                    vector8_load(&raw mut haystack1, n16_chunks(node));
                    vector8_load(&raw mut haystack2, n16_chunks(node).add(size_of::<Vector8>()));
                    min1 = vector8_min(spread_chunk, haystack1);
                    min2 = vector8_min(spread_chunk, haystack2);
                    cmp1 = vector8_eq(spread_chunk, min1);
                    cmp2 = vector8_eq(spread_chunk, min2);
                    bitfield = vector8_highbit_mask(cmp1) | (vector8_highbit_mask(cmp2) << size_of::<Vector8>());

                    $crate::Assert!((bitfield as uint64 & (((1 as uint64) << count) - 1)) != 0);
                    index_simd = pg_rightmost_one_pos32(bitfield);

                    $crate::Assert!(index_simd == index);
                    let _ = index;
                    return index_simd;
                }
                /* #else */
                #[cfg(not(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "neon"))))]
                {
                    return index;
                }
                /* #endif */
            }

            /* Shift the elements right at "insertpos" by one */
            #[inline(always)]
            unsafe fn RT_SHIFT_ARRAYS_FOR_INSERT(
                chunks: *mut uint8,
                children: *mut RT_PTR_ALLOC,
                count: c_int,
                insertpos: c_int,
            ) {
                /*
                 * This is basically a memmove, but written in a simple loop for speed on
                 * small inputs.
                 */
                let mut i: c_int = count - 1;
                while i >= insertpos {
                    /* workaround for https://gcc.gnu.org/bugzilla/show_bug.cgi?id=101481 */
                    /* (#ifdef __GNUC__ __asm__(""); #endif: an empty asm, a codegen hint only) */
                    *chunks.offset((i + 1) as isize) = *chunks.offset(i as isize);
                    *children.offset((i + 1) as isize) = *children.offset(i as isize);
                    i -= 1;
                }
            }

            /*
             * Copy both chunk and slot arrays into the right
             * place. The caller is responsible for inserting the new element.
             */
            #[inline(always)]
            unsafe fn RT_COPY_ARRAYS_FOR_INSERT(
                dst_chunks: *mut uint8,
                dst_children: *mut RT_PTR_ALLOC,
                src_chunks: *mut uint8,
                src_children: *mut RT_PTR_ALLOC,
                count: c_int,
                insertpos: c_int,
            ) {
                let mut i: c_int = 0;
                while i < count {
                    let sourceidx: c_int = i;

                    /* use a branch-free computation to skip the index of the new element */
                    let destidx: c_int = i + (i >= insertpos) as c_int;

                    *dst_chunks.offset(destidx as isize) = *src_chunks.offset(sourceidx as isize);
                    *dst_children.offset(destidx as isize) = *src_children.offset(sourceidx as isize);
                    i += 1;
                }
            }

            #[inline(always)]
            unsafe fn RT_ADD_CHILD_256(tree: *mut RT_RADIX_TREE, node: RT_CHILD_PTR, chunk: uint8) -> *mut RT_PTR_ALLOC {
                let n256: *mut RT_NODE_256 = node.local as *mut RT_NODE_256;
                let idx: c_int = RT_BM_IDX(chunk as c_int);
                let bitnum: c_int = RT_BM_BIT(chunk as c_int);

                let _ = tree;

                /* Mark the slot used for "chunk" */
                *n256_isset(n256).offset(idx as isize) |= (1 as bitmapword) << bitnum;

                /* the uint8 count overflows to zero at 256 children (see RT_NODE) */
                (*n256).base.count = (*n256).base.count.wrapping_add(1);
                RT_VERIFY_NODE(n256 as *mut RT_NODE);

                RT_NODE_256_GET_CHILD(n256, chunk)
            }

            #[inline(never)]
            unsafe fn RT_GROW_NODE_48(
                tree: *mut RT_RADIX_TREE,
                parent_slot: *mut RT_PTR_ALLOC,
                node: RT_CHILD_PTR,
                chunk: uint8,
            ) -> *mut RT_PTR_ALLOC {
                let n48: *mut RT_NODE_48 = node.local as *mut RT_NODE_48;
                let newnode: RT_CHILD_PTR;
                let new256: *mut RT_NODE_256;
                let mut i: c_int = 0;

                /* initialize new node */
                newnode = RT_ALLOC_NODE(tree, RT_NODE_KIND_256 as uint8, RT_CLASS_256);
                new256 = newnode.local as *mut RT_NODE_256;

                /* copy over the entries */
                RT_COPY_COMMON(newnode, node);
                let mut word_num: c_int = 0;
                while word_num < RT_BM_IDX(RT_NODE_MAX_SLOTS) {
                    let mut bitmap: bitmapword = 0;

                    /*
                     * Bit manipulation is a surprisingly large portion of the overhead in
                     * the naive implementation. Doing stores word-at-a-time removes a lot
                     * of that overhead.
                     */
                    let mut bit: c_int = 0;
                    while bit < BITS_PER_BITMAPWORD {
                        let offset: uint8 = *n48_slot_idxs(n48).offset(i as isize);

                        if offset as c_int != RT_INVALID_SLOT_IDX {
                            bitmap |= (1 as bitmapword) << bit;
                            *n256_children(new256).offset(i as isize) = *n48_children(n48).add(offset as usize);
                        }

                        i += 1;
                        bit += 1;
                    }

                    *n256_isset(new256).offset(word_num as isize) = bitmap;
                    word_num += 1;
                }

                /* free old node and update reference in parent */
                *parent_slot = newnode.alloc;
                RT_FREE_NODE(tree, node);

                RT_ADD_CHILD_256(tree, newnode, chunk)
            }

            #[inline(always)]
            unsafe fn RT_ADD_CHILD_48(tree: *mut RT_RADIX_TREE, node: RT_CHILD_PTR, chunk: uint8) -> *mut RT_PTR_ALLOC {
                let n48: *mut RT_NODE_48 = node.local as *mut RT_NODE_48;
                let mut insertpos: c_int;
                let mut idx: c_int = 0;
                let mut w: bitmapword = 0; /* uninitialized in the C */
                let inverse: bitmapword;

                let _ = tree;

                /* get the first word with at least one bit not set */
                let mut i: c_int = 0;
                while i < RT_BM_IDX(RT_FANOUT_48_MAX) {
                    w = *n48_isset(n48).offset(i as isize);
                    if w < !(0 as bitmapword) {
                        idx = i;
                        break;
                    }
                    i += 1;
                }

                /* To get the first unset bit in w, get the first set bit in ~w */
                inverse = !w;
                insertpos = idx * BITS_PER_BITMAPWORD;
                insertpos += bmw_rightmost_one_pos(inverse);
                $crate::Assert!(insertpos < (*n48).base.fanout as c_int);

                /* mark the slot used by setting the rightmost zero bit */
                *n48_isset(n48).offset(idx as isize) |= w.wrapping_add(1);

                /* insert new chunk into place */
                *n48_slot_idxs(n48).add(chunk as usize) = insertpos as uint8;

                (*n48).base.count = (*n48).base.count.wrapping_add(1);
                RT_VERIFY_NODE(n48 as *mut RT_NODE);

                n48_children(n48).offset(insertpos as isize)
            }

            #[inline(never)]
            unsafe fn RT_GROW_NODE_16(
                tree: *mut RT_RADIX_TREE,
                parent_slot: *mut RT_PTR_ALLOC,
                node: RT_CHILD_PTR,
                chunk: uint8,
            ) -> *mut RT_PTR_ALLOC {
                let n16: *mut RT_NODE_16 = node.local as *mut RT_NODE_16;
                let mut insertpos: c_int;

                if ((*n16).base.fanout as c_int) < RT_FANOUT_16_HI {
                    let newnode: RT_CHILD_PTR;
                    let new16: *mut RT_NODE_16;

                    $crate::Assert!((*n16).base.fanout as c_int == RT_FANOUT_16_LO);

                    /* initialize new node */
                    newnode = RT_ALLOC_NODE(tree, RT_NODE_KIND_16 as uint8, RT_CLASS_16_HI);
                    new16 = newnode.local as *mut RT_NODE_16;

                    /* copy over existing entries */
                    RT_COPY_COMMON(newnode, node);
                    $crate::Assert!((*n16).base.count as c_int == RT_FANOUT_16_LO);
                    insertpos = RT_NODE_16_GET_INSERTPOS(n16, chunk);
                    RT_COPY_ARRAYS_FOR_INSERT(
                        n16_chunks(new16),
                        n16_children(new16),
                        n16_chunks(n16),
                        n16_children(n16),
                        RT_FANOUT_16_LO,
                        insertpos,
                    );

                    /* insert new chunk into place */
                    *n16_chunks(new16).offset(insertpos as isize) = chunk;

                    (*new16).base.count = (*new16).base.count.wrapping_add(1);
                    RT_VERIFY_NODE(new16 as *mut RT_NODE);

                    /* free old node and update references */
                    RT_FREE_NODE(tree, node);
                    *parent_slot = newnode.alloc;

                    n16_children(new16).offset(insertpos as isize)
                } else {
                    let newnode: RT_CHILD_PTR;
                    let new48: *mut RT_NODE_48;
                    let idx: c_int;
                    let bit: c_int;

                    $crate::Assert!((*n16).base.fanout as c_int == RT_FANOUT_16_HI);

                    /* initialize new node */
                    newnode = RT_ALLOC_NODE(tree, RT_NODE_KIND_48 as uint8, RT_CLASS_48);
                    new48 = newnode.local as *mut RT_NODE_48;

                    /* copy over the entries */
                    RT_COPY_COMMON(newnode, node);
                    let mut i: c_int = 0;
                    while i < RT_FANOUT_16_HI {
                        *n48_slot_idxs(new48).add(*n16_chunks(n16).offset(i as isize) as usize) = i as uint8;
                        i += 1;
                    }
                    memcpy(
                        n48_children(new48) as *mut c_void,
                        n16_children(n16) as *const c_void,
                        RT_FANOUT_16_HI as usize * size_of::<RT_PTR_ALLOC>(),
                    );

                    /*
                     * Since we just copied a dense array, we can fill "isset" using a
                     * single store, provided the length of that array is at most the
                     * number of bits in a bitmapword.
                     */
                    $crate::Assert!(RT_FANOUT_16_HI <= BITS_PER_BITMAPWORD);
                    *n48_isset(new48) = (((1 as uint64) << RT_FANOUT_16_HI) - 1) as bitmapword;

                    /* put the new child at the end of the copied entries */
                    insertpos = RT_FANOUT_16_HI;
                    idx = RT_BM_IDX(insertpos);
                    bit = RT_BM_BIT(insertpos);

                    /* mark the slot used */
                    *n48_isset(new48).offset(idx as isize) |= (1 as bitmapword) << bit;

                    /* insert new chunk into place */
                    *n48_slot_idxs(new48).add(chunk as usize) = insertpos as uint8;

                    (*new48).base.count = (*new48).base.count.wrapping_add(1);
                    RT_VERIFY_NODE(new48 as *mut RT_NODE);

                    /* free old node and update reference in parent */
                    *parent_slot = newnode.alloc;
                    RT_FREE_NODE(tree, node);

                    n48_children(new48).offset(insertpos as isize)
                }
            }

            #[inline(always)]
            unsafe fn RT_ADD_CHILD_16(tree: *mut RT_RADIX_TREE, node: RT_CHILD_PTR, chunk: uint8) -> *mut RT_PTR_ALLOC {
                let n16: *mut RT_NODE_16 = node.local as *mut RT_NODE_16;
                let insertpos: c_int = RT_NODE_16_GET_INSERTPOS(n16, chunk);

                let _ = tree;

                /* shift chunks and children */
                RT_SHIFT_ARRAYS_FOR_INSERT(n16_chunks(n16), n16_children(n16), (*n16).base.count as c_int, insertpos);

                /* insert new chunk into place */
                *n16_chunks(n16).offset(insertpos as isize) = chunk;

                (*n16).base.count = (*n16).base.count.wrapping_add(1);
                RT_VERIFY_NODE(n16 as *mut RT_NODE);

                n16_children(n16).offset(insertpos as isize)
            }

            #[inline(never)]
            unsafe fn RT_GROW_NODE_4(
                tree: *mut RT_RADIX_TREE,
                parent_slot: *mut RT_PTR_ALLOC,
                node: RT_CHILD_PTR,
                chunk: uint8,
            ) -> *mut RT_PTR_ALLOC {
                let n4: *mut RT_NODE_4 = node.local as *mut RT_NODE_4;
                let newnode: RT_CHILD_PTR;
                let new16: *mut RT_NODE_16;
                let insertpos: c_int;

                /* initialize new node */
                newnode = RT_ALLOC_NODE(tree, RT_NODE_KIND_16 as uint8, RT_CLASS_16_LO);
                new16 = newnode.local as *mut RT_NODE_16;

                /* copy over existing entries */
                RT_COPY_COMMON(newnode, node);
                $crate::Assert!((*n4).base.count as c_int == RT_FANOUT_4);
                insertpos = RT_NODE_4_GET_INSERTPOS(n4, chunk, RT_FANOUT_4);
                RT_COPY_ARRAYS_FOR_INSERT(
                    n16_chunks(new16),
                    n16_children(new16),
                    n4_chunks(n4),
                    n4_children(n4),
                    RT_FANOUT_4,
                    insertpos,
                );

                /* insert new chunk into place */
                *n16_chunks(new16).offset(insertpos as isize) = chunk;

                (*new16).base.count = (*new16).base.count.wrapping_add(1);
                RT_VERIFY_NODE(new16 as *mut RT_NODE);

                /* free old node and update reference in parent */
                *parent_slot = newnode.alloc;
                RT_FREE_NODE(tree, node);

                n16_children(new16).offset(insertpos as isize)
            }

            #[inline(always)]
            unsafe fn RT_ADD_CHILD_4(tree: *mut RT_RADIX_TREE, node: RT_CHILD_PTR, chunk: uint8) -> *mut RT_PTR_ALLOC {
                let n4: *mut RT_NODE_4 = node.local as *mut RT_NODE_4;
                let count: c_int = (*n4).base.count as c_int;
                let insertpos: c_int = RT_NODE_4_GET_INSERTPOS(n4, chunk, count);

                let _ = tree;

                /* shift chunks and children */
                RT_SHIFT_ARRAYS_FOR_INSERT(n4_chunks(n4), n4_children(n4), count, insertpos);

                /* insert new chunk into place */
                *n4_chunks(n4).offset(insertpos as isize) = chunk;

                (*n4).base.count = (*n4).base.count.wrapping_add(1);
                RT_VERIFY_NODE(n4 as *mut RT_NODE);

                n4_children(n4).offset(insertpos as isize)
            }

            /*
             * Reserve slot in "node"'s child array. The caller will populate it
             * with the actual child pointer.
             *
             * "parent_slot" is the address of the parent's child pointer to "node".
             * If the node we're inserting into needs to grow, we update the parent's
             * child pointer with the pointer to the new larger node.
             */
            #[inline(always)]
            unsafe fn RT_NODE_INSERT(
                tree: *mut RT_RADIX_TREE,
                parent_slot: *mut RT_PTR_ALLOC,
                node: RT_CHILD_PTR,
                chunk: uint8,
            ) -> *mut RT_PTR_ALLOC {
                let n: *mut RT_NODE = node.local;

                match (*n).kind as c_int {
                    RT_NODE_KIND_4 => {
                        if unlikely(RT_NODE_MUST_GROW(n)) {
                            return RT_GROW_NODE_4(tree, parent_slot, node, chunk);
                        }

                        RT_ADD_CHILD_4(tree, node, chunk)
                    }
                    RT_NODE_KIND_16 => {
                        if unlikely(RT_NODE_MUST_GROW(n)) {
                            return RT_GROW_NODE_16(tree, parent_slot, node, chunk);
                        }

                        RT_ADD_CHILD_16(tree, node, chunk)
                    }
                    RT_NODE_KIND_48 => {
                        if unlikely(RT_NODE_MUST_GROW(n)) {
                            return RT_GROW_NODE_48(tree, parent_slot, node, chunk);
                        }

                        RT_ADD_CHILD_48(tree, node, chunk)
                    }
                    RT_NODE_KIND_256 => RT_ADD_CHILD_256(tree, node, chunk),
                    _ => pg_unreachable(),
                }
            }

            /*
             * The radix tree doesn't have sufficient height. Put new node(s) on top,
             * and move the old node below it.
             */
            #[inline(never)]
            unsafe fn RT_EXTEND_UP(tree: *mut RT_RADIX_TREE, key: uint64) {
                let target_shift: c_int = RT_KEY_GET_SHIFT(key);
                let mut shift: c_int = (*(*tree).ctl).start_shift;

                $crate::Assert!(shift < target_shift);

                /* Grow tree upwards until start shift can accommodate the key */
                while shift < target_shift {
                    let node: RT_CHILD_PTR;
                    let n4: *mut RT_NODE_4;

                    node = RT_ALLOC_NODE(tree, RT_NODE_KIND_4 as uint8, RT_CLASS_4);
                    n4 = node.local as *mut RT_NODE_4;
                    (*n4).base.count = 1;
                    *n4_chunks(n4) = 0;
                    *n4_children(n4) = (*(*tree).ctl).root;

                    /* Update the root */
                    (*(*tree).ctl).root = node.alloc;

                    shift += RT_SPAN;
                }

                (*(*tree).ctl).max_val = RT_SHIFT_GET_MAX_VAL(target_shift);
                (*(*tree).ctl).start_shift = target_shift;
            }

            /*
             * Insert a chain of nodes until we reach the lowest level,
             * and return the address of a slot to be filled further up
             * the call stack.
             */
            #[inline(never)]
            unsafe fn RT_EXTEND_DOWN(
                tree: *mut RT_RADIX_TREE,
                parent_slot: *mut RT_PTR_ALLOC,
                key: uint64,
                mut shift: c_int,
            ) -> *mut RT_PTR_ALLOC {
                let mut node: RT_CHILD_PTR;
                let mut child: RT_CHILD_PTR;
                let mut n4: *mut RT_NODE_4;

                /*
                 * The child pointer of the first node in the chain goes in the
                 * caller-provided slot.
                 */
                child = RT_ALLOC_NODE(tree, RT_NODE_KIND_4 as uint8, RT_CLASS_4);
                *parent_slot = child.alloc;

                node = child;
                shift -= RT_SPAN;

                while shift > 0 {
                    child = RT_ALLOC_NODE(tree, RT_NODE_KIND_4 as uint8, RT_CLASS_4);

                    /* We open-code the insertion ourselves, for speed. */
                    n4 = node.local as *mut RT_NODE_4;
                    (*n4).base.count = 1;
                    *n4_chunks(n4) = RT_GET_KEY_CHUNK(key, shift);
                    *n4_children(n4) = child.alloc;

                    node = child;
                    shift -= RT_SPAN;
                }
                $crate::Assert!(shift == 0);

                /* Reserve slot for the value. */
                n4 = node.local as *mut RT_NODE_4;
                *n4_chunks(n4) = RT_GET_KEY_CHUNK(key, 0);
                (*n4).base.count = 1;

                n4_children(n4)
            }

            /*
             * Workhorse for RT_SET
             *
             * "parent_slot" is the address of the child pointer we just followed,
             * in the parent's array of children, needed if inserting into the
             * current node causes it to grow.
             */
            unsafe fn RT_GET_SLOT_RECURSIVE(
                tree: *mut RT_RADIX_TREE,
                parent_slot: *mut RT_PTR_ALLOC,
                key: uint64,
                shift: c_int,
                found: *mut bool,
            ) -> *mut RT_PTR_ALLOC {
                let mut slot: *mut RT_PTR_ALLOC;
                /* uninitialized in the C */
                let mut node: RT_CHILD_PTR = MaybeUninit::zeroed().assume_init();
                let chunk: uint8 = RT_GET_KEY_CHUNK(key, shift);

                node.alloc = *parent_slot;
                RT_PTR_SET_LOCAL(tree, &raw mut node);
                slot = RT_NODE_SEARCH(node.local, chunk);

                if slot.is_null() {
                    *found = false;

                    /* reserve slot for the caller to populate */

                    slot = RT_NODE_INSERT(tree, parent_slot, node, chunk);

                    if shift == 0 {
                        slot
                    } else {
                        RT_EXTEND_DOWN(tree, slot, key, shift)
                    }
                } else if shift == 0 {
                    *found = true;
                    slot
                } else {
                    RT_GET_SLOT_RECURSIVE(tree, slot, key, shift - RT_SPAN, found)
                }
            }

            /*
             * Set key to value that value_p points to. If the entry already exists, we
             * update its value and return true. Returns false if entry doesn't yet exist.
             *
             * Taking a lock in exclusive mode is the caller's responsibility.
             */
            pub(super) unsafe fn RT_SET(tree: *mut RT_RADIX_TREE, key: uint64, value_p: *mut RT_VALUE_TYPE) -> bool {
                let mut found: bool = false; /* uninitialized in the C */
                let slot: *mut RT_PTR_ALLOC;
                let value_sz: usize = RT_GET_VALUE_SIZE(value_p);

                $crate::__rt_select!($shmem, {
                    $crate::Assert!((*(*tree).ctl).magic == RT_RADIX_TREE_MAGIC as uint32);
                }, {});

                $crate::Assert!(RT_PTR_ALLOC_IS_VALID((*(*tree).ctl).root));

                /* the C's "goto have_slot" leaves this block */
                'have_slot: {
                    /* Extend the tree if necessary */
                    if unlikely(key > (*(*tree).ctl).max_val) {
                        if (*(*tree).ctl).num_keys == 0 {
                            /* uninitialized in the C */
                            let mut node: RT_CHILD_PTR = MaybeUninit::zeroed().assume_init();
                            let n4: *mut RT_NODE_4;
                            let start_shift: c_int = RT_KEY_GET_SHIFT(key);

                            /*
                             * With an empty root node, we don't extend the tree upwards,
                             * since that would result in orphan empty nodes. Instead we open
                             * code inserting into the root node and extend downward from
                             * there.
                             */
                            node.alloc = (*(*tree).ctl).root;
                            RT_PTR_SET_LOCAL(tree, &raw mut node);
                            n4 = node.local as *mut RT_NODE_4;
                            (*n4).base.count = 1;
                            *n4_chunks(n4) = RT_GET_KEY_CHUNK(key, start_shift);

                            slot = RT_EXTEND_DOWN(tree, n4_children(n4), key, start_shift);
                            found = false;
                            (*(*tree).ctl).start_shift = start_shift;
                            (*(*tree).ctl).max_val = RT_SHIFT_GET_MAX_VAL(start_shift);
                            break 'have_slot;
                        } else {
                            RT_EXTEND_UP(tree, key);
                        }
                    }

                    slot = RT_GET_SLOT_RECURSIVE(
                        tree,
                        &raw mut (*(*tree).ctl).root,
                        key,
                        (*(*tree).ctl).start_shift,
                        &raw mut found,
                    );
                }

                /* have_slot: */
                $crate::Assert!(!slot.is_null());

                if RT_VALUE_IS_EMBEDDABLE(value_p) {
                    /* free the existing leaf */
                    if found && !RT_CHILDPTR_IS_VALUE(*slot) {
                        RT_FREE_LEAF(tree, *slot);
                    }

                    /* store value directly in child pointer slot */
                    memcpy(slot as *mut c_void, value_p as *const c_void, value_sz);

                    /* #ifdef RT_RUNTIME_EMBEDDABLE_VALUE */
                    /* tag child pointer */
                    $crate::__rt_select!($shmem, {
                        *slot |= 1;
                    }, {
                        /* *((uintptr_t *) slot) |= 1; */
                        *(slot as *mut usize) |= 1;
                    });
                    /* #endif */
                } else {
                    /* uninitialized in the C */
                    let mut leaf: RT_CHILD_PTR = MaybeUninit::zeroed().assume_init();

                    if found && !RT_CHILDPTR_IS_VALUE(*slot) {
                        $crate::Assert!(RT_PTR_ALLOC_IS_VALID(*slot));
                        leaf.alloc = *slot;
                        RT_PTR_SET_LOCAL(tree, &raw mut leaf);

                        if RT_GET_VALUE_SIZE(leaf.local as *mut RT_VALUE_TYPE) != value_sz {
                            /*
                             * different sizes, so first free the existing leaf before
                             * allocating a new one
                             */
                            RT_FREE_LEAF(tree, *slot);
                            leaf = RT_ALLOC_LEAF(tree, value_sz);
                            *slot = leaf.alloc;
                        }
                    } else {
                        /* allocate new leaf and store it in the child array */
                        leaf = RT_ALLOC_LEAF(tree, value_sz);
                        *slot = leaf.alloc;
                    }

                    memcpy(leaf.local as *mut c_void, value_p as *const c_void, value_sz);
                }

                /* Update the statistics */
                if !found {
                    (*(*tree).ctl).num_keys = (*(*tree).ctl).num_keys.wrapping_add(1);
                }

                found
            }

            /***************** SETUP / TEARDOWN *****************/

            /*
             * Create the radix tree root in the caller's memory context and return it.
             *
             * The tree's nodes and leaves are allocated in "ctx" and its children for
             * local memory, or in "dsa" for shared memory.
             */
            $crate::__rt_select!($shmem, {
                pub(super) unsafe fn RT_CREATE(dsa: *mut dsa_area, tranche_id: c_int) -> *mut RT_RADIX_TREE {
                    let tree: *mut RT_RADIX_TREE;
                    let rootnode: RT_CHILD_PTR;
                    let dp: dsa_pointer;

                    tree = palloc0_object::<RT_RADIX_TREE>();

                    (*tree).dsa = dsa;
                    dp = dsa_allocate0(dsa, size_of::<RT_RADIX_TREE_CONTROL>());
                    (*tree).ctl = dsa_get_address(dsa, dp) as *mut RT_RADIX_TREE_CONTROL;
                    (*(*tree).ctl).handle = dp;
                    (*(*tree).ctl).magic = RT_RADIX_TREE_MAGIC as uint32;
                    LWLockInitialize(&raw mut (*(*tree).ctl).lock, tranche_id);

                    /* add root node now so that RT_SET can assume it exists */
                    rootnode = RT_ALLOC_NODE(tree, RT_NODE_KIND_4 as uint8, RT_CLASS_4);
                    (*(*tree).ctl).root = rootnode.alloc;
                    (*(*tree).ctl).start_shift = 0;
                    (*(*tree).ctl).max_val = RT_SHIFT_GET_MAX_VAL(0);

                    tree
                }
            }, {
                pub(super) unsafe fn RT_CREATE(ctx: MemoryContext) -> *mut RT_RADIX_TREE {
                    let tree: *mut RT_RADIX_TREE;
                    let rootnode: RT_CHILD_PTR;

                    tree = palloc0_object::<RT_RADIX_TREE>();

                    (*tree).ctl = palloc0_object::<RT_RADIX_TREE_CONTROL>();

                    /* Create a slab context for each size class */
                    let mut i: usize = 0;
                    while i < RT_NUM_SIZE_CLASSES {
                        /* RT_SIZE_CLASS_ELEM size_class = RT_SIZE_CLASS_INFO[i]; (a copy) */
                        let size_class: *const RT_SIZE_CLASS_ELEM = RT_SIZE_CLASS_INFO_at(i);
                        let inner_blocksize: usize = RT_SLAB_BLOCK_SIZE((*size_class).allocsize) as usize;

                        *(&raw mut (*tree).node_slabs).cast::<*mut MemoryContextData>().add(i) = SlabContextCreate(
                            ctx,
                            (*size_class).name,
                            inner_blocksize,
                            (*size_class).allocsize,
                        );
                        i += 1;
                    }

                    (*tree).leaf_context = ctx;

                    /* add root node now so that RT_SET can assume it exists */
                    rootnode = RT_ALLOC_NODE(tree, RT_NODE_KIND_4 as uint8, RT_CLASS_4);
                    (*(*tree).ctl).root = rootnode.alloc;
                    (*(*tree).ctl).start_shift = 0;
                    (*(*tree).ctl).max_val = RT_SHIFT_GET_MAX_VAL(0);

                    tree
                }
            });

            $crate::__rt_select!($shmem, {
                pub(super) unsafe fn RT_ATTACH(dsa: *mut dsa_area, handle: RT_HANDLE) -> *mut RT_RADIX_TREE {
                    let tree: *mut RT_RADIX_TREE;
                    let control: dsa_pointer;

                    tree = palloc0_object::<RT_RADIX_TREE>();

                    /* Find the control object in shared memory */
                    control = handle;

                    (*tree).dsa = dsa;
                    (*tree).ctl = dsa_get_address(dsa, control) as *mut RT_RADIX_TREE_CONTROL;
                    $crate::Assert!((*(*tree).ctl).magic == RT_RADIX_TREE_MAGIC as uint32);

                    tree
                }

                pub(super) unsafe fn RT_DETACH(tree: *mut RT_RADIX_TREE) {
                    $crate::Assert!((*(*tree).ctl).magic == RT_RADIX_TREE_MAGIC as uint32);
                    pfree(tree as *mut c_void);
                }

                pub(super) unsafe fn RT_GET_HANDLE(tree: *mut RT_RADIX_TREE) -> RT_HANDLE {
                    $crate::Assert!((*(*tree).ctl).magic == RT_RADIX_TREE_MAGIC as uint32);
                    (*(*tree).ctl).handle
                }

                pub(super) unsafe fn RT_LOCK_EXCLUSIVE(tree: *mut RT_RADIX_TREE) {
                    $crate::Assert!((*(*tree).ctl).magic == RT_RADIX_TREE_MAGIC as uint32);
                    LWLockAcquire(&raw mut (*(*tree).ctl).lock, LW_EXCLUSIVE);
                }

                pub(super) unsafe fn RT_LOCK_SHARE(tree: *mut RT_RADIX_TREE) {
                    $crate::Assert!((*(*tree).ctl).magic == RT_RADIX_TREE_MAGIC as uint32);
                    LWLockAcquire(&raw mut (*(*tree).ctl).lock, LW_SHARED);
                }

                pub(super) unsafe fn RT_UNLOCK(tree: *mut RT_RADIX_TREE) {
                    $crate::Assert!((*(*tree).ctl).magic == RT_RADIX_TREE_MAGIC as uint32);
                    LWLockRelease(&raw mut (*(*tree).ctl).lock);
                }

                /*
                 * Recursively free all nodes allocated in the DSA area.
                 */
                unsafe fn RT_FREE_RECURSE(tree: *mut RT_RADIX_TREE, ptr: RT_PTR_ALLOC, shift: c_int) {
                    /* uninitialized in the C */
                    let mut node: RT_CHILD_PTR = MaybeUninit::zeroed().assume_init();

                    check_stack_depth();

                    node.alloc = ptr;
                    RT_PTR_SET_LOCAL(tree, &raw mut node);

                    match (*node.local).kind as c_int {
                        RT_NODE_KIND_4 => {
                            let n4: *mut RT_NODE_4 = node.local as *mut RT_NODE_4;

                            let mut i: c_int = 0;
                            while i < (*n4).base.count as c_int {
                                let child: RT_PTR_ALLOC = *n4_children(n4).offset(i as isize);

                                if shift > 0 {
                                    RT_FREE_RECURSE(tree, child, shift - RT_SPAN);
                                } else if !RT_CHILDPTR_IS_VALUE(child) {
                                    dsa_free((*tree).dsa, child);
                                }
                                i += 1;
                            }
                        }
                        RT_NODE_KIND_16 => {
                            let n16: *mut RT_NODE_16 = node.local as *mut RT_NODE_16;

                            let mut i: c_int = 0;
                            while i < (*n16).base.count as c_int {
                                let child: RT_PTR_ALLOC = *n16_children(n16).offset(i as isize);

                                if shift > 0 {
                                    RT_FREE_RECURSE(tree, child, shift - RT_SPAN);
                                } else if !RT_CHILDPTR_IS_VALUE(child) {
                                    dsa_free((*tree).dsa, child);
                                }
                                i += 1;
                            }
                        }
                        RT_NODE_KIND_48 => {
                            let n48: *mut RT_NODE_48 = node.local as *mut RT_NODE_48;

                            let mut i: c_int = 0;
                            while i < RT_NODE_MAX_SLOTS {
                                let child: RT_PTR_ALLOC;

                                if !RT_NODE_48_IS_CHUNK_USED(n48, i as uint8) {
                                    i += 1;
                                    continue;
                                }

                                child = *RT_NODE_48_GET_CHILD(n48, i as uint8);

                                if shift > 0 {
                                    RT_FREE_RECURSE(tree, child, shift - RT_SPAN);
                                } else if !RT_CHILDPTR_IS_VALUE(child) {
                                    dsa_free((*tree).dsa, child);
                                }
                                i += 1;
                            }
                        }
                        RT_NODE_KIND_256 => {
                            let n256: *mut RT_NODE_256 = node.local as *mut RT_NODE_256;

                            let mut i: c_int = 0;
                            while i < RT_NODE_MAX_SLOTS {
                                let child: RT_PTR_ALLOC;

                                if !RT_NODE_256_IS_CHUNK_USED(n256, i as uint8) {
                                    i += 1;
                                    continue;
                                }

                                child = *RT_NODE_256_GET_CHILD(n256, i as uint8);

                                if shift > 0 {
                                    RT_FREE_RECURSE(tree, child, shift - RT_SPAN);
                                } else if !RT_CHILDPTR_IS_VALUE(child) {
                                    dsa_free((*tree).dsa, child);
                                }
                                i += 1;
                            }
                        }
                        _ => {}
                    }

                    /* Free the inner node */
                    dsa_free((*tree).dsa, ptr);
                }
            }, {});

            /*
             * Free the radix tree, including all nodes and leaves.
             */
            pub(super) unsafe fn RT_FREE(tree: *mut RT_RADIX_TREE) {
                $crate::__rt_select!($shmem, {
                    $crate::Assert!((*(*tree).ctl).magic == RT_RADIX_TREE_MAGIC as uint32);

                    /* Free all memory used for radix tree nodes */
                    $crate::Assert!(RT_PTR_ALLOC_IS_VALID((*(*tree).ctl).root));
                    RT_FREE_RECURSE(tree, (*(*tree).ctl).root, (*(*tree).ctl).start_shift);

                    /*
                     * Vandalize the control block to help catch programming error where other
                     * backends access the memory formerly occupied by this radix tree.
                     */
                    (*(*tree).ctl).magic = 0;
                    dsa_free((*tree).dsa, (*(*tree).ctl).handle);
                }, {
                    /*
                     * Free all space allocated within the leaf context and delete all child
                     * contexts such as those used for nodes.
                     */
                    MemoryContextReset((*tree).leaf_context);

                    pfree((*tree).ctl as *mut c_void);
                });
                pfree(tree as *mut c_void);
            }

            /***************** ITERATION *****************/

            /*
             * Create and return an iterator for the given radix tree
             * in the caller's memory context.
             *
             * Taking a lock in shared mode during the iteration is the caller's
             * responsibility.
             */
            pub(super) unsafe fn RT_BEGIN_ITERATE(tree: *mut RT_RADIX_TREE) -> *mut RT_ITER {
                let iter: *mut RT_ITER;
                /* uninitialized in the C */
                let mut root: RT_CHILD_PTR = MaybeUninit::zeroed().assume_init();

                iter = palloc0_object::<RT_ITER>();
                (*iter).tree = tree;

                $crate::Assert!(RT_PTR_ALLOC_IS_VALID((*(*tree).ctl).root));
                root.alloc = (*(*(*iter).tree).ctl).root;
                RT_PTR_SET_LOCAL(tree, &raw mut root);

                (*iter).top_level = (*(*(*iter).tree).ctl).start_shift / RT_SPAN;

                /* Set the root to start */
                (*iter).cur_level = (*iter).top_level;
                (*node_iters_at(iter, (*iter).cur_level)).node = root;
                (*node_iters_at(iter, (*iter).cur_level)).idx = 0;

                iter
            }

            /*
             * Scan the inner node and return the next child pointer if one exists, otherwise
             * return NULL.
             */
            #[inline(always)]
            unsafe fn RT_NODE_ITERATE_NEXT(iter: *mut RT_ITER, level: c_int) -> *mut RT_PTR_ALLOC {
                let mut key_chunk: uint8 = 0;
                let node_iter: *mut RT_NODE_ITER;
                let node: RT_CHILD_PTR;
                let mut slot: *mut RT_PTR_ALLOC = null_mut();

                $crate::__rt_select!($shmem, {
                    $crate::Assert!((*(*(*iter).tree).ctl).magic == RT_RADIX_TREE_MAGIC as uint32);
                }, {});

                node_iter = node_iters_at(iter, level);
                node = (*node_iter).node;

                $crate::Assert!(!node.local.is_null());

                match (*node.local).kind as c_int {
                    RT_NODE_KIND_4 => {
                        let n4: *mut RT_NODE_4 = node.local as *mut RT_NODE_4;

                        if (*node_iter).idx >= (*n4).base.count as c_int {
                            return null_mut();
                        }

                        slot = n4_children(n4).offset((*node_iter).idx as isize);
                        key_chunk = *n4_chunks(n4).offset((*node_iter).idx as isize);
                        (*node_iter).idx += 1;
                    }
                    RT_NODE_KIND_16 => {
                        let n16: *mut RT_NODE_16 = node.local as *mut RT_NODE_16;

                        if (*node_iter).idx >= (*n16).base.count as c_int {
                            return null_mut();
                        }

                        slot = n16_children(n16).offset((*node_iter).idx as isize);
                        key_chunk = *n16_chunks(n16).offset((*node_iter).idx as isize);
                        (*node_iter).idx += 1;
                    }
                    RT_NODE_KIND_48 => {
                        let n48: *mut RT_NODE_48 = node.local as *mut RT_NODE_48;
                        let mut chunk: c_int;

                        chunk = (*node_iter).idx;
                        while chunk < RT_NODE_MAX_SLOTS {
                            if RT_NODE_48_IS_CHUNK_USED(n48, chunk as uint8) {
                                break;
                            }
                            chunk += 1;
                        }

                        if chunk >= RT_NODE_MAX_SLOTS {
                            return null_mut();
                        }

                        slot = RT_NODE_48_GET_CHILD(n48, chunk as uint8);

                        key_chunk = chunk as uint8;
                        (*node_iter).idx = chunk + 1;
                    }
                    RT_NODE_KIND_256 => {
                        let n256: *mut RT_NODE_256 = node.local as *mut RT_NODE_256;
                        let mut chunk: c_int;

                        chunk = (*node_iter).idx;
                        while chunk < RT_NODE_MAX_SLOTS {
                            if RT_NODE_256_IS_CHUNK_USED(n256, chunk as uint8) {
                                break;
                            }
                            chunk += 1;
                        }

                        if chunk >= RT_NODE_MAX_SLOTS {
                            return null_mut();
                        }

                        slot = RT_NODE_256_GET_CHILD(n256, chunk as uint8);

                        key_chunk = chunk as uint8;
                        (*node_iter).idx = chunk + 1;
                    }
                    _ => {}
                }

                /* Update the key */
                (*iter).key &= !((RT_CHUNK_MASK as uint64) << (level * RT_SPAN));
                (*iter).key |= (key_chunk as uint64) << (level * RT_SPAN);

                slot
            }

            /*
             * Return pointer to value and set key_p as long as there is a key.  Otherwise
             * return NULL.
             */
            pub(super) unsafe fn RT_ITERATE_NEXT(iter: *mut RT_ITER, key_p: *mut uint64) -> *mut RT_VALUE_TYPE {
                let mut slot: *mut RT_PTR_ALLOC;

                while (*iter).cur_level <= (*iter).top_level {
                    /* uninitialized in the C */
                    let mut node: RT_CHILD_PTR = MaybeUninit::zeroed().assume_init();

                    slot = RT_NODE_ITERATE_NEXT(iter, (*iter).cur_level);

                    if (*iter).cur_level == 0 && !slot.is_null() {
                        /* Found a value at the leaf node */
                        *key_p = (*iter).key;
                        node.alloc = *slot;

                        if RT_CHILDPTR_IS_VALUE(*slot) {
                            return slot as *mut RT_VALUE_TYPE;
                        } else {
                            RT_PTR_SET_LOCAL((*iter).tree, &raw mut node);
                            return node.local as *mut RT_VALUE_TYPE;
                        }
                    }

                    if !slot.is_null() {
                        /* Found the child slot, move down the tree */
                        node.alloc = *slot;
                        RT_PTR_SET_LOCAL((*iter).tree, &raw mut node);

                        (*iter).cur_level -= 1;
                        (*node_iters_at(iter, (*iter).cur_level)).node = node;
                        (*node_iters_at(iter, (*iter).cur_level)).idx = 0;
                    } else {
                        /* Not found the child slot, move up the tree */
                        (*iter).cur_level += 1;
                    }
                }

                /* We've visited all nodes, so the iteration finished */
                null_mut()
            }

            /*
             * Terminate the iteration. The caller is responsible for releasing any locks.
             */
            pub(super) unsafe fn RT_END_ITERATE(iter: *mut RT_ITER) {
                pfree(iter as *mut c_void);
            }

            /***************** UTILITY FUNCTIONS *****************/

            /*
             * Return the statistics of the amount of memory used by the radix tree.
             *
             * Since dsa_get_total_size() does appropriate locking, the caller doesn't
             * need to take a lock.
             */
            pub(super) unsafe fn RT_MEMORY_USAGE(tree: *mut RT_RADIX_TREE) -> uint64 {
                let mut total: usize = 0;

                $crate::__rt_select!($shmem, {
                    $crate::Assert!((*(*tree).ctl).magic == RT_RADIX_TREE_MAGIC as uint32);
                    total = dsa_get_total_size((*tree).dsa);
                }, {
                    total = MemoryContextMemAllocated((*tree).leaf_context, true);
                });

                total as uint64
            }

            /*
             * Perform some sanity checks on the given node.
             */
            unsafe fn RT_VERIFY_NODE(node: *mut RT_NODE) {
                /* #ifdef USE_ASSERT_CHECKING */
                if ASSERT_CHECKING {
                    match (*node).kind as c_int {
                        RT_NODE_KIND_4 => {
                            let n4: *mut RT_NODE_4 = node as *mut RT_NODE_4;

                            /* RT_DUMP_NODE(node); */

                            let mut i: c_int = 1;
                            while i < (*n4).base.count as c_int {
                                $crate::Assert!(*n4_chunks(n4).offset((i - 1) as isize) < *n4_chunks(n4).offset(i as isize));
                                i += 1;
                            }
                        }
                        RT_NODE_KIND_16 => {
                            let n16: *mut RT_NODE_16 = node as *mut RT_NODE_16;

                            /* RT_DUMP_NODE(node); */

                            let mut i: c_int = 1;
                            while i < (*n16).base.count as c_int {
                                $crate::Assert!(*n16_chunks(n16).offset((i - 1) as isize) < *n16_chunks(n16).offset(i as isize));
                                i += 1;
                            }
                        }
                        RT_NODE_KIND_48 => {
                            let n48: *mut RT_NODE_48 = node as *mut RT_NODE_48;
                            let mut cnt: c_int = 0;

                            /* RT_DUMP_NODE(node); */

                            let mut i: c_int = 0;
                            while i < RT_NODE_MAX_SLOTS {
                                let slot: uint8 = *n48_slot_idxs(n48).offset(i as isize);
                                let idx: c_int = RT_BM_IDX(slot as c_int);
                                let bitnum: c_int = RT_BM_BIT(slot as c_int);

                                if !RT_NODE_48_IS_CHUNK_USED(n48, i as uint8) {
                                    i += 1;
                                    continue;
                                }

                                /* Check if the corresponding slot is used */
                                $crate::Assert!(slot < (*node).fanout);
                                $crate::Assert!((*n48_isset(n48).offset(idx as isize) & ((1 as bitmapword) << bitnum)) != 0);

                                cnt += 1;
                                i += 1;
                            }

                            $crate::Assert!((*n48).base.count as c_int == cnt);
                        }
                        RT_NODE_KIND_256 => {
                            let n256: *mut RT_NODE_256 = node as *mut RT_NODE_256;
                            let cnt: c_int;

                            /* RT_DUMP_NODE(node); */

                            cnt = pg_popcount(
                                n256_isset(n256) as *const c_char,
                                RT_NODE_MAX_SLOTS / BITS_PER_BYTE,
                            ) as c_int;

                            /*
                             * Check if the number of used chunk matches, accounting for
                             * overflow
                             */
                            if cnt == RT_FANOUT_256 {
                                $crate::Assert!((*n256).base.count == 0);
                            } else {
                                $crate::Assert!((*n256).base.count as c_int == cnt);
                            }
                        }
                        _ => {}
                    }
                }
                /* #endif */
            }
        }
    };
}

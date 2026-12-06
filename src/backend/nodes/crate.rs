//! src/backend/nodes: node trees: creation, copying, comparison, reading and printing.
//!
//! One module per ported C file, with the same base name.

#![no_std]

/*
 * node_field!(p, f) is the C's "p->f", where f is a field as the node
 * support code names it: a field name, or the names of a field of a field
 * joined by dots ("plan.targetlist"; "val.node.type" in an A_Const).  The
 * bindings append "_" to a field name that is a Rust keyword; these are the
 * ones that node structs have.  The generated files of gen_node_support.pl
 * (copyfuncs.funcs.rs and the others) and the macros of the five files that
 * include them reach every field through this, with the C's spelling of its
 * name, which outfuncs and readfuncs also write and read as its label.
 */
macro_rules! node_field {
    (@acc [$($acc:tt)*]) => {
        $($acc)*
    };
    (@acc [$($acc:tt)*] type $($rest:tt)*) => {
        node_field!(@acc [$($acc)* .type_] $($rest)*)
    };
    (@acc [$($acc:tt)*] override $($rest:tt)*) => {
        node_field!(@acc [$($acc)* .override_] $($rest)*)
    };
    (@acc [$($acc:tt)*] $f:ident $($rest:tt)*) => {
        node_field!(@acc [$($acc)* .$f] $($rest)*)
    };
    ($p:expr, $($f:tt).+) => {
        node_field!(@acc [(*$p)] $($f)+)
    };
}

/*
 * The size of what a pointer points to: the C's sizeof(p->f), written
 * size_of_pointee(&raw const node_field!(p, f)), which makes no reference.
 */
#[inline(always)]
const fn size_of_pointee<T>(_p: *const T) -> usize {
    core::mem::size_of::<T>()
}

pub mod bitmapset;
pub mod copyfuncs;
pub mod equalfuncs;
pub mod extensible;
pub mod list;
pub mod makefuncs;
pub mod multibitmapset;
pub mod nodeFuncs;
pub mod outfuncs;
pub mod params;
pub mod print;
pub mod queryjumblefuncs;
pub mod read;
pub mod readfuncs;
pub mod tidbitmap;
pub mod value;

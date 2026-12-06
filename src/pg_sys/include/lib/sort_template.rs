//! Twin of src/include/lib/sort_template.h.
//!
//! The header is a template: a C file #defines ST_SORT, ST_ELEMENT_TYPE, a
//! comparison and the other parameters, includes the header, and gets a
//! specialized quicksort (Bentley and McIlroy's, with PostgreSQL's check for
//! presorted input, insertion sort below 7 elements, median-of-3 or of-9
//! pivot selection, and recursion on the smaller partition with iteration
//! on the larger).  Here the template is the macro [`st_sort!`], which takes
//! the same parameters, written as the C writes its #defines, one per line
//! with a `;` after each, and expands to the sort function with the
//! template's exact algorithm: the same comparisons in the same order and
//! the same swaps, since the order of equal elements in the result and the
//! number of comparator calls are visible.
//!
//! ```ignore
//! st_sort! {
//!     ST_SORT = qsort_tuple;
//!     ST_ELEMENT_TYPE = SortTuple;
//!     ST_COMPARE_RUNTIME_POINTER;
//!     ST_COMPARE_ARG_TYPE = pg_sys::Tuplesortstate;
//!     ST_CHECK_FOR_INTERRUPTS;
//!     ST_SCOPE = static;
//!     ST_DECLARE;
//!     ST_DEFINE;
//! }
//!
//! st_sort! {
//!     ST_SORT = qsort_ssup;
//!     ST_ELEMENT_TYPE = SortTuple;
//!     ST_COMPARE(a, b, ssup) =
//!         ApplySortComparator((*a).datum1, (*a).isnull1,
//!                             (*b).datum1, (*b).isnull1, ssup);
//!     ST_COMPARE_ARG_TYPE = SortSupportData;
//!     ST_CHECK_FOR_INTERRUPTS;
//!     ST_SCOPE = static;
//!     ST_DEFINE;
//! }
//! ```
//!
//! The parameters may be given in any order.  Outer attributes written
//! before them (`#[allow(dead_code)]`) are put on the generated function.
//! Supported:
//!
//! * `ST_SORT = name;` (required): the name of the generated function.
//! * `ST_ELEMENT_TYPE = T;` or `ST_ELEMENT_TYPE_VOID;` (one is required).
//!   With ST_ELEMENT_TYPE_VOID the function takes `*mut c_void` data and an
//!   `element_size: usize` argument after `n`, and works on bytes, as the C
//!   does.
//! * One of `ST_COMPARE_RUNTIME_POINTER;`, `ST_COMPARE(a, b) = expr;` or
//!   `ST_COMPARE(a, b, arg) = expr;` (the last only with
//!   ST_COMPARE_ARG_TYPE, the second only without, as in the C).  In an
//!   expression, `a` and `b` are `*mut T` (`*mut u8` for
//!   ST_ELEMENT_TYPE_VOID, the C's ST_POINTER_TYPE) and `arg` is
//!   `*mut ArgType`; the expression has type `c_int`.  It is evaluated
//!   where the C's DO_COMPARE is, through an always-inlined function.
//! * `ST_COMPARATOR_TYPE_NAME = Type;` with ST_COMPARE_RUNTIME_POINTER: the
//!   type of the `compare` argument.  Without it the type is the one the
//!   header's typedef `<name>_compare_function` names, written out:
//!   `Option<unsafe extern "C" fn(*const T, *const T[, *mut ArgType]) -> c_int>`
//!   (`*const c_void` for ST_ELEMENT_TYPE_VOID).  The typedef itself is not
//!   generated (macro_rules cannot paste names); a caller that needs the
//!   type names it as above.  The comparator is called through
//!   `unwrap_unchecked()`, as RULES.md section 3 says for C function
//!   pointers.
//! * `ST_COMPARE_ARG_TYPE = Type;`: the function takes `arg: *mut Type`
//!   last (`ST_COMPARE_ARG_TYPE = c_void;` for the C's `void`).
//! * `ST_CHECK_FOR_INTERRUPTS;`
//! * `ST_SCOPE = static;` (or `static inline`): a private Rust-ABI
//!   function.  `ST_SCOPE;` (empty, external linkage in the C): a
//!   `#[unsafe(no_mangle)] pub unsafe extern "C" fn` with the C's name.
//!   One of the two is required.
//! * `ST_DECLARE;` and `ST_DEFINE;` are accepted and have no effect: Rust
//!   needs no forward declaration, and the function is always defined.
//!   (A header that only declares, with ST_DECLARE and no ST_DEFINE, has no
//!   use for this macro.)
//!
//! Only ST_ELEMENT_TYPE with ST_COMPARE_RUNTIME_POINTER and
//! ST_COMPARE_ARG_TYPE, and ST_ELEMENT_TYPE with ST_COMPARE(a, b, arg), both
//! with ST_CHECK_FOR_INTERRUPTS and ST_SCOPE static, have been tested side
//! by side with the C (tuplesort.c's qsort_tuple and qsort_ssup), plus
//! ST_ELEMENT_TYPE_VOID with ST_COMPARE_RUNTIME_POINTER,
//! ST_COMPARATOR_TYPE_NAME and ST_COMPARE_ARG_TYPE (qsort_arg), plus
//! ST_ELEMENT_TYPE with a two-argument ST_COMPARE and no ST_COMPARE_ARG_TYPE
//! or ST_CHECK_FOR_INTERRUPTS (bufmgr.c's sort_checkpoint_bufferids, which
//! also covers sort_pending_writebacks), plus ST_ELEMENT_TYPE_VOID with
//! ST_COMPARE_RUNTIME_POINTER, ST_COMPARATOR_TYPE_NAME, ST_COMPARE_ARG_TYPE,
//! ST_CHECK_FOR_INTERRUPTS and an empty ST_SCOPE (qsort_interruptible.c).
//! The first port that uses another combination tests it.
//!
//! The helper functions ST_MED3, ST_SWAP and ST_SWAPN of the C are local
//! functions inside the generated one (`med3`, `swap`, `swapn`), with the
//! C's bodies; med3 is `#[inline(never)]` as the C's is `pg_noinline`.
//!
//! Pointer differences: the C computes `pa - a` and friends as ptrdiff_t
//! when the element type is known and partly in size_t (`pn - pd -
//! element_size`) for ST_ELEMENT_TYPE_VOID.  Every such difference is
//! non-negative where it is taken (each pointer pair is ordered by the
//! partitioning loop), so both are computed here as `usize` with the same
//! values.

/// The sort function generated by `lib/sort_template.h`.  See the module
/// documentation for the parameters.
#[macro_export]
macro_rules! st_sort {
    /*
     * Parsing.  The options are taken one at a time into seven fields:
     * [name] [element] [comparator type name] [compare] [arg type]
     * [check for interrupts] [scope].
     */
    (@parse $ax:tt [$($n:tt)*] $e:tt $tn:tt $c:tt $at:tt $cfi:tt $sc:tt) => {
        $crate::st_sort!(@elem $ax [$($n)*] $e $tn $c $at $cfi $sc);
    };
    (@parse $ax:tt $n:tt $e:tt $tn:tt $c:tt $at:tt $cfi:tt $sc:tt
        ST_SORT = $name:ident; $($rest:tt)*) => {
        $crate::st_sort!(@parse $ax [$name] $e $tn $c $at $cfi $sc $($rest)*);
    };
    (@parse $ax:tt $n:tt $e:tt $tn:tt $c:tt $at:tt $cfi:tt $sc:tt
        ST_ELEMENT_TYPE = $t:ty; $($rest:tt)*) => {
        $crate::st_sort!(@parse $ax $n [type $t] $tn $c $at $cfi $sc $($rest)*);
    };
    (@parse $ax:tt $n:tt $e:tt $tn:tt $c:tt $at:tt $cfi:tt $sc:tt
        ST_ELEMENT_TYPE_VOID; $($rest:tt)*) => {
        $crate::st_sort!(@parse $ax $n [void] $tn $c $at $cfi $sc $($rest)*);
    };
    (@parse $ax:tt $n:tt $e:tt $tn:tt $c:tt $at:tt $cfi:tt $sc:tt
        ST_COMPARATOR_TYPE_NAME = $t:ty; $($rest:tt)*) => {
        $crate::st_sort!(@parse $ax $n $e [$t] $c $at $cfi $sc $($rest)*);
    };
    (@parse $ax:tt $n:tt $e:tt $tn:tt $c:tt $at:tt $cfi:tt $sc:tt
        ST_COMPARE_RUNTIME_POINTER; $($rest:tt)*) => {
        $crate::st_sort!(@parse $ax $n $e $tn [runtime] $at $cfi $sc $($rest)*);
    };
    (@parse $ax:tt $n:tt $e:tt $tn:tt $c:tt $at:tt $cfi:tt $sc:tt
        ST_COMPARE($a:ident, $b:ident) = $x:expr; $($rest:tt)*) => {
        $crate::st_sort!(@parse $ax $n $e $tn [expr2 ($a, $b) { $x }] $at $cfi $sc $($rest)*);
    };
    (@parse $ax:tt $n:tt $e:tt $tn:tt $c:tt $at:tt $cfi:tt $sc:tt
        ST_COMPARE($a:ident, $b:ident, $g:ident) = $x:expr; $($rest:tt)*) => {
        $crate::st_sort!(@parse $ax $n $e $tn [expr3 ($a, $b, $g) { $x }] $at $cfi $sc $($rest)*);
    };
    (@parse $ax:tt $n:tt $e:tt $tn:tt $c:tt $at:tt $cfi:tt $sc:tt
        ST_COMPARE_ARG_TYPE = $t:ty; $($rest:tt)*) => {
        $crate::st_sort!(@parse $ax $n $e $tn $c [$t] $cfi $sc $($rest)*);
    };
    (@parse $ax:tt $n:tt $e:tt $tn:tt $c:tt $at:tt $cfi:tt $sc:tt
        ST_CHECK_FOR_INTERRUPTS; $($rest:tt)*) => {
        $crate::st_sort!(@parse $ax $n $e $tn $c $at [true] $sc $($rest)*);
    };
    (@parse $ax:tt $n:tt $e:tt $tn:tt $c:tt $at:tt $cfi:tt $sc:tt
        ST_SCOPE = static; $($rest:tt)*) => {
        $crate::st_sort!(@parse $ax $n $e $tn $c $at $cfi [static] $($rest)*);
    };
    (@parse $ax:tt $n:tt $e:tt $tn:tt $c:tt $at:tt $cfi:tt $sc:tt
        ST_SCOPE = static inline; $($rest:tt)*) => {
        $crate::st_sort!(@parse $ax $n $e $tn $c $at $cfi [static] $($rest)*);
    };
    (@parse $ax:tt $n:tt $e:tt $tn:tt $c:tt $at:tt $cfi:tt $sc:tt
        ST_SCOPE; $($rest:tt)*) => {
        $crate::st_sort!(@parse $ax $n $e $tn $c $at $cfi [extern] $($rest)*);
    };
    (@parse $ax:tt $n:tt $e:tt $tn:tt $c:tt $at:tt $cfi:tt $sc:tt
        ST_DECLARE; $($rest:tt)*) => {
        $crate::st_sort!(@parse $ax $n $e $tn $c $at $cfi $sc $($rest)*);
    };
    (@parse $ax:tt $n:tt $e:tt $tn:tt $c:tt $at:tt $cfi:tt $sc:tt
        ST_DEFINE; $($rest:tt)*) => {
        $crate::st_sort!(@parse $ax $n $e $tn $c $at $cfi $sc $($rest)*);
    };

    /*
     * Element type: ST_POINTER_TYPE, the type of the data argument and of
     * the comparator's arguments, ST_POINTER_STEP, the element_size
     * argument and DO_SWAP.
     */
    (@elem $ax:tt [$name:ident] [type $t:ty] $tn:tt $c:tt $at:tt $cfi:tt $sc:tt) => {
        $crate::st_sort!(@cmp $ax [$name] [$t] [$t] [1usize] [] []
            (sa, sb) { swap(sa, sb) }
            $tn $c $at $cfi $sc);
    };
    (@elem $ax:tt [$name:ident] [void] $tn:tt $c:tt $at:tt $cfi:tt $sc:tt) => {
        $crate::st_sort!(@cmp $ax [$name] [u8] [::core::ffi::c_void] [element_size]
            [, element_size: usize] [, element_size]
            (sa, sb) { swapn(sa, sb, element_size) }
            $tn $c $at $cfi $sc);
    };

    /*
     * Comparison: the compare and arg arguments (ST_SORT_PROTO_COMPARE,
     * ST_SORT_PROTO_ARG and their INVOKE twins) and DO_COMPARE.
     */
    (@cmp $ax:tt $name:tt $pt:tt [$dt:ty] $step:tt $sp:tt $si:tt $sw:tt $swb:tt
        [] [runtime] [] $cfi:tt $sc:tt) => {
        $crate::st_sort!(@cmp $ax $name $pt [$dt] $step $sp $si $sw $swb
            [::core::option::Option<
                unsafe extern "C" fn(*const $dt, *const $dt) -> ::core::ffi::c_int>]
            [runtime] [] $cfi $sc);
    };
    (@cmp $ax:tt $name:tt $pt:tt [$dt:ty] $step:tt $sp:tt $si:tt $sw:tt $swb:tt
        [] [runtime] [$at:ty] $cfi:tt $sc:tt) => {
        $crate::st_sort!(@cmp $ax $name $pt [$dt] $step $sp $si $sw $swb
            [::core::option::Option<
                unsafe extern "C" fn(*const $dt, *const $dt, *mut $at) -> ::core::ffi::c_int>]
            [runtime] [$at] $cfi $sc);
    };
    (@cmp $ax:tt $name:tt $pt:tt $dt:tt $step:tt $sp:tt $si:tt $sw:tt $swb:tt
        [$tn:ty] [runtime] [] $cfi:tt $sc:tt) => {
        $crate::st_sort!(@scope $sc $ax $name $pt $dt $step $sp $si $sw $swb
            [, compare: $tn] [, compare]
            (ca, cb) { compare.unwrap_unchecked()(ca as *const _, cb as *const _) }
            $cfi);
    };
    (@cmp $ax:tt $name:tt $pt:tt $dt:tt $step:tt $sp:tt $si:tt $sw:tt $swb:tt
        [$tn:ty] [runtime] [$at:ty] $cfi:tt $sc:tt) => {
        $crate::st_sort!(@scope $sc $ax $name $pt $dt $step $sp $si $sw $swb
            [, compare: $tn, arg: *mut $at] [, compare, arg]
            (ca, cb) { compare.unwrap_unchecked()(ca as *const _, cb as *const _, arg) }
            $cfi);
    };
    (@cmp $ax:tt $name:tt $pt:tt $dt:tt $step:tt $sp:tt $si:tt $sw:tt $swb:tt
        [] [expr2 ($a:ident, $b:ident) $x:block] [] $cfi:tt $sc:tt) => {
        $crate::st_sort!(@scope $sc $ax $name $pt $dt $step $sp $si $sw $swb
            [] []
            ($a, $b) $x
            $cfi);
    };
    (@cmp $ax:tt $name:tt $pt:tt $dt:tt $step:tt $sp:tt $si:tt $sw:tt $swb:tt
        [] [expr3 ($a:ident, $b:ident, $g:ident) $x:block] [$at:ty] $cfi:tt $sc:tt) => {
        $crate::st_sort!(@scope $sc $ax $name $pt $dt $step $sp $si $sw $swb
            [, $g: *mut $at] [, $g]
            ($a, $b) $x
            $cfi);
    };

    /* ST_SCOPE */
    (@scope [static] $($rest:tt)*) => {
        $crate::st_sort!(@define [] [] $($rest)*);
    };
    (@scope [extern] $($rest:tt)*) => {
        $crate::st_sort!(@define [#[unsafe(no_mangle)] pub] [extern "C"] $($rest)*);
    };

    /* ST_DEFINE: the functions. */
    (@define [$($vis:tt)*] [$($abi:tt)*] [$(#[$m:meta])*] [$name:ident] [$pt:ty] [$dt:ty] [$step:expr]
        [$($sp:tt)*] [$($si:tt)*] ($sa:ident, $sb:ident) $swb:block
        [$($cp:tt)*] [$($ci:tt)*] ($ca:ident, $cb:ident) $cmpb:block
        [$cfi:tt]) => {
        /*
         * Sort an array.
         */
        $(#[$m])*
        $($vis)* unsafe $($abi)* fn $name(data: *mut $dt, n: usize $($sp)* $($cp)*) {
            /* DO_COMPARE */
            #[inline(always)]
            #[allow(unused_unsafe)]
            unsafe fn do_compare($ca: *mut $pt, $cb: *mut $pt $($cp)*) -> ::core::ffi::c_int {
                unsafe { $cmpb }
            }

            /*
             * Find the median of three values.  Currently, performance seems to be best
             * if the comparator is inlined here, but the med3 function is not inlined
             * in the qsort function.
             *
             * Refer to the comment at the top of this file for known caveats to consider
             * when writing inlined comparator functions.
             */
            #[inline(never)]
            unsafe fn med3(a: *mut $pt, b: *mut $pt, c: *mut $pt $($cp)*) -> *mut $pt {
                unsafe {
                    if do_compare(a, b $($ci)*) < 0 {
                        if do_compare(b, c $($ci)*) < 0 {
                            b
                        } else if do_compare(a, c $($ci)*) < 0 {
                            c
                        } else {
                            a
                        }
                    } else if do_compare(b, c $($ci)*) > 0 {
                        b
                    } else if do_compare(a, c $($ci)*) < 0 {
                        a
                    } else {
                        c
                    }
                }
            }

            #[inline(always)]
            #[allow(dead_code)]
            unsafe fn swap(a: *mut $pt, b: *mut $pt) {
                unsafe {
                    let tmp: $pt = ::core::ptr::read(a);

                    ::core::ptr::write(a, ::core::ptr::read(b));
                    ::core::ptr::write(b, tmp);
                }
            }

            #[inline(always)]
            unsafe fn swapn(a: *mut $pt, b: *mut $pt, n: usize) {
                let mut i: usize = 0;
                while i < n {
                    unsafe { swap(a.add(i), b.add(i)) };
                    i += 1;
                }
            }

            /* DO_SWAP */
            #[inline(always)]
            unsafe fn do_swap($sa: *mut $pt, $sb: *mut $pt $($sp)*) {
                unsafe { $swb }
            }

            /* DO_CHECK_FOR_INTERRUPTS */
            #[inline(always)]
            unsafe fn do_check_for_interrupts() {
                if $cfi {
                    unsafe { $crate::CHECK_FOR_INTERRUPTS() };
                }
            }

            unsafe {
                let mut n: usize = n;
                let mut a: *mut $pt = data as *mut $pt;
                let mut pa: *mut $pt;
                let mut pb: *mut $pt;
                let mut pc: *mut $pt;
                let mut pd: *mut $pt;
                let mut pl: *mut $pt;
                let mut pm: *mut $pt;
                let mut pn: *mut $pt;
                let mut d1: usize;
                let mut d2: usize;
                let mut r: ::core::ffi::c_int;
                let mut presorted: ::core::ffi::c_int;

                /* loop: */
                loop {
                    do_check_for_interrupts();
                    if n < 7 {
                        /*
                         * Not strictly necessary, but a caller may pass a NULL pointer input
                         * and zero length, and this silences warnings about applying offsets
                         * to NULL pointers.
                         */
                        if n < 2 {
                            return;
                        }

                        pm = a.add($step);
                        while pm < a.add(n * $step) {
                            pl = pm;
                            while pl > a && do_compare(pl.sub($step), pl $($ci)*) > 0 {
                                do_swap(pl, pl.sub($step) $($si)*);
                                pl = pl.sub($step);
                            }
                            pm = pm.add($step);
                        }
                        return;
                    }
                    presorted = 1;
                    pm = a.add($step);
                    while pm < a.add(n * $step) {
                        do_check_for_interrupts();
                        if do_compare(pm.sub($step), pm $($ci)*) > 0 {
                            presorted = 0;
                            break;
                        }
                        pm = pm.add($step);
                    }
                    if presorted != 0 {
                        return;
                    }
                    pm = a.add((n / 2) * $step);
                    if n > 7 {
                        pl = a;
                        pn = a.add((n - 1) * $step);
                        if n > 40 {
                            let d: usize = (n / 8) * $step;

                            pl = med3(pl, pl.add(d), pl.add(2 * d) $($ci)*);
                            pm = med3(pm.sub(d), pm, pm.add(d) $($ci)*);
                            pn = med3(pn.sub(2 * d), pn.sub(d), pn $($ci)*);
                        }
                        pm = med3(pl, pm, pn $($ci)*);
                    }
                    do_swap(a, pm $($si)*);
                    pb = a.add($step);
                    pa = pb;
                    pd = a.add((n - 1) * $step);
                    pc = pd;
                    loop {
                        while pb <= pc && {
                            r = do_compare(pb, a $($ci)*);
                            r <= 0
                        } {
                            if r == 0 {
                                do_swap(pa, pb $($si)*);
                                pa = pa.add($step);
                            }
                            pb = pb.add($step);
                            do_check_for_interrupts();
                        }
                        while pb <= pc && {
                            r = do_compare(pc, a $($ci)*);
                            r >= 0
                        } {
                            if r == 0 {
                                do_swap(pc, pd $($si)*);
                                pd = pd.sub($step);
                            }
                            pc = pc.sub($step);
                            do_check_for_interrupts();
                        }
                        if pb > pc {
                            break;
                        }
                        do_swap(pb, pc $($si)*);
                        pb = pb.add($step);
                        pc = pc.sub($step);
                    }
                    pn = a.add(n * $step);
                    /* every difference below is non-negative; see the module comment */
                    d1 = $crate::Min(pa.offset_from(a) as usize, pb.offset_from(pa) as usize);
                    swapn(a, pb.sub(d1), d1);
                    d1 = $crate::Min(
                        pd.offset_from(pc) as usize,
                        pn.offset_from(pd) as usize - $step,
                    );
                    swapn(pb, pn.sub(d1), d1);
                    d1 = pb.offset_from(pa) as usize;
                    d2 = pd.offset_from(pc) as usize;
                    if d1 <= d2 {
                        /* Recurse on left partition, then iterate on right partition */
                        $name(a as *mut $dt, d1 / $step $($si)* $($ci)*);

                        /* Iterate rather than recurse to save stack space */
                        /* DO_SORT(pn - d2, d2 / ST_POINTER_STEP) */
                        a = pn.sub(d2);
                        n = d2 / $step;
                        continue;
                    } else {
                        /* Recurse on right partition, then iterate on left partition */
                        $name(pn.sub(d2) as *mut $dt, d2 / $step $($si)* $($ci)*);

                        /* Iterate rather than recurse to save stack space */
                        /* DO_SORT(a, d1 / ST_POINTER_STEP) */
                        n = d1 / $step;
                        continue;
                    }
                }
            }
        }
    };

    /* Entry. */
    (@attrs [$($a:tt)*] #[$m:meta] $($rest:tt)*) => {
        $crate::st_sort!(@attrs [$($a)* #[$m]] $($rest)*);
    };
    (@attrs $a:tt $($opts:tt)*) => {
        $crate::st_sort!(@parse $a [] [] [] [] [] [false] [] $($opts)*);
    };
    ($($opts:tt)*) => {
        $crate::st_sort!(@attrs [] $($opts)*);
    };
}

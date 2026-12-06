//! Twins of the macros and inline functions in src/include/nodes/pg_list.h.

use core::ffi::*;

use crate::*;

/// The *only* valid representation of an empty list is NIL; in other
/// words, a non-NIL list is guaranteed to have length >= 1.
///
/// `#define NIL ((List *) NULL)`
pub const NIL: *mut List = core::ptr::null_mut();

/// Fetch list's length
///
/// ```c
/// static inline int
/// list_length(const List *l)
/// {
///     return l ? l->length : 0;
/// }
/// ```
#[inline(always)]
pub unsafe fn list_length(l: *const List) -> c_int {
    if !l.is_null() { (*l).length } else { 0 }
}

/// Fetch address of list's first cell; NULL if empty list
///
/// ```c
/// static inline ListCell *
/// list_head(const List *l)
/// {
///     return l ? &l->elements[0] : NULL;
/// }
/// ```
#[inline(always)]
pub unsafe fn list_head(l: *const List) -> *mut ListCell {
    if !l.is_null() {
        (*l).elements.offset(0)
    } else {
        core::ptr::null_mut()
    }
}

/// Fetch address of list's second cell, if it has one, else NULL
///
/// ```c
/// static inline ListCell *
/// list_second_cell(const List *l)
/// {
///     if (l && l->length >= 2)
///         return &l->elements[1];
///     else
///         return NULL;
/// }
/// ```
#[inline(always)]
pub unsafe fn list_second_cell(l: *const List) -> *mut ListCell {
    if !l.is_null() && (*l).length >= 2 {
        (*l).elements.offset(1)
    } else {
        core::ptr::null_mut()
    }
}

/*
 * Macros to access the data values within List cells.
 *
 * Note that with the exception of the "xxx_node" macros, these are
 * lvalues and can be assigned to.
 *
 * Being lvalues, each twin returns the address of the cell's field, to be
 * dereferenced where the C reads or assigns it.
 */

/// `#define lfirst(lc) ((lc)->ptr_value)`
#[inline(always)]
pub unsafe fn lfirst(lc: *const ListCell) -> *mut *mut c_void {
    &raw mut (*(lc as *mut ListCell)).ptr_value
}

/// `#define lfirst_int(lc) ((lc)->int_value)`
#[inline(always)]
pub unsafe fn lfirst_int(lc: *const ListCell) -> *mut c_int {
    &raw mut (*(lc as *mut ListCell)).int_value
}

/// `#define lfirst_oid(lc) ((lc)->oid_value)`
///
/// The twin is the macro read as a value.  Where the C assigns through it,
/// write the field.
#[inline(always)]
pub unsafe fn lfirst_oid(lc: *const ListCell) -> Oid {
    (*lc).oid_value
}

/// `#define lfirst_xid(lc) ((lc)->xid_value)`
///
/// An lvalue, like lfirst_int: the twin returns the address of the cell's
/// TransactionId.
#[inline(always)]
pub unsafe fn lfirst_xid(lc: *const ListCell) -> *mut TransactionId {
    &raw mut (*(lc as *mut ListCell)).xid_value
}

/// `#define lfirst_node(type,lc) castNode(type, lfirst(lc))`
///
/// As for castNode, the caller writes the type as the type parameter and
/// the tag out: `lfirst_node(A_Indices, lc)` becomes
/// `lfirst_node::<A_Indices>(T_A_Indices, lc)`.
#[inline(always)]
pub unsafe fn lfirst_node<T>(_type_: NodeTag, lc: *const ListCell) -> *mut T {
    castNode::<T, c_void>(_type_, *lfirst(lc))
}

/// `#define linitial(l) lfirst(list_nth_cell(l, 0))`
///
/// An lvalue, like lfirst: the twin returns the address of the cell's
/// pointer, which the caller dereferences.
#[inline(always)]
pub unsafe fn linitial(l: *const List) -> *mut *mut c_void {
    lfirst(list_nth_cell(l, 0))
}

/// `#define linitial_int(l) lfirst_int(list_nth_cell(l, 0))`
///
/// An lvalue, like lfirst_int.
#[inline(always)]
pub unsafe fn linitial_int(l: *const List) -> *mut c_int {
    lfirst_int(list_nth_cell(l, 0))
}

/// `#define lsecond(l) lfirst(list_nth_cell(l, 1))`
///
/// An lvalue, like linitial.
#[inline(always)]
pub unsafe fn lsecond(l: *const List) -> *mut *mut c_void {
    lfirst(list_nth_cell(l, 1))
}

/// `#define lthird(l) lfirst(list_nth_cell(l, 2))`
///
/// An lvalue, like linitial.
#[inline(always)]
pub unsafe fn lthird(l: *const List) -> *mut *mut c_void {
    lfirst(list_nth_cell(l, 2))
}

/// `#define llast(l) lfirst(list_last_cell(l))`
///
/// An lvalue, like linitial.
#[inline(always)]
pub unsafe fn llast(l: *const List) -> *mut *mut c_void {
    lfirst(list_last_cell(l))
}

/// `#define linitial_node(type,l) castNode(type, linitial(l))`
///
/// As for lfirst_node, the caller writes the type as the type parameter and
/// the tag out.
#[inline(always)]
pub unsafe fn linitial_node<T>(_type_: NodeTag, l: *const List) -> *mut T {
    castNode::<T, c_void>(_type_, *linitial(l))
}

/// `#define lsecond_node(type,l) castNode(type, lsecond(l))`
#[inline(always)]
pub unsafe fn lsecond_node<T>(_type_: NodeTag, l: *const List) -> *mut T {
    castNode::<T, c_void>(_type_, *lsecond(l))
}

/// `#define lthird_node(type,l) castNode(type, lthird(l))`
#[inline(always)]
pub unsafe fn lthird_node<T>(_type_: NodeTag, l: *const List) -> *mut T {
    castNode::<T, c_void>(_type_, *lthird(l))
}

/// `#define llast_node(type,l) castNode(type, llast(l))`
#[inline(always)]
pub unsafe fn llast_node<T>(_type_: NodeTag, l: *const List) -> *mut T {
    castNode::<T, c_void>(_type_, *llast(l))
}

/// `#define lfourth(l) lfirst(list_nth_cell(l, 3))`
///
/// An lvalue, like linitial.
#[inline(always)]
pub unsafe fn lfourth(l: *const List) -> *mut *mut c_void {
    lfirst(list_nth_cell(l, 3))
}

/// `#define linitial_oid(l) lfirst_oid(list_nth_cell(l, 0))`
#[inline(always)]
pub unsafe fn linitial_oid(l: *const List) -> Oid {
    lfirst_oid(list_nth_cell(l, 0))
}

/// `#define llast_int(l) lfirst_int(list_last_cell(l))`
///
/// An lvalue, like lfirst_int: the twin returns the address of the cell's
/// int, which the caller dereferences.
#[inline(always)]
pub unsafe fn llast_int(l: *const List) -> *mut c_int {
    lfirst_int(list_last_cell(l))
}

/// `#define llast_oid(l) lfirst_oid(list_last_cell(l))`
#[inline(always)]
pub unsafe fn llast_oid(l: *const List) -> Oid {
    lfirst_oid(list_last_cell(l))
}

/// `#define llast_xid(l) lfirst_xid(list_last_cell(l))`
///
/// An lvalue, like lfirst_xid.
#[inline(always)]
pub unsafe fn llast_xid(l: *const List) -> *mut TransactionId {
    lfirst_xid(list_last_cell(l))
}

/*
 * Convenience macros for building fixed-length lists
 */

/// ```c
/// static inline ListCell
/// list_make_ptr_cell(void *v)
/// ```
#[inline(always)]
pub fn list_make_ptr_cell<T>(v: *mut T) -> ListCell {
    ListCell {
        ptr_value: v as *mut c_void,
    }
}

/// ```c
/// static inline ListCell
/// list_make_int_cell(int v)
/// {
///     ListCell    c;
///
///     c.int_value = v;
///     return c;
/// }
/// ```
#[inline(always)]
pub fn list_make_int_cell(v: c_int) -> ListCell {
    ListCell { int_value: v }
}

/// ```c
/// static inline ListCell
/// list_make_oid_cell(Oid v)
/// {
///     ListCell    c;
///
///     c.oid_value = v;
///     return c;
/// }
/// ```
#[inline(always)]
pub fn list_make_oid_cell(v: Oid) -> ListCell {
    ListCell { oid_value: v }
}

/// ```c
/// #define list_make1(x1) \
///     list_make1_impl(T_List, list_make_ptr_cell(x1))
/// ```
#[inline(always)]
pub unsafe fn list_make1<T>(x1: *mut T) -> *mut List {
    list_make1_impl(T_List, list_make_ptr_cell(x1))
}

/// ```c
/// #define list_make2(x1,x2) \
///     list_make2_impl(T_List, list_make_ptr_cell(x1), list_make_ptr_cell(x2))
/// ```
#[inline(always)]
pub unsafe fn list_make2<T, U>(x1: *mut T, x2: *mut U) -> *mut List {
    list_make2_impl(T_List, list_make_ptr_cell(x1), list_make_ptr_cell(x2))
}

/// ```c
/// #define list_make3(x1,x2,x3) \
///     list_make3_impl(T_List, list_make_ptr_cell(x1), list_make_ptr_cell(x2), \
///                     list_make_ptr_cell(x3))
/// ```
#[inline(always)]
pub unsafe fn list_make3<T, U, V>(x1: *mut T, x2: *mut U, x3: *mut V) -> *mut List {
    list_make3_impl(
        T_List,
        list_make_ptr_cell(x1),
        list_make_ptr_cell(x2),
        list_make_ptr_cell(x3),
    )
}

/// ```c
/// #define list_make1_int(x1) \
///     list_make1_impl(T_IntList, list_make_int_cell(x1))
/// ```
#[inline(always)]
pub unsafe fn list_make1_int(x1: c_int) -> *mut List {
    list_make1_impl(T_IntList, list_make_int_cell(x1))
}

/// ```c
/// #define list_make1_oid(x1) \
///     list_make1_impl(T_OidList, list_make_oid_cell(x1))
/// ```
#[inline(always)]
pub unsafe fn list_make1_oid(x1: Oid) -> *mut List {
    list_make1_impl(T_OidList, list_make_oid_cell(x1))
}

/// Locate the n'th cell (counting from 0) of the list.
/// It is an assertion failure if there is no such cell.
///
/// ```c
/// static inline ListCell *
/// list_nth_cell(const List *list, int n)
/// {
///     Assert(list != NIL);
///     Assert(n >= 0 && n < list->length);
///     return &list->elements[n];
/// }
/// ```
#[inline(always)]
pub unsafe fn list_nth_cell(list: *const List, n: c_int) -> *mut ListCell {
    Assert!(list != NIL.cast_const());
    Assert!(n >= 0 && n < (*list).length);
    (*list).elements.offset(n as isize)
}

/// Return the index of the cell "c" within list "l".
///
/// ```c
/// static inline int
/// list_cell_number(const List *l, const ListCell *c)
/// {
///     Assert(c >= &l->elements[0] && c < &l->elements[l->length]);
///     return c - l->elements;
/// }
/// ```
///
/// The ptrdiff_t difference is converted to int at the return, as in C.
#[inline(always)]
pub unsafe fn list_cell_number(l: *const List, c: *const ListCell) -> c_int {
    Assert!(
        c >= (*l).elements.offset(0).cast_const()
            && c < (*l).elements.offset((*l).length as isize).cast_const()
    );
    c.offset_from((*l).elements) as c_int
}

/// Get the address of the next cell after "c" within list "l", or NULL if none.
///
/// ```c
/// static inline ListCell *
/// lnext(const List *l, const ListCell *c)
/// {
///     Assert(c >= &l->elements[0] && c < &l->elements[l->length]);
///     c++;
///     if (c < &l->elements[l->length])
///         return (ListCell *) c;
///     else
///         return NULL;
/// }
/// ```
#[inline(always)]
pub unsafe fn lnext(l: *const List, mut c: *const ListCell) -> *mut ListCell {
    Assert!(
        c >= (*l).elements.offset(0).cast_const()
            && c < (*l).elements.offset((*l).length as isize).cast_const()
    );
    c = c.offset(1);
    if c < (*l).elements.offset((*l).length as isize).cast_const() {
        c as *mut ListCell
    } else {
        core::ptr::null_mut()
    }
}

/// Return the last cell in a non-NIL List.
#[inline(always)]
pub unsafe fn list_last_cell(list: *const List) -> *mut ListCell {
    /* Assert(list != NIL) */
    Assert!(!list.is_null());
    (*list).elements.offset(((*list).length - 1) as isize)
}

/// Return the pointer value contained in the n'th element of the
/// specified list. (List elements begin at 0.)
///
/// ```c
/// static inline void *
/// list_nth(const List *list, int n)
/// {
///     Assert(IsA(list, List));
///     return lfirst(list_nth_cell(list, n));
/// }
/// ```
#[inline(always)]
pub unsafe fn list_nth(list: *const List, n: c_int) -> *mut c_void {
    Assert!(IsA(list, T_List));
    *lfirst(list_nth_cell(list, n))
}

/// `#define list_nth_node(type,list,n) castNode(type, list_nth(list, n))`
///
/// As for lfirst_node, the caller writes the type as the type parameter
/// and the tag out: `list_nth_node(Bitmapset, a, i)` becomes
/// `list_nth_node::<Bitmapset>(T_Bitmapset, a, i)`.
#[inline(always)]
pub unsafe fn list_nth_node<T>(_type_: NodeTag, list: *const List, n: c_int) -> *mut T {
    castNode::<T, c_void>(_type_, list_nth(list, n))
}

/// Return the integer value contained in the n'th element of the
/// specified list.
///
/// ```c
/// static inline int
/// list_nth_int(const List *list, int n)
/// {
///     Assert(IsA(list, IntList));
///     return lfirst_int(list_nth_cell(list, n));
/// }
/// ```
#[inline(always)]
pub unsafe fn list_nth_int(list: *const List, n: c_int) -> c_int {
    Assert!(IsA(list, T_IntList));
    *lfirst_int(list_nth_cell(list, n))
}

/// Return the OID value contained in the n'th element of the specified
/// list.
#[inline(always)]
pub unsafe fn list_nth_oid(list: *const List, n: c_int) -> Oid {
    /* Assert(IsA(list, OidList)) */
    Assert!(nodeTag(list) == T_OidList);
    lfirst_oid(list_nth_cell(list, n))
}

/// foreach -
///    a convenience macro for looping through a list
///
/// "cell" must be the name of a "ListCell *" variable; it's made to point
/// to each List element in turn.  "cell" will be NULL after normal exit from
/// the loop, but an early "break" will leave it pointing at the current
/// List element.
///
/// ```c
/// #define foreach(cell, lst) \
///     for (ForEachState cell##__state = {(lst), 0}; \
///          (cell##__state.l != NIL && \
///           cell##__state.i < cell##__state.l->length) ? \
///          (cell = &cell##__state.l->elements[cell##__state.i], true) : \
///          (cell = NULL, false); \
///          cell##__state.i++)
/// ```
///
/// The C macro is the head of a `for` statement.  The twin takes the loop
/// body as its last argument:
///
/// ```ignore
/// foreach!(l, search_path, {
///     ...
/// });
/// ```
///
/// `break` and `continue` in the body act on this loop, as in C.  So that a
/// `continue` still runs the `for` statement's step (`cell##__state.i++`),
/// the step is done at the top of every iteration but the first, instead of
/// at the bottom of the body.
///
/// The C macro's state variable is `cell##__state`, which the macros that
/// look inside the loop (foreach_current_index) paste together from the
/// cell's name.  A body that needs it names it, spelled out, as an extra
/// argument before the body:
///
/// ```ignore
/// foreach!(lc, list, lc__state, {
///     let i: c_int = foreach_current_index!(lc__state);
/// });
/// ```
///
/// Without it, the state variable is local to the macro, as before.
#[macro_export]
macro_rules! foreach {
    ($cell:ident, $lst:expr, $state:ident, $body:block) => {{
        let mut $state = $crate::ForEachState { l: $lst, i: 0 };
        let mut __first: bool = true;
        #[allow(unused_assignments)]
        loop {
            if !__first {
                $state.i += 1;
            }
            __first = false;
            if !$state.l.is_null() && $state.i < (*$state.l).length {
                $cell = (*$state.l).elements.offset($state.i as isize);
            } else {
                $cell = ::core::ptr::null_mut();
                break;
            }
            $body
        }
    }};
    ($cell:ident, $lst:expr, $body:block) => {
        $crate::foreach!($cell, $lst, __state, $body)
    };
}

/// for_each_from -
///    Like foreach(), but start from the N'th (zero-based) list element,
///    not necessarily the first one.
///
/// It's okay for N to exceed the list length, but not for it to be negative.
///
/// The caveats for foreach() apply equally here.
///
/// ```c
/// #define for_each_from(cell, lst, N) \
///     for (ForEachState cell##__state = for_each_from_setup(lst, N); \
///          (cell##__state.l != NIL && \
///           cell##__state.i < cell##__state.l->length) ? \
///          (cell = &cell##__state.l->elements[cell##__state.i], true) : \
///          (cell = NULL, false); \
///          cell##__state.i++)
/// ```
///
/// As for foreach!, the twin takes the loop body as its last argument, the
/// step is done at the top of every iteration but the first, and the state
/// variable can be named by an extra argument before the body.
#[macro_export]
macro_rules! for_each_from {
    ($cell:ident, $lst:expr, $n:expr, $state:ident, $body:block) => {{
        let mut $state = $crate::for_each_from_setup($lst, $n);
        let mut __first: bool = true;
        #[allow(unused_assignments)]
        loop {
            if !__first {
                $state.i += 1;
            }
            __first = false;
            if !$state.l.is_null() && $state.i < (*$state.l).length {
                $cell = (*$state.l).elements.offset($state.i as isize);
            } else {
                $cell = ::core::ptr::null_mut();
                break;
            }
            $body
        }
    }};
    ($cell:ident, $lst:expr, $n:expr, $body:block) => {
        $crate::for_each_from!($cell, $lst, $n, __state, $body)
    };
}

/// ```c
/// static inline ForEachState
/// for_each_from_setup(const List *lst, int N)
/// {
///     ForEachState r = {lst, N};
///
///     Assert(N >= 0);
///     return r;
/// }
/// ```
#[inline(always)]
pub unsafe fn for_each_from_setup(lst: *const List, N: c_int) -> ForEachState {
    let r: ForEachState = ForEachState { l: lst, i: N };

    Assert!(N >= 0);
    r
}

/// forboth -
///    a convenience macro for advancing through two linked lists
///    simultaneously.  This macro loops through both lists at the same
///    time, stopping when either list runs out of elements.  Depending
///    on the requirements of the call site, it may also be wise to
///    assert that the lengths of the two lists are equal.  (But, if they
///    are not, some callers rely on the ending cell values being separately
///    NULL or non-NULL as defined here; don't try to optimize that.)
///
/// ```c
/// #define forboth(cell1, list1, cell2, list2) \
///     for (ForBothState cell1##__state = {(list1), (list2), 0}; \
///          multi_for_advance_cell(cell1, cell1##__state, l1, i), \
///          multi_for_advance_cell(cell2, cell1##__state, l2, i), \
///          (cell1 != NULL && cell2 != NULL); \
///          cell1##__state.i++)
///
/// #define multi_for_advance_cell(cell, state, l, i) \
///     (cell = (state.l != NIL && state.i < state.l->length) ? \
///      &state.l->elements[state.i] : NULL)
/// ```
///
/// As for foreach!, the twin takes the loop body as its last argument, and
/// the step (`cell1##__state.i++`) is done at the top of every iteration
/// but the first, so that `continue` in the body still runs it.  Both cells
/// are assigned before the test, as in C, so after the loop each is NULL or
/// not separately.
///
/// The C macro's state variable is `cell1##__state`, which
/// foreach_current_index(cell1) names.  A body that needs it names it,
/// spelled out, as an extra argument before the body, as for foreach!:
///
/// ```ignore
/// forboth!(lca, a, lcb, b, lca__state, {
///     let i: c_int = foreach_current_index!(lca__state);
/// });
/// ```
#[macro_export]
macro_rules! forboth {
    ($cell1:ident, $list1:expr, $cell2:ident, $list2:expr, $body:block) => {
        $crate::forboth!($cell1, $list1, $cell2, $list2, __state, $body)
    };
    ($cell1:ident, $list1:expr, $cell2:ident, $list2:expr, $state:ident, $body:block) => {{
        let mut $state = $crate::ForBothState {
            l1: $list1,
            l2: $list2,
            i: 0,
        };
        let mut __first: bool = true;
        #[allow(unused_assignments)]
        loop {
            if !__first {
                $state.i += 1;
            }
            __first = false;
            $cell1 = if !$state.l1.is_null() && $state.i < (*$state.l1).length {
                (*$state.l1).elements.offset($state.i as isize)
            } else {
                ::core::ptr::null_mut()
            };
            $cell2 = if !$state.l2.is_null() && $state.i < (*$state.l2).length {
                (*$state.l2).elements.offset($state.i as isize)
            } else {
                ::core::ptr::null_mut()
            };
            if !(!$cell1.is_null() && !$cell2.is_null()) {
                break;
            }
            $body
        }
    }};
}

/// forthree -
///    the same for three lists
///
/// ```c
/// #define forthree(cell1, list1, cell2, list2, cell3, list3) \
///     for (ForThreeState cell1##__state = {(list1), (list2), (list3), 0}; \
///          multi_for_advance_cell(cell1, cell1##__state, l1, i), \
///          multi_for_advance_cell(cell2, cell1##__state, l2, i), \
///          multi_for_advance_cell(cell3, cell1##__state, l3, i), \
///          (cell1 != NULL && cell2 != NULL && cell3 != NULL); \
///          cell1##__state.i++)
/// ```
///
/// As for forboth!: the body is the last argument, the step is done at the
/// top of every iteration but the first, and all three cells are assigned
/// before the test.
#[macro_export]
macro_rules! forthree {
    ($cell1:ident, $list1:expr, $cell2:ident, $list2:expr, $cell3:ident, $list3:expr, $body:block) => {{
        let mut __state = $crate::ForThreeState {
            l1: $list1,
            l2: $list2,
            l3: $list3,
            i: 0,
        };
        let mut __first: bool = true;
        #[allow(unused_assignments)]
        loop {
            if !__first {
                __state.i += 1;
            }
            __first = false;
            $cell1 = if !__state.l1.is_null() && __state.i < (*__state.l1).length {
                (*__state.l1).elements.offset(__state.i as isize)
            } else {
                ::core::ptr::null_mut()
            };
            $cell2 = if !__state.l2.is_null() && __state.i < (*__state.l2).length {
                (*__state.l2).elements.offset(__state.i as isize)
            } else {
                ::core::ptr::null_mut()
            };
            $cell3 = if !__state.l3.is_null() && __state.i < (*__state.l3).length {
                (*__state.l3).elements.offset(__state.i as isize)
            } else {
                ::core::ptr::null_mut()
            };
            if !(!$cell1.is_null() && !$cell2.is_null() && !$cell3.is_null()) {
                break;
            }
            $body
        }
    }};
}

/// forfour -
///    the same for four lists
///
/// ```c
/// #define forfour(cell1, list1, cell2, list2, cell3, list3, cell4, list4) \
///     for (ForFourState cell1##__state = {(list1), (list2), (list3), (list4), 0}; \
///          multi_for_advance_cell(cell1, cell1##__state, l1, i), \
///          multi_for_advance_cell(cell2, cell1##__state, l2, i), \
///          multi_for_advance_cell(cell3, cell1##__state, l3, i), \
///          multi_for_advance_cell(cell4, cell1##__state, l4, i), \
///          (cell1 != NULL && cell2 != NULL && cell3 != NULL && cell4 != NULL); \
///          cell1##__state.i++)
/// ```
///
/// As for forboth!: the body is the last argument, the step is done at the
/// top of every iteration but the first, and all four cells are assigned
/// before the test.
#[macro_export]
macro_rules! forfour {
    ($cell1:ident, $list1:expr, $cell2:ident, $list2:expr, $cell3:ident, $list3:expr, $cell4:ident, $list4:expr, $body:block) => {{
        let mut __state = $crate::ForFourState {
            l1: $list1,
            l2: $list2,
            l3: $list3,
            l4: $list4,
            i: 0,
        };
        let mut __first: bool = true;
        #[allow(unused_assignments)]
        loop {
            if !__first {
                __state.i += 1;
            }
            __first = false;
            $cell1 = if !__state.l1.is_null() && __state.i < (*__state.l1).length {
                (*__state.l1).elements.offset(__state.i as isize)
            } else {
                ::core::ptr::null_mut()
            };
            $cell2 = if !__state.l2.is_null() && __state.i < (*__state.l2).length {
                (*__state.l2).elements.offset(__state.i as isize)
            } else {
                ::core::ptr::null_mut()
            };
            $cell3 = if !__state.l3.is_null() && __state.i < (*__state.l3).length {
                (*__state.l3).elements.offset(__state.i as isize)
            } else {
                ::core::ptr::null_mut()
            };
            $cell4 = if !__state.l4.is_null() && __state.i < (*__state.l4).length {
                (*__state.l4).elements.offset(__state.i as isize)
            } else {
                ::core::ptr::null_mut()
            };
            if !(!$cell1.is_null() && !$cell2.is_null() && !$cell3.is_null() && !$cell4.is_null()) {
                break;
            }
            $body
        }
    }};
}

/// forfive -
///    the same for five lists
///
/// ```c
/// #define forfive(cell1, list1, cell2, list2, cell3, list3, cell4, list4, cell5, list5) \
///     for (ForFiveState cell1##__state = {(list1), (list2), (list3), (list4), (list5), 0}; \
///          multi_for_advance_cell(cell1, cell1##__state, l1, i), \
///          multi_for_advance_cell(cell2, cell1##__state, l2, i), \
///          multi_for_advance_cell(cell3, cell1##__state, l3, i), \
///          multi_for_advance_cell(cell4, cell1##__state, l4, i), \
///          multi_for_advance_cell(cell5, cell1##__state, l5, i), \
///          (cell1 != NULL && cell2 != NULL && cell3 != NULL && \
///           cell4 != NULL && cell5 != NULL); \
///          cell1##__state.i++)
/// ```
///
/// As for forboth!: the body is the last argument, the step is done at the
/// top of every iteration but the first, and all five cells are assigned
/// before the test.
#[macro_export]
macro_rules! forfive {
    ($cell1:ident, $list1:expr, $cell2:ident, $list2:expr, $cell3:ident, $list3:expr, $cell4:ident, $list4:expr, $cell5:ident, $list5:expr, $body:block) => {{
        let mut __state = $crate::ForFiveState {
            l1: $list1,
            l2: $list2,
            l3: $list3,
            l4: $list4,
            l5: $list5,
            i: 0,
        };
        let mut __first: bool = true;
        #[allow(unused_assignments)]
        loop {
            if !__first {
                __state.i += 1;
            }
            __first = false;
            $cell1 = if !__state.l1.is_null() && __state.i < (*__state.l1).length {
                (*__state.l1).elements.offset(__state.i as isize)
            } else {
                ::core::ptr::null_mut()
            };
            $cell2 = if !__state.l2.is_null() && __state.i < (*__state.l2).length {
                (*__state.l2).elements.offset(__state.i as isize)
            } else {
                ::core::ptr::null_mut()
            };
            $cell3 = if !__state.l3.is_null() && __state.i < (*__state.l3).length {
                (*__state.l3).elements.offset(__state.i as isize)
            } else {
                ::core::ptr::null_mut()
            };
            $cell4 = if !__state.l4.is_null() && __state.i < (*__state.l4).length {
                (*__state.l4).elements.offset(__state.i as isize)
            } else {
                ::core::ptr::null_mut()
            };
            $cell5 = if !__state.l5.is_null() && __state.i < (*__state.l5).length {
                (*__state.l5).elements.offset(__state.i as isize)
            } else {
                ::core::ptr::null_mut()
            };
            if !(!$cell1.is_null()
                && !$cell2.is_null()
                && !$cell3.is_null()
                && !$cell4.is_null()
                && !$cell5.is_null())
            {
                break;
            }
            $body
        }
    }};
}

/// for_each_cell -
///    a convenience macro which loops through a list starting from a
///    specified cell
///
/// The caller must be sure that initcell is a member of the list.
///
/// ```c
/// #define for_each_cell(cell, lst, initcell) \
///     for (ForEachState cell##__state = for_each_cell_setup(lst, initcell); \
///          (cell##__state.l != NIL && \
///           cell##__state.i < cell##__state.l->length) ? \
///          (cell = &cell##__state.l->elements[cell##__state.i], true) : \
///          (cell = NULL, false); \
///          cell##__state.i++)
/// ```
///
/// As for foreach!, the twin takes the loop body as its last argument, and
/// the step is done at the top of every iteration but the first, so that
/// `continue` in the body still runs it.
#[macro_export]
macro_rules! for_each_cell {
    ($cell:ident, $lst:expr, $initcell:expr, $body:block) => {{
        let mut __state: $crate::ForEachState = $crate::for_each_cell_setup($lst, $initcell);
        let mut __first: bool = true;
        #[allow(unused_assignments)]
        loop {
            if !__first {
                __state.i += 1;
            }
            __first = false;
            if !__state.l.is_null() && __state.i < (*__state.l).length {
                $cell = (*__state.l).elements.offset(__state.i as isize);
            } else {
                $cell = ::core::ptr::null_mut();
                break;
            }
            $body
        }
    }};
}

/// ```c
/// static inline ForEachState
/// for_each_cell_setup(const List *lst, const ListCell *initcell)
/// {
///     ForEachState r = {lst,
///     initcell ? list_cell_number(lst, initcell) : list_length(lst)};
///
///     return r;
/// }
/// ```
#[inline(always)]
pub unsafe fn for_each_cell_setup(lst: *const List, initcell: *const ListCell) -> ForEachState {
    let r: ForEachState = ForEachState {
        l: lst,
        i: if !initcell.is_null() {
            list_cell_number(lst, initcell)
        } else {
            list_length(lst)
        },
    };

    r
}

/// for_both_cell -
///    a convenience macro which loops through two lists starting from the
///    specified cells of each. This macro loops through both lists at the same
///    time, stopping when either list runs out of elements.  Depending on the
///    requirements of the call site, it may also be wise to assert that the
///    lengths of the two lists are equal, and initcell1 and initcell2 are at
///    the same position in the respective lists.
///
/// The caveats for foreach() apply equally here.
///
/// ```c
/// #define for_both_cell(cell1, list1, initcell1, cell2, list2, initcell2) \
///     for (ForBothCellState cell1##__state = \
///              for_both_cell_setup(list1, initcell1, list2, initcell2); \
///          multi_for_advance_cell(cell1, cell1##__state, l1, i1), \
///          multi_for_advance_cell(cell2, cell1##__state, l2, i2), \
///          (cell1 != NULL && cell2 != NULL); \
///          cell1##__state.i1++, cell1##__state.i2++)
/// ```
///
/// As for forboth!: the body is the last argument, the step is done at the
/// top of every iteration but the first, and both cells are assigned before
/// the test, so after the loop each is NULL or not separately.
#[macro_export]
macro_rules! for_both_cell {
    ($cell1:ident, $list1:expr, $initcell1:expr, $cell2:ident, $list2:expr, $initcell2:expr, $body:block) => {{
        let mut __state: $crate::ForBothCellState =
            $crate::for_both_cell_setup($list1, $initcell1, $list2, $initcell2);
        let mut __first: bool = true;
        #[allow(unused_assignments)]
        loop {
            if !__first {
                __state.i1 += 1;
                __state.i2 += 1;
            }
            __first = false;
            $cell1 = if !__state.l1.is_null() && __state.i1 < (*__state.l1).length {
                (*__state.l1).elements.offset(__state.i1 as isize)
            } else {
                ::core::ptr::null_mut()
            };
            $cell2 = if !__state.l2.is_null() && __state.i2 < (*__state.l2).length {
                (*__state.l2).elements.offset(__state.i2 as isize)
            } else {
                ::core::ptr::null_mut()
            };
            if !(!$cell1.is_null() && !$cell2.is_null()) {
                break;
            }
            $body
        }
    }};
}

/// ```c
/// static inline ForBothCellState
/// for_both_cell_setup(const List *list1, const ListCell *initcell1,
///                     const List *list2, const ListCell *initcell2)
/// {
///     ForBothCellState r = {list1, list2,
///         initcell1 ? list_cell_number(list1, initcell1) : list_length(list1),
///     initcell2 ? list_cell_number(list2, initcell2) : list_length(list2)};
///
///     return r;
/// }
/// ```
#[inline(always)]
pub unsafe fn for_both_cell_setup(
    list1: *const List,
    initcell1: *const ListCell,
    list2: *const List,
    initcell2: *const ListCell,
) -> ForBothCellState {
    let r: ForBothCellState = ForBothCellState {
        l1: list1,
        l2: list2,
        i1: if !initcell1.is_null() {
            list_cell_number(list1, initcell1)
        } else {
            list_length(list1)
        },
        i2: if !initcell2.is_null() {
            list_cell_number(list2, initcell2)
        } else {
            list_length(list2)
        },
    };

    r
}

/// foreach_delete_current -
///    delete the current list element from the List associated with a
///    surrounding foreach() or foreach_*() loop, returning the new List
///    pointer; pass the name of the iterator variable.
///
/// This is similar to list_delete_cell(), but it also adjusts the loop's state
/// so that no list elements will be missed.  Do not delete elements from an
/// active foreach or foreach_* loop's list in any other way!
///
/// ```c
/// #define foreach_delete_current(lst, var_or_cell) \
///     ((List *) (var_or_cell##__state.l = list_delete_nth_cell(lst, var_or_cell##__state.i--)))
/// ```
///
/// As for foreach_current_index!, the caller writes out the state variable's
/// name: `foreach_delete_current(plans, lc)` becomes
/// `foreach_delete_current!(plans, lc__state)`, inside a foreach! given that
/// name.  The post-decrement passes the old index and lowers it before the
/// call, as the C's sequence point before a function call does.
#[macro_export]
macro_rules! foreach_delete_current {
    ($lst:expr, $state:ident) => {{
        let __i: ::core::ffi::c_int = $state.i;
        $state.i -= 1;
        $state.l = $crate::list_delete_nth_cell($lst, __i);
        $state.l as *mut $crate::List
    }};
}

/// foreach_current_index -
///    get the zero-based list index of a surrounding foreach() or foreach_*()
///    loop's current element; pass the name of the iterator variable.
///
/// `#define foreach_current_index(var_or_cell) (var_or_cell##__state.i)`
///
/// Beware of using this after foreach_delete_current(); the value will be
/// out of sync for the rest of the current loop iteration.  Anyway, since
/// you just deleted the current element, the value is pretty meaningless.
///
/// The C macro pastes `__state` onto the iterator's name.  Rust has no token
/// pasting, so the caller writes the state variable's name out, the same one
/// it gave to the foreach!/foreach_*! macro: `foreach_current_index(i)`
/// becomes `foreach_current_index!(i__state)`.
///
/// This works inside every member of the family: the foreach_*! twins
/// always take the state variable's name, and foreach! takes it as an
/// optional third argument (`foreach!(lc, list, lc__state, { ... })`).  The
/// three-argument foreach! keeps its state in a variable the caller cannot
/// name, so a loop that needs the index uses the four-argument form.
#[macro_export]
macro_rules! foreach_current_index {
    ($state:ident) => {
        $state.i
    };
}

/// Convenience macros that loop through a list without needing a separate
/// "ListCell *" variable.  Instead, the macros declare a locally-scoped loop
/// variable with the provided name and the appropriate type.
///
/// `#define foreach_ptr(type, var, lst) foreach_internal(type, *, var, lst, lfirst)`
///
/// `foreach_ptr(MemoryContextData, cur, contexts) { ... }` becomes
/// `foreach_ptr!(MemoryContextData, cur, cur__state, contexts, { ... });`.
/// The extra argument is the name the C macro makes by pasting `__state`
/// onto the variable's; see foreach_internal.
#[macro_export]
macro_rules! foreach_ptr {
    ($type:ty, $var:ident, $state:ident, $lst:expr, $body:block) => {
        $crate::foreach_internal!((*mut $type), $var, $state, $lst, lfirst, $body)
    };
}

/// `#define foreach_int(var, lst) foreach_internal(int, , var, lst, lfirst_int)`
///
/// `foreach_int(i, list) { ... }` becomes
/// `foreach_int!(i, i__state, list, { ... });`.
#[macro_export]
macro_rules! foreach_int {
    ($var:ident, $state:ident, $lst:expr, $body:block) => {
        $crate::foreach_internal!((::core::ffi::c_int), $var, $state, $lst, lfirst_int, $body)
    };
}

/// `#define foreach_oid(var, lst) foreach_internal(Oid, , var, lst, lfirst_oid)`
///
/// `foreach_oid(roleid, list) { ... }` becomes
/// `foreach_oid!(roleid, roleid__state, list, { ... });`.
///
/// The expansion is foreach_internal's, written out: the lfirst_oid twin
/// returns the cell's value rather than its address, which foreach_internal
/// would dereference.
#[macro_export]
macro_rules! foreach_oid {
    ($var:ident, $state:ident, $lst:expr, $body:block) => {{
        #[allow(unused_assignments)]
        let mut $var: $crate::Oid = 0 as $crate::Oid;
        let mut $state: $crate::ForEachState = $crate::ForEachState { l: $lst, i: -1 };
        loop {
            $state.i += 1;
            if !(!$state.l.is_null() && $state.i < (*$state.l).length && {
                $var = $crate::lfirst_oid((*$state.l).elements.offset($state.i as isize));
                true
            }) {
                break;
            }
            $body
        }
    }};
}

/// foreach_node -
///    The same as foreach_ptr, but asserts that the element is of the specified
///    node type.
///
/// ```c
/// #define foreach_node(type, var, lst) \
///     for (type * var = 0, *var##__outerloop = (type *) 1; \
///          var##__outerloop; \
///          var##__outerloop = 0) \
///         for (ForEachState var##__state = {(lst), 0}; \
///              (var##__state.l != NIL && \
///               var##__state.i < var##__state.l->length && \
///              (var = lfirst_node(type, &var##__state.l->elements[var##__state.i]), true)); \
///              var##__state.i++)
/// ```
///
/// As for lfirst_node, the caller writes the tag out after the type, and as
/// for foreach_ptr the state variable's name before the list:
/// `foreach_node(TargetEntry, tle, tlist) { ... }` becomes
/// `foreach_node!(TargetEntry, T_TargetEntry, tle, tle__state, tlist, { ... });`.
/// The loop is foreach_internal's, written out with lfirst_node.
#[macro_export]
macro_rules! foreach_node {
    ($type:ty, $tag:expr, $var:ident, $state:ident, $lst:expr, $body:block) => {{
        #[allow(unused_assignments)]
        let mut $var: *mut $type = ::core::ptr::null_mut();
        let mut $state: $crate::ForEachState = $crate::ForEachState { l: $lst, i: -1 };
        loop {
            $state.i += 1;
            if !(!$state.l.is_null() && $state.i < (*$state.l).length && {
                $var = $crate::lfirst_node::<$type>(
                    $tag,
                    (*$state.l).elements.offset($state.i as isize),
                );
                true
            }) {
                break;
            }
            $body
        }
    }};
}

/// The internal implementation of the above macros.  Do not use directly.
///
/// ```c
/// #define foreach_internal(type, pointer, var, lst, func) \
///     for (type pointer var = 0, pointer var##__outerloop = (type pointer) 1; \
///          var##__outerloop; \
///          var##__outerloop = 0) \
///         for (ForEachState var##__state = {(lst), 0}; \
///              (var##__state.l != NIL && \
///               var##__state.i < var##__state.l->length && \
///              (var = (type pointer) func(&var##__state.l->elements[var##__state.i]), true)); \
///              var##__state.i++)
/// ```
///
/// The C generates two loops only in order to declare two variables of
/// different types; the outer one runs once.  The twin declares both in a
/// block of their own, which gives them the same scope.
///
/// A Rust `continue` in the body would skip a step written at the end of the
/// loop, so the step is written at the top instead and the index starts one
/// lower.  The index has the C's value wherever the C can observe it: in the
/// condition, in the body, and after a `continue`.  As in C, the list
/// expression is evaluated once, while the list's length and element array
/// are read afresh on every iteration, so the body may append to the list.
#[macro_export]
#[doc(hidden)]
macro_rules! foreach_internal {
    (($type:ty), $var:ident, $state:ident, $lst:expr, $func:ident, $body:block) => {{
        #[allow(unused_assignments)]
        let mut $var: $type = 0 as $type;
        let mut $state: $crate::ForEachState = $crate::ForEachState { l: $lst, i: -1 };
        loop {
            $state.i += 1;
            if !(!$state.l.is_null() && $state.i < (*$state.l).length && {
                $var = *$crate::$func((*$state.l).elements.offset($state.i as isize)) as $type;
                true
            }) {
                break;
            }
            $body
        }
    }};
}

/* added by o1 */

/// `#define foreach_xid(var, lst) foreach_internal(TransactionId, , var, lst, lfirst_xid)`
///
/// `foreach_xid(xid, list) { ... }` becomes
/// `foreach_xid!(xid, xid__state, list, { ... });`.
#[macro_export]
macro_rules! foreach_xid {
    ($var:ident, $state:ident, $lst:expr, $body:block) => {
        $crate::foreach_internal!(
            ($crate::TransactionId),
            $var,
            $state,
            $lst,
            lfirst_xid,
            $body
        )
    };
}

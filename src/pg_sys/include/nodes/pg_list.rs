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

/// `#define lfirst_oid(lc) ((lc)->oid_value)`
///
/// The twin is the macro read as a value.  Where the C assigns through it,
/// write the field.
#[inline(always)]
pub unsafe fn lfirst_oid(lc: *const ListCell) -> Oid {
    (*lc).oid_value
}

/// `#define linitial_oid(l) lfirst_oid(list_nth_cell(l, 0))`
#[inline(always)]
pub unsafe fn linitial_oid(l: *const List) -> Oid {
    lfirst_oid(list_nth_cell(l, 0))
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
/// body as its third argument:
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
#[macro_export]
macro_rules! foreach {
    ($cell:ident, $lst:expr, $body:block) => {{
        let mut __state = $crate::ForEachState { l: $lst, i: 0 };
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

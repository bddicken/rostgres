//! Twins of the macros in src/include/lib/ilist.h.
//!
//! Only the non-ILIST_DEBUG forms exist so far.  ILIST_DEBUG is a
//! developer-only compile-time option that no supported configuration sets;
//! with it, slist_check() and friends are real functions in ilist.c.

use core::ffi::*;

use crate::*;

/// `#define slist_check(head) ((void) (head))`
///
/// These macros avoid unused-variable warnings in the non-debug build.
#[cfg(not(ILIST_DEBUG))]
#[inline(always)]
pub fn slist_check(_head: *const slist_head) {}

/// `#define dlist_member_check(head, node) ((void) (head))`
#[cfg(not(ILIST_DEBUG))]
#[inline(always)]
pub fn dlist_member_check(_head: *const dlist_head, _node: *const dlist_node) {}

/// `#define dlist_check(head) ((void) (head))`
#[cfg(not(ILIST_DEBUG))]
#[inline(always)]
pub fn dlist_check(_head: *const dlist_head) {}

/// Static initializer of a dlist_head.
///
/// ```c
/// #define DLIST_STATIC_INIT(name) {{&(name).head, &(name).head}}
/// ```
///
/// The C macro names the variable being initialized; the twin takes its
/// address, as `static mut x: dlist_head = unsafe { DLIST_STATIC_INIT(&raw mut x) };`.
pub const unsafe fn DLIST_STATIC_INIT(name: *mut dlist_head) -> dlist_head {
    dlist_head {
        head: dlist_node {
            prev: &raw mut (*name).head,
            next: &raw mut (*name).head,
        },
    }
}

/* doubly linked list implementation */

/// Initialize a doubly linked list.
/// Previous state will be thrown away without any cleanup.
///
/// ```c
/// static inline void
/// dlist_init(dlist_head *head)
/// {
///     head->head.next = head->head.prev = &head->head;
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_init(head: *mut dlist_head) {
    (*head).head.prev = &raw mut (*head).head;
    (*head).head.next = (*head).head.prev;
}

/// Initialize a doubly linked list element.
///
/// This is only needed when dlist_node_is_detached() may be needed.
///
/// ```c
/// static inline void
/// dlist_node_init(dlist_node *node)
/// {
///     node->next = node->prev = NULL;
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_node_init(node: *mut dlist_node) {
    (*node).prev = core::ptr::null_mut();
    (*node).next = (*node).prev;
}

/// Is the list empty?
///
/// An empty list has either its first 'next' pointer set to NULL, or to itself.
///
/// ```c
/// static inline bool
/// dlist_is_empty(const dlist_head *head)
/// {
///     dlist_check(head);
///
///     return head->head.next == NULL || head->head.next == &(head->head);
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_is_empty(head: *const dlist_head) -> bool {
    dlist_check(head);

    (*head).head.next.is_null() || (*head).head.next.cast_const() == &raw const (*head).head
}

/// Insert a node at the beginning of the list.
///
/// ```c
/// static inline void
/// dlist_push_head(dlist_head *head, dlist_node *node)
/// {
///     if (head->head.next == NULL)    /* convert NULL header to circular */
///         dlist_init(head);
///
///     node->next = head->head.next;
///     node->prev = &head->head;
///     node->next->prev = node;
///     head->head.next = node;
///
///     dlist_check(head);
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_push_head(head: *mut dlist_head, node: *mut dlist_node) {
    if (*head).head.next.is_null() {
        /* convert NULL header to circular */
        dlist_init(head);
    }

    (*node).next = (*head).head.next;
    (*node).prev = &raw mut (*head).head;
    (*(*node).next).prev = node;
    (*head).head.next = node;

    dlist_check(head);
}

/// Insert a node at the end of the list.
///
/// ```c
/// static inline void
/// dlist_push_tail(dlist_head *head, dlist_node *node)
/// {
///     if (head->head.next == NULL)    /* convert NULL header to circular */
///         dlist_init(head);
///
///     node->next = &head->head;
///     node->prev = head->head.prev;
///     node->prev->next = node;
///     head->head.prev = node;
///
///     dlist_check(head);
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_push_tail(head: *mut dlist_head, node: *mut dlist_node) {
    if (*head).head.next.is_null() {
        /* convert NULL header to circular */
        dlist_init(head);
    }

    (*node).next = &raw mut (*head).head;
    (*node).prev = (*head).head.prev;
    (*(*node).prev).next = node;
    (*head).head.prev = node;

    dlist_check(head);
}

/// Insert a node before another *in the same list*
///
/// ```c
/// static inline void
/// dlist_insert_before(dlist_node *before, dlist_node *node)
/// {
///     node->prev = before->prev;
///     node->next = before;
///     before->prev = node;
///     node->prev->next = node;
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_insert_before(before: *mut dlist_node, node: *mut dlist_node) {
    (*node).prev = (*before).prev;
    (*node).next = before;
    (*before).prev = node;
    (*(*node).prev).next = node;
}

/// Delete 'node' from its list (it must be in one).
///
/// ```c
/// static inline void
/// dlist_delete(dlist_node *node)
/// {
///     node->prev->next = node->next;
///     node->next->prev = node->prev;
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_delete(node: *mut dlist_node) {
    (*(*node).prev).next = (*node).next;
    (*(*node).next).prev = (*node).prev;
}

/// Like dlist_delete(), but also sets next/prev to NULL to signal not being in
/// a list.
///
/// ```c
/// static inline void
/// dlist_delete_thoroughly(dlist_node *node)
/// {
///     node->prev->next = node->next;
///     node->next->prev = node->prev;
///     node->next = NULL;
///     node->prev = NULL;
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_delete_thoroughly(node: *mut dlist_node) {
    (*(*node).prev).next = (*node).next;
    (*(*node).next).prev = (*node).prev;
    (*node).next = core::ptr::null_mut();
    (*node).prev = core::ptr::null_mut();
}

/// Same as dlist_delete, but performs checks in ILIST_DEBUG builds to ensure
/// that 'node' belongs to 'head'.
///
/// ```c
/// static inline void
/// dlist_delete_from(dlist_head *head, dlist_node *node)
/// {
///     dlist_member_check(head, node);
///     dlist_delete(node);
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_delete_from(head: *mut dlist_head, node: *mut dlist_node) {
    dlist_member_check(head, node);
    dlist_delete(node);
}

/// Like dlist_delete_from, but also sets next/prev to NULL to signal not
/// being in a list.
///
/// ```c
/// static inline void
/// dlist_delete_from_thoroughly(dlist_head *head, dlist_node *node)
/// {
///     dlist_member_check(head, node);
///     dlist_delete_thoroughly(node);
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_delete_from_thoroughly(head: *mut dlist_head, node: *mut dlist_node) {
    dlist_member_check(head, node);
    dlist_delete_thoroughly(node);
}

/// Remove and return the first node from a list (there must be one).
///
/// ```c
/// static inline dlist_node *
/// dlist_pop_head_node(dlist_head *head)
/// {
///     dlist_node *node;
///
///     Assert(!dlist_is_empty(head));
///     node = head->head.next;
///     dlist_delete(node);
///     return node;
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_pop_head_node(head: *mut dlist_head) -> *mut dlist_node {
    let node: *mut dlist_node;

    Assert!(!dlist_is_empty(head));
    node = (*head).head.next;
    dlist_delete(node);
    node
}

/// Move element from its current position in the list to the head position in
/// the same list.
///
/// Undefined behaviour if 'node' is not already part of the list.
///
/// ```c
/// static inline void
/// dlist_move_head(dlist_head *head, dlist_node *node)
/// {
///     /* fast path if it's already at the head */
///     if (head->head.next == node)
///         return;
///
///     dlist_delete(node);
///     dlist_push_head(head, node);
///
///     dlist_check(head);
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_move_head(head: *mut dlist_head, node: *mut dlist_node) {
    /* fast path if it's already at the head */
    if (*head).head.next == node {
        return;
    }

    dlist_delete(node);
    dlist_push_head(head, node);

    dlist_check(head);
}

/// Move element from its current position in the list to the tail position in
/// the same list.
///
/// Undefined behaviour if 'node' is not already part of the list.
///
/// ```c
/// static inline void
/// dlist_move_tail(dlist_head *head, dlist_node *node)
/// {
///     /* fast path if it's already at the tail */
///     if (head->head.prev == node)
///         return;
///
///     dlist_delete(node);
///     dlist_push_tail(head, node);
///
///     dlist_check(head);
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_move_tail(head: *mut dlist_head, node: *mut dlist_node) {
    /* fast path if it's already at the tail */
    if (*head).head.prev == node {
        return;
    }

    dlist_delete(node);
    dlist_push_tail(head, node);

    dlist_check(head);
}

/// Check whether 'node' has a following node.
/// Caution: unreliable if 'node' is not in the list.
///
/// ```c
/// static inline bool
/// dlist_has_next(const dlist_head *head, const dlist_node *node)
/// {
///     return node->next != &head->head;
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_has_next(head: *const dlist_head, node: *const dlist_node) -> bool {
    (*node).next.cast_const() != &raw const (*head).head
}

/// internal support function to get address of head element's struct
///
/// ```c
/// static inline void *
/// dlist_head_element_off(dlist_head *head, size_t off)
/// {
///     Assert(!dlist_is_empty(head));
///     return (char *) head->head.next - off;
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_head_element_off(head: *mut dlist_head, off: usize) -> *mut c_void {
    Assert!(!dlist_is_empty(head));
    ((*head).head.next as *mut c_char).wrapping_sub(off) as *mut c_void
}

/// internal support function to get address of tail element's struct
///
/// ```c
/// static inline void *
/// dlist_tail_element_off(dlist_head *head, size_t off)
/// {
///     Assert(!dlist_is_empty(head));
///     return (char *) head->head.prev - off;
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_tail_element_off(head: *mut dlist_head, off: usize) -> *mut c_void {
    Assert!(!dlist_is_empty(head));
    ((*head).head.prev as *mut c_char).wrapping_sub(off) as *mut c_void
}

/// Return the first node in the list (there must be one).
///
/// ```c
/// static inline dlist_node *
/// dlist_head_node(dlist_head *head)
/// {
///     return (dlist_node *) dlist_head_element_off(head, 0);
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_head_node(head: *mut dlist_head) -> *mut dlist_node {
    dlist_head_element_off(head, 0) as *mut dlist_node
}

/// Check if node is detached. A node is only detached if it either has been
/// initialized with dlist_init_node(), or deleted with
/// dlist_delete_thoroughly() / dlist_delete_from_thoroughly() /
/// dclist_delete_from_thoroughly().
///
/// ```c
/// static inline bool
/// dlist_node_is_detached(const dlist_node *node)
/// {
///     Assert((node->next == NULL && node->prev == NULL) ||
///            (node->next != NULL && node->prev != NULL));
///
///     return node->next == NULL;
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_node_is_detached(node: *const dlist_node) -> bool {
    Assert!(
        ((*node).next.is_null() && (*node).prev.is_null())
            || (!(*node).next.is_null() && !(*node).prev.is_null())
    );

    (*node).next.is_null()
}

/// Return the next node in the list (there must be one).
///
/// ```c
/// static inline dlist_node *
/// dlist_next_node(dlist_head *head, dlist_node *node)
/// {
///     Assert(dlist_has_next(head, node));
///     return node->next;
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_next_node(head: *mut dlist_head, node: *mut dlist_node) -> *mut dlist_node {
    Assert!(dlist_has_next(head, node));
    (*node).next
}

/// Return the containing struct of 'type' where 'membername' is the dlist_node
/// pointed at by 'ptr'.
///
/// This is used to convert a dlist_node * back to its containing struct.
///
/// ```c
/// #define dlist_container(type, membername, ptr) \
///     (StaticAssertVariableIsOfTypeMacro(ptr, dlist_node *), \
///      StaticAssertVariableIsOfTypeMacro(((type *) NULL)->membername, dlist_node), \
///      ((type *) ((char *) (ptr) - offsetof(type, membername))))
/// ```
///
/// A macro, since it takes a type and a field name, which a function cannot.
/// The two static assertions become a typed binding of `ptr` and a typed
/// binding of the field's address in the result.
#[macro_export]
macro_rules! dlist_container {
    ($type:ty, $membername:ident, $ptr:expr) => {{
        let __ptr: *mut $crate::dlist_node = $ptr;
        let __container: *mut $type = (__ptr as *mut ::core::ffi::c_char)
            .wrapping_sub(::core::mem::offset_of!($type, $membername))
            .cast::<$type>();
        let _: *mut $crate::dlist_node = &raw mut (*__container).$membername;
        __container
    }};
}

/// Return the address of the first element in the list.
///
/// The list must not be empty.
///
/// ```c
/// #define dlist_head_element(type, membername, lhead) \
///     (StaticAssertVariableIsOfTypeMacro(((type *) NULL)->membername, dlist_node), \
///      (type *) dlist_head_element_off(lhead, offsetof(type, membername)))
/// ```
///
/// The static assertion becomes a typed binding of the field's address in
/// the result.
#[macro_export]
macro_rules! dlist_head_element {
    ($type:ty, $membername:ident, $lhead:expr) => {{
        let __element: *mut $type =
            $crate::dlist_head_element_off($lhead, ::core::mem::offset_of!($type, $membername))
                as *mut $type;
        let _: *mut $crate::dlist_node = &raw mut (*__element).$membername;
        __element
    }};
}

/// Return the address of the last element in the list.
///
/// The list must not be empty.
///
/// ```c
/// #define dlist_tail_element(type, membername, lhead) \
///     (StaticAssertVariableIsOfTypeMacro(((type *) NULL)->membername, dlist_node), \
///      ((type *) dlist_tail_element_off(lhead, offsetof(type, membername))))
/// ```
///
/// The static assertion becomes a typed binding of the field's address in
/// the result.
#[macro_export]
macro_rules! dlist_tail_element {
    ($type:ty, $membername:ident, $lhead:expr) => {{
        let __element: *mut $type =
            $crate::dlist_tail_element_off($lhead, ::core::mem::offset_of!($type, $membername))
                as *mut $type;
        let _: *mut $crate::dlist_node = &raw mut (*__element).$membername;
        __element
    }};
}

/// Iterate through the list pointed at by 'lhead' storing the state in 'iter'.
///
/// Access the current element with iter.cur.
///
/// It is *not* allowed to manipulate the list during iteration.
///
/// ```c
/// #define dlist_foreach(iter, lhead) \
///     for (StaticAssertVariableIsOfTypeMacro(iter, dlist_iter), \
///          StaticAssertVariableIsOfTypeMacro(lhead, dlist_head *), \
///          (iter).end = &(lhead)->head, \
///          (iter).cur = (iter).end->next ? (iter).end->next : (iter).end; \
///          (iter).cur != (iter).end; \
///          (iter).cur = (iter).cur->next)
/// ```
///
/// As dlist_foreach_modify!, the twin takes the loop body as its last
/// argument and does the step at the top of every iteration but the first,
/// so that a `continue` in the body still runs it.  `iter` names a
/// `dlist_iter` variable of the caller's.
#[macro_export]
macro_rules! dlist_foreach {
    ($iter:ident, $lhead:expr, $body:block) => {{
        let __lhead: *mut $crate::dlist_head = $lhead;
        let mut __first: bool = true;
        $iter.end = &raw mut (*__lhead).head;
        $iter.cur = if !(*$iter.end).next.is_null() {
            (*$iter.end).next
        } else {
            $iter.end
        };
        #[allow(unused_assignments)]
        loop {
            if !__first {
                $iter.cur = (*$iter.cur).next;
            }
            __first = false;
            if $iter.cur == $iter.end {
                break;
            }
            $body
        }
    }};
}

/// Iterate through the list pointed at by 'lhead' storing the state in 'iter'.
///
/// Access the current element with iter.cur.
///
/// Iterations using this are only allowed to change the list at the current
/// point of iteration. It is fine to delete the current node, but it is *not*
/// fine to insert or delete adjacent nodes.
///
/// ```c
/// #define dlist_foreach_modify(iter, lhead) \
///     for (StaticAssertVariableIsOfTypeMacro(iter, dlist_mutable_iter), \
///          StaticAssertVariableIsOfTypeMacro(lhead, dlist_head *), \
///          (iter).end = &(lhead)->head, \
///          (iter).cur = (iter).end->next ? (iter).end->next : (iter).end, \
///          (iter).next = (iter).cur->next; \
///          (iter).cur != (iter).end; \
///          (iter).cur = (iter).next, (iter).next = (iter).cur->next)
/// ```
///
/// The C macro is the head of a `for` statement.  As with foreach!, the twin
/// takes the loop body as its last argument, and does the step at the top of
/// every iteration but the first, so that a `continue` in the body still runs
/// it.  `iter` names a `dlist_mutable_iter` variable of the caller's.
#[macro_export]
macro_rules! dlist_foreach_modify {
    ($iter:ident, $lhead:expr, $body:block) => {{
        let __lhead: *mut $crate::dlist_head = $lhead;
        let mut __first: bool = true;
        $iter.end = &raw mut (*__lhead).head;
        $iter.cur = if !(*$iter.end).next.is_null() {
            (*$iter.end).next
        } else {
            $iter.end
        };
        $iter.next = (*$iter.cur).next;
        #[allow(unused_assignments)]
        loop {
            if !__first {
                $iter.cur = $iter.next;
                $iter.next = (*$iter.cur).next;
            }
            __first = false;
            if $iter.cur == $iter.end {
                break;
            }
            $body
        }
    }};
}

/// Iterate backwards through the list pointed at by 'lhead' storing the state
/// in 'iter'.
///
/// Access the current element with iter.cur.
///
/// It is *not* allowed to manipulate the list during iteration.
///
/// ```c
/// #define dlist_reverse_foreach(iter, lhead) \
///     for (StaticAssertVariableIsOfTypeMacro(iter, dlist_iter), \
///          StaticAssertVariableIsOfTypeMacro(lhead, dlist_head *), \
///          (iter).end = &(lhead)->head, \
///          (iter).cur = (iter).end->prev ? (iter).end->prev : (iter).end; \
///          (iter).cur != (iter).end; \
///          (iter).cur = (iter).cur->prev)
/// ```
///
/// As dlist_foreach!, the twin takes the loop body as its last argument and
/// does the step at the top of every iteration but the first, so that a
/// `continue` in the body still runs it.  `iter` names a `dlist_iter`
/// variable of the caller's.
#[macro_export]
macro_rules! dlist_reverse_foreach {
    ($iter:ident, $lhead:expr, $body:block) => {{
        let __lhead: *mut $crate::dlist_head = $lhead;
        let mut __first: bool = true;
        $iter.end = &raw mut (*__lhead).head;
        $iter.cur = if !(*$iter.end).prev.is_null() {
            (*$iter.end).prev
        } else {
            $iter.end
        };
        #[allow(unused_assignments)]
        loop {
            if !__first {
                $iter.cur = (*$iter.cur).prev;
            }
            __first = false;
            if $iter.cur == $iter.end {
                break;
            }
            $body
        }
    }};
}

/* doubly-linked count list implementation */

/// dclist_init
///     Initialize a doubly linked count list.
///
/// Previous state will be thrown away without any cleanup.
///
/// ```c
/// static inline void
/// dclist_init(dclist_head *head)
/// {
///     dlist_init(&head->dlist);
///     head->count = 0;
/// }
/// ```
#[inline(always)]
pub unsafe fn dclist_init(head: *mut dclist_head) {
    dlist_init(&raw mut (*head).dlist);
    (*head).count = 0;
}

/// dclist_is_empty
///     Returns true if the list is empty, otherwise false.
///
/// ```c
/// static inline bool
/// dclist_is_empty(const dclist_head *head)
/// {
///     Assert(dlist_is_empty(&head->dlist) == (head->count == 0));
///     return (head->count == 0);
/// }
/// ```
#[inline(always)]
pub unsafe fn dclist_is_empty(head: *const dclist_head) -> bool {
    Assert!(dlist_is_empty(&raw const (*head).dlist) == ((*head).count == 0));
    (*head).count == 0
}

/// dclist_push_head
///     Insert a node at the beginning of the list.
///
/// ```c
/// static inline void
/// dclist_push_head(dclist_head *head, dlist_node *node)
/// {
///     if (head->dlist.head.next == NULL)  /* convert NULL header to circular */
///         dclist_init(head);
///
///     dlist_push_head(&head->dlist, node);
///     head->count++;
///
///     Assert(head->count > 0);    /* count overflow check */
/// }
/// ```
///
/// count is a uint32; the C increment wraps, which the Assert then catches.
#[inline(always)]
pub unsafe fn dclist_push_head(head: *mut dclist_head, node: *mut dlist_node) {
    if (*head).dlist.head.next.is_null() {
        /* convert NULL header to circular */
        dclist_init(head);
    }

    dlist_push_head(&raw mut (*head).dlist, node);
    (*head).count = (*head).count.wrapping_add(1);

    Assert!((*head).count > 0); /* count overflow check */
}

/// dclist_push_tail
///     Insert a node at the end of the list.
///
/// ```c
/// static inline void
/// dclist_push_tail(dclist_head *head, dlist_node *node)
/// {
///     if (head->dlist.head.next == NULL)  /* convert NULL header to circular */
///         dclist_init(head);
///
///     dlist_push_tail(&head->dlist, node);
///     head->count++;
///
///     Assert(head->count > 0);    /* count overflow check */
/// }
/// ```
///
/// count is a uint32; the C increment wraps, which the Assert then catches.
#[inline(always)]
pub unsafe fn dclist_push_tail(head: *mut dclist_head, node: *mut dlist_node) {
    if (*head).dlist.head.next.is_null() {
        /* convert NULL header to circular */
        dclist_init(head);
    }

    dlist_push_tail(&raw mut (*head).dlist, node);
    (*head).count = (*head).count.wrapping_add(1);

    Assert!((*head).count > 0); /* count overflow check */
}

/// dclist_insert_before
///     Insert 'node' into 'head' before the 'before' node.
///
/// Caution: 'before' must be a member of 'head'.
///
/// ```c
/// static inline void
/// dclist_insert_before(dclist_head *head, dlist_node *before, dlist_node *node)
/// {
///     dlist_member_check(&head->dlist, before);
///     Assert(head->count > 0);    /* must be at least 1 already */
///
///     dlist_insert_before(before, node);
///     head->count++;
///
///     Assert(head->count > 0);    /* count overflow check */
/// }
/// ```
#[inline(always)]
pub unsafe fn dclist_insert_before(
    head: *mut dclist_head,
    before: *mut dlist_node,
    node: *mut dlist_node,
) {
    dlist_member_check(&raw mut (*head).dlist, before);
    Assert!((*head).count > 0); /* must be at least 1 already */

    dlist_insert_before(before, node);
    (*head).count = (*head).count.wrapping_add(1);

    Assert!((*head).count > 0); /* count overflow check */
}

/// dclist_delete_from
///     Deletes 'node' from 'head'.
///
/// Caution: 'node' must be a member of 'head'.
///
/// ```c
/// static inline void
/// dclist_delete_from(dclist_head *head, dlist_node *node)
/// {
///     Assert(head->count > 0);
///
///     dlist_delete_from(&head->dlist, node);
///     head->count--;
/// }
/// ```
#[inline(always)]
pub unsafe fn dclist_delete_from(head: *mut dclist_head, node: *mut dlist_node) {
    Assert!((*head).count > 0);

    dlist_delete_from(&raw mut (*head).dlist, node);
    (*head).count = (*head).count.wrapping_sub(1);
}

/// dclist_delete_from_thoroughly
///     Deletes 'node' from 'head' and also sets next/prev to NULL to signal
///     not being in a list.
///
/// Caution: 'node' must be a member of 'head'.
///
/// ```c
/// static inline void
/// dclist_delete_from_thoroughly(dclist_head *head, dlist_node *node)
/// {
///     Assert(head->count > 0);
///
///     dlist_delete_from_thoroughly(&head->dlist, node);
///     head->count--;
/// }
/// ```
#[inline(always)]
pub unsafe fn dclist_delete_from_thoroughly(head: *mut dclist_head, node: *mut dlist_node) {
    Assert!((*head).count > 0);

    dlist_delete_from_thoroughly(&raw mut (*head).dlist, node);
    (*head).count = (*head).count.wrapping_sub(1);
}

/// dclist_pop_head_node
///     Remove and return the first node from a list (there must be one).
///
/// ```c
/// static inline dlist_node *
/// dclist_pop_head_node(dclist_head *head)
/// {
///     dlist_node *node;
///
///     Assert(head->count > 0);
///
///     node = dlist_pop_head_node(&head->dlist);
///     head->count--;
///     return node;
/// }
/// ```
#[inline(always)]
pub unsafe fn dclist_pop_head_node(head: *mut dclist_head) -> *mut dlist_node {
    let node: *mut dlist_node;

    Assert!((*head).count > 0);

    node = dlist_pop_head_node(&raw mut (*head).dlist);
    (*head).count = (*head).count.wrapping_sub(1);
    node
}

/// dclist_count
///     Returns the stored number of entries in 'head'
///
/// ```c
/// static inline uint32
/// dclist_count(const dclist_head *head)
/// {
///     Assert(dlist_is_empty(&head->dlist) == (head->count == 0));
///
///     return head->count;
/// }
/// ```
#[inline(always)]
pub unsafe fn dclist_count(head: *const dclist_head) -> uint32 {
    Assert!(dlist_is_empty(&raw const (*head).dlist) == ((*head).count == 0));

    (*head).count
}

/// internal support function to get address of head element's struct
///
/// ```c
/// static inline void *
/// dclist_head_element_off(dclist_head *head, size_t off)
/// {
///     Assert(!dclist_is_empty(head));
///
///     return (char *) head->dlist.head.next - off;
/// }
/// ```
#[inline(always)]
pub unsafe fn dclist_head_element_off(head: *mut dclist_head, off: usize) -> *mut c_void {
    Assert!(!dclist_is_empty(head));

    ((*head).dlist.head.next as *mut c_char).wrapping_sub(off) as *mut c_void
}

/// Return the containing struct of 'type' where 'membername' is the dlist_node
/// pointed at by 'ptr'.
///
/// This is used to convert a dlist_node * back to its containing struct.
///
/// Note: This is effectively just the same as dlist_container, so reuse that.
///
/// ```c
/// #define dclist_container(type, membername, ptr) \
///         dlist_container(type, membername, ptr)
/// ```
#[macro_export]
macro_rules! dclist_container {
    ($type:ty, $membername:ident, $ptr:expr) => {
        $crate::dlist_container!($type, $membername, $ptr)
    };
}

/// Return the address of the first element in the list.
///
/// The list must not be empty.
///
/// ```c
/// #define dclist_head_element(type, membername, lhead)                         \
///     (StaticAssertVariableIsOfTypeMacro(((type *) NULL)->membername, dlist_node),  \
///      (type *) dclist_head_element_off(lhead, offsetof(type, membername)))
/// ```
///
/// As dlist_head_element!, the static assertion becomes a typed binding of
/// the field's address in the result.
#[macro_export]
macro_rules! dclist_head_element {
    ($type:ty, $membername:ident, $lhead:expr) => {{
        let __element: *mut $type =
            $crate::dclist_head_element_off($lhead, ::core::mem::offset_of!($type, $membername))
                as *mut $type;
        let _: *mut $crate::dlist_node = &raw mut (*__element).$membername;
        __element
    }};
}

/// Iterators for dclists
///
/// ```c
/// #define dclist_foreach(iter, lhead) \
///     dlist_foreach(iter, &((lhead)->dlist))
/// ```
#[macro_export]
macro_rules! dclist_foreach {
    ($iter:ident, $lhead:expr, $body:block) => {
        $crate::dlist_foreach!($iter, &raw mut (*$lhead).dlist, $body)
    };
}

/// ```c
/// #define dclist_foreach_modify(iter, lhead) \
///     dlist_foreach_modify(iter, &((lhead)->dlist))
/// ```
#[macro_export]
macro_rules! dclist_foreach_modify {
    ($iter:ident, $lhead:expr, $body:block) => {
        $crate::dlist_foreach_modify!($iter, &raw mut (*$lhead).dlist, $body)
    };
}

/* singly linked list implementation */

/// Insert a node at the beginning of the list.
///
/// ```c
/// static inline void
/// slist_push_head(slist_head *head, slist_node *node)
/// {
///     node->next = head->head.next;
///     head->head.next = node;
///
///     slist_check(head);
/// }
/// ```
#[inline(always)]
pub unsafe fn slist_push_head(head: *mut slist_head, node: *mut slist_node) {
    (*node).next = (*head).head.next;
    (*head).head.next = node;

    slist_check(head);
}

/// Remove and return the first node from a list (there must be one).
///
/// ```c
/// static inline slist_node *
/// slist_pop_head_node(slist_head *head)
/// {
///     slist_node *node;
///
///     Assert(!slist_is_empty(head));
///     node = head->head.next;
///     head->head.next = node->next;
///     slist_check(head);
///     return node;
/// }
/// ```
#[inline(always)]
pub unsafe fn slist_pop_head_node(head: *mut slist_head) -> *mut slist_node {
    let node: *mut slist_node;

    Assert!(!slist_is_empty(head));
    node = (*head).head.next;
    (*head).head.next = (*node).next;
    slist_check(head);
    node
}

/// Initialize a singly linked list.
/// Previous state will be thrown away without any cleanup.
///
/// ```c
/// static inline void
/// slist_init(slist_head *head)
/// {
///     head->head.next = NULL;
/// }
/// ```
#[inline(always)]
pub unsafe fn slist_init(head: *mut slist_head) {
    (*head).head.next = core::ptr::null_mut();
}

/// Is the list empty?
///
/// ```c
/// static inline bool
/// slist_is_empty(const slist_head *head)
/// {
///     slist_check(head);
///
///     return head->head.next == NULL;
/// }
/// ```
#[inline(always)]
pub unsafe fn slist_is_empty(head: *const slist_head) -> bool {
    slist_check(head);

    (*head).head.next.is_null()
}

/// Delete the list element the iterator currently points to.
///
/// Caution: this modifies iter->cur, so don't use that again in the current
/// loop iteration.
///
/// ```c
/// static inline void
/// slist_delete_current(slist_mutable_iter *iter)
/// {
///     iter->prev->next = iter->next;
///     iter->cur = iter->prev;
/// }
/// ```
#[inline(always)]
pub unsafe fn slist_delete_current(iter: *mut slist_mutable_iter) {
    /*
     * Update previous element's forward link.  If the iteration is at the
     * first list element, iter->prev will point to the list header's "head"
     * field, so we don't need a special case for that.
     */
    (*(*iter).prev).next = (*iter).next;

    /*
     * Reset cur to prev, so that prev will continue to point to the prior
     * valid list element after slist_foreach_modify() advances to the next.
     */
    (*iter).cur = (*iter).prev;
}

/// Return the containing struct of 'type' where 'membername' is the slist_node
/// pointed at by 'ptr'.
///
/// This is used to convert a slist_node * back to its containing struct.
///
/// ```c
/// #define slist_container(type, membername, ptr) \
///     (StaticAssertVariableIsOfTypeMacro(ptr, slist_node *), \
///      StaticAssertVariableIsOfTypeMacro(((type *) NULL)->membername, slist_node), \
///      ((type *) ((char *) (ptr) - offsetof(type, membername))))
/// ```
///
/// As dlist_container!: the static assertions become typed bindings.
#[macro_export]
macro_rules! slist_container {
    ($type:ty, $membername:ident, $ptr:expr) => {{
        let __ptr: *mut $crate::slist_node = $ptr;
        let __container: *mut $type = (__ptr as *mut ::core::ffi::c_char)
            .wrapping_sub(::core::mem::offset_of!($type, $membername))
            .cast::<$type>();
        let _: *mut $crate::slist_node = &raw mut (*__container).$membername;
        __container
    }};
}

/// Iterate through the list pointed at by 'lhead' storing the state in 'iter'.
///
/// Access the current element with iter.cur.
///
/// It's allowed to modify the list while iterating, with the exception of
/// deleting the iterator's current node; deletion of that node requires
/// care if the iteration is to be continued afterward.  (Doing so and also
/// deleting or inserting adjacent list elements might misbehave; also, if
/// the user frees the current node's storage, continuing the iteration is
/// not safe.)
///
/// ```c
/// #define slist_foreach(iter, lhead) \
///     for (StaticAssertVariableIsOfTypeMacro(iter, slist_iter), \
///          StaticAssertVariableIsOfTypeMacro(lhead, slist_head *), \
///          (iter).cur = (lhead)->head.next; \
///          (iter).cur != NULL; \
///          (iter).cur = (iter).cur->next)
/// ```
///
/// As dlist_foreach!, the twin takes the loop body as its last argument and
/// does the step at the top of every iteration but the first, so that a
/// `continue` in the body still runs it.  `iter` names a `slist_iter`
/// variable of the caller's.
#[macro_export]
macro_rules! slist_foreach {
    ($iter:ident, $lhead:expr, $body:block) => {{
        let __lhead: *mut $crate::slist_head = $lhead;
        let mut __first: bool = true;
        $iter.cur = (*__lhead).head.next;
        #[allow(unused_assignments)]
        loop {
            if !__first {
                $iter.cur = (*$iter.cur).next;
            }
            __first = false;
            if $iter.cur.is_null() {
                break;
            }
            $body
        }
    }};
}

/// Iterate through the list pointed at by 'lhead' storing the state in 'iter'.
///
/// Access the current element with iter.cur.
///
/// The only list modification allowed while iterating is to remove the current
/// node via slist_delete_current() (*not* slist_delete()).  Insertion or
/// deletion of nodes adjacent to the current node would misbehave.
///
/// ```c
/// #define slist_foreach_modify(iter, lhead) \
///     for (StaticAssertVariableIsOfTypeMacro(iter, slist_mutable_iter), \
///          StaticAssertVariableIsOfTypeMacro(lhead, slist_head *), \
///          (iter).prev = &(lhead)->head, \
///          (iter).cur = (iter).prev->next, \
///          (iter).next = (iter).cur ? (iter).cur->next : NULL; \
///          (iter).cur != NULL; \
///          (iter).prev = (iter).cur, \
///          (iter).cur = (iter).next, \
///          (iter).next = (iter).next ? (iter).next->next : NULL)
/// ```
///
/// As dlist_foreach_modify!, the twin takes the loop body as its last
/// argument and does the step at the top of every iteration but the first,
/// so that a `continue` in the body still runs it.  `iter` names a
/// `slist_mutable_iter` variable of the caller's.
#[macro_export]
macro_rules! slist_foreach_modify {
    ($iter:ident, $lhead:expr, $body:block) => {{
        let __lhead: *mut $crate::slist_head = $lhead;
        let mut __first: bool = true;
        $iter.prev = &raw mut (*__lhead).head;
        $iter.cur = (*$iter.prev).next;
        $iter.next = if !$iter.cur.is_null() {
            (*$iter.cur).next
        } else {
            ::core::ptr::null_mut()
        };
        #[allow(unused_assignments)]
        loop {
            if !__first {
                $iter.prev = $iter.cur;
                $iter.cur = $iter.next;
                $iter.next = if !$iter.next.is_null() {
                    (*$iter.next).next
                } else {
                    ::core::ptr::null_mut()
                };
            }
            __first = false;
            if $iter.cur.is_null() {
                break;
            }
            $body
        }
    }};
}

/* added by e28 */

/// Insert a node after another *in the same list*
///
/// ```c
/// static inline void
/// dlist_insert_after(dlist_node *after, dlist_node *node)
/// {
///     node->prev = after;
///     node->next = after->next;
///     after->next = node;
///     node->next->prev = node;
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_insert_after(after: *mut dlist_node, node: *mut dlist_node) {
    (*node).prev = after;
    (*node).next = (*after).next;
    (*after).next = node;
    (*(*node).next).prev = node;
}

/// Does the list have a node preceding 'node'?
///
/// Caution: unreliable if 'node' is not in the list.
///
/// ```c
/// static inline bool
/// dlist_has_prev(const dlist_head *head, const dlist_node *node)
/// {
///     return node->prev != &head->head;
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_has_prev(head: *const dlist_head, node: *const dlist_node) -> bool {
    (*node).prev.cast_const() != &raw const (*head).head
}

/// Return previous node in the list (there must be one).
///
/// ```c
/// static inline dlist_node *
/// dlist_prev_node(dlist_head *head, dlist_node *node)
/// {
///     Assert(dlist_has_prev(head, node));
///     return node->prev;
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_prev_node(head: *mut dlist_head, node: *mut dlist_node) -> *mut dlist_node {
    Assert!(dlist_has_prev(head, node));
    (*node).prev
}

/// Return the last node in the list (there must be one).
///
/// ```c
/// static inline dlist_node *
/// dlist_tail_node(dlist_head *head)
/// {
///     return (dlist_node *) dlist_tail_element_off(head, 0);
/// }
/// ```
#[inline(always)]
pub unsafe fn dlist_tail_node(head: *mut dlist_head) -> *mut dlist_node {
    dlist_tail_element_off(head, 0) as *mut dlist_node
}

/* added by e47 */

/// Static initializer of a dclist_head.
///
/// ```c
/// #define DCLIST_STATIC_INIT(name) {{{&(name).dlist.head, &(name).dlist.head}}, 0}
/// ```
///
/// As DLIST_STATIC_INIT, the twin takes the variable's address:
/// `static mut x: dclist_head = unsafe { DCLIST_STATIC_INIT(&raw mut x) };`.
pub const unsafe fn DCLIST_STATIC_INIT(name: *mut dclist_head) -> dclist_head {
    dclist_head {
        dlist: dlist_head {
            head: dlist_node {
                prev: &raw mut (*name).dlist.head,
                next: &raw mut (*name).dlist.head,
            },
        },
        count: 0,
    }
}

/// dclist_move_head
///     Move 'node' from its current position in the list to the head position
///     in 'head'.
///
/// Caution: 'node' must be a member of 'head'.
///
/// ```c
/// static inline void
/// dclist_move_head(dclist_head *head, dlist_node *node)
/// {
///     dlist_member_check(&head->dlist, node);
///     Assert(head->count > 0);
///
///     dlist_move_head(&head->dlist, node);
/// }
/// ```
#[inline(always)]
pub unsafe fn dclist_move_head(head: *mut dclist_head, node: *mut dlist_node) {
    dlist_member_check(&raw const (*head).dlist, node);
    Assert!((*head).count > 0);

    dlist_move_head(&raw mut (*head).dlist, node);
}

/// Return the last node in the list (there must be one).
///
/// ```c
/// static inline dlist_node *
/// dclist_tail_node(dclist_head *head)
/// {
///     Assert(head->count > 0);
///
///     return (dlist_node *) dlist_tail_element_off(&head->dlist, 0);
/// }
/// ```
#[inline(always)]
pub unsafe fn dclist_tail_node(head: *mut dclist_head) -> *mut dlist_node {
    Assert!((*head).count > 0);

    dlist_tail_element_off(&raw mut (*head).dlist, 0) as *mut dlist_node
}

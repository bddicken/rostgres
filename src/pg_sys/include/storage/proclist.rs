//! Twins of the inline functions in src/include/storage/proclist.h.

use core::ffi::*;

use crate::*;

/// Initialize a proclist.
///
/// ```c
/// static inline void
/// proclist_init(proclist_head *list)
/// {
///     list->head = list->tail = INVALID_PROC_NUMBER;
/// }
/// ```
///
/// `INVALID_PROC_NUMBER` is `(-1)`, an int, as ProcNumber is.
#[inline(always)]
pub unsafe fn proclist_init(list: *mut proclist_head) {
    (*list).tail = INVALID_PROC_NUMBER;
    (*list).head = (*list).tail;
}

/// Is the list empty?
///
/// ```c
/// static inline bool
/// proclist_is_empty(const proclist_head *list)
/// {
///     return list->head == INVALID_PROC_NUMBER;
/// }
/// ```
#[inline(always)]
pub unsafe fn proclist_is_empty(list: *const proclist_head) -> bool {
    (*list).head == INVALID_PROC_NUMBER
}

/// Get a pointer to a proclist_node inside a given PGPROC, given a procno and
/// the proclist_node field's offset within struct PGPROC.
///
/// ```c
/// static inline proclist_node *
/// proclist_node_get(int procno, size_t node_offset)
/// {
///     char       *entry = (char *) GetPGProcByNumber(procno);
///
///     return (proclist_node *) (entry + node_offset);
/// }
/// ```
#[inline(always)]
pub unsafe fn proclist_node_get(procno: c_int, node_offset: usize) -> *mut proclist_node {
    let entry: *mut c_char = GetPGProcByNumber(procno) as *mut c_char;

    entry.wrapping_add(node_offset) as *mut proclist_node
}

/// Insert a process at the end of a list.
///
/// ```c
/// static inline void
/// proclist_push_tail_offset(proclist_head *list, int procno, size_t node_offset)
/// {
///     proclist_node *node = proclist_node_get(procno, node_offset);
///
///     Assert(node->next == 0 && node->prev == 0);
///
///     if (list->tail == INVALID_PROC_NUMBER)
///     {
///         Assert(list->head == INVALID_PROC_NUMBER);
///         node->next = node->prev = INVALID_PROC_NUMBER;
///         list->head = list->tail = procno;
///     }
///     else
///     {
///         Assert(list->head != INVALID_PROC_NUMBER);
///         Assert(list->head != procno);
///         Assert(list->tail != procno);
///         node->prev = list->tail;
///         proclist_node_get(node->prev, node_offset)->next = procno;
///         node->next = INVALID_PROC_NUMBER;
///         list->tail = procno;
///     }
/// }
/// ```
#[inline(always)]
pub unsafe fn proclist_push_tail_offset(
    list: *mut proclist_head,
    procno: c_int,
    node_offset: usize,
) {
    let node: *mut proclist_node = proclist_node_get(procno, node_offset);

    Assert!((*node).next == 0 && (*node).prev == 0);

    if (*list).tail == INVALID_PROC_NUMBER {
        Assert!((*list).head == INVALID_PROC_NUMBER);
        (*node).prev = INVALID_PROC_NUMBER;
        (*node).next = (*node).prev;
        (*list).tail = procno;
        (*list).head = (*list).tail;
    } else {
        Assert!((*list).head != INVALID_PROC_NUMBER);
        Assert!((*list).head != procno);
        Assert!((*list).tail != procno);
        (*node).prev = (*list).tail;
        (*proclist_node_get((*node).prev, node_offset)).next = procno;
        (*node).next = INVALID_PROC_NUMBER;
        (*list).tail = procno;
    }
}

/// Delete a process from a list --- it must be in the list!
///
/// ```c
/// static inline void
/// proclist_delete_offset(proclist_head *list, int procno, size_t node_offset)
/// {
///     proclist_node *node = proclist_node_get(procno, node_offset);
///
///     Assert(node->next != 0 || node->prev != 0);
///
///     if (node->prev == INVALID_PROC_NUMBER)
///     {
///         Assert(list->head == procno);
///         list->head = node->next;
///     }
///     else
///         proclist_node_get(node->prev, node_offset)->next = node->next;
///
///     if (node->next == INVALID_PROC_NUMBER)
///     {
///         Assert(list->tail == procno);
///         list->tail = node->prev;
///     }
///     else
///         proclist_node_get(node->next, node_offset)->prev = node->prev;
///
///     node->next = node->prev = 0;
/// }
/// ```
#[inline(always)]
pub unsafe fn proclist_delete_offset(list: *mut proclist_head, procno: c_int, node_offset: usize) {
    let node: *mut proclist_node = proclist_node_get(procno, node_offset);

    Assert!((*node).next != 0 || (*node).prev != 0);

    if (*node).prev == INVALID_PROC_NUMBER {
        Assert!((*list).head == procno);
        (*list).head = (*node).next;
    } else {
        (*proclist_node_get((*node).prev, node_offset)).next = (*node).next;
    }

    if (*node).next == INVALID_PROC_NUMBER {
        Assert!((*list).tail == procno);
        (*list).tail = (*node).prev;
    } else {
        (*proclist_node_get((*node).next, node_offset)).prev = (*node).prev;
    }

    (*node).prev = 0;
    (*node).next = (*node).prev;
}

/// Helper macros to avoid repetition of offsetof(PGPROC, <member>).
/// 'link_member' is the name of a proclist_node member in PGPROC.
///
/// ```c
/// #define proclist_delete(list, procno, link_member) \
///     proclist_delete_offset((list), (procno), offsetof(PGPROC, link_member))
/// ```
#[macro_export]
macro_rules! proclist_delete {
    ($list:expr, $procno:expr, $link_member:ident) => {
        $crate::proclist_delete_offset(
            $list,
            $procno,
            ::core::mem::offset_of!($crate::PGPROC, $link_member),
        )
    };
}

/// ```c
/// #define proclist_push_tail(list, procno, link_member) \
///     proclist_push_tail_offset((list), (procno), offsetof(PGPROC, link_member))
/// ```
#[macro_export]
macro_rules! proclist_push_tail {
    ($list:expr, $procno:expr, $link_member:ident) => {
        $crate::proclist_push_tail_offset(
            $list,
            $procno,
            ::core::mem::offset_of!($crate::PGPROC, $link_member),
        )
    };
}

/// Iterate through the list pointed at by 'lhead', storing the current
/// position in 'iter'.  'link_member' is the name of a proclist_node member in
/// PGPROC.  Access the current position with iter.cur.
///
/// The only list modification allowed while iterating is deleting the current
/// node with proclist_delete(list, iter.cur, node_offset).
///
/// ```c
/// #define proclist_foreach_modify(iter, lhead, link_member)                  \
///     for (StaticAssertVariableIsOfTypeMacro(iter, proclist_mutable_iter),   \
///          StaticAssertVariableIsOfTypeMacro(lhead, proclist_head *),        \
///          (iter).cur = (lhead)->head,                                       \
///          (iter).next = (iter).cur == INVALID_PROC_NUMBER ? INVALID_PROC_NUMBER : \
///              proclist_node_get((iter).cur,                                 \
///                                offsetof(PGPROC, link_member))->next;       \
///          (iter).cur != INVALID_PROC_NUMBER;                                \
///          (iter).cur = (iter).next,                                         \
///          (iter).next = (iter).cur == INVALID_PROC_NUMBER ? INVALID_PROC_NUMBER : \
///              proclist_node_get((iter).cur,                                 \
///                                offsetof(PGPROC, link_member))->next)
/// ```
///
/// The C macro is the head of a `for` statement.  As dlist_foreach_modify!,
/// the twin takes the loop body as its last argument and does the step at
/// the top of every iteration but the first, so that a `continue` in the
/// body still runs it.  `iter` names a `proclist_mutable_iter` variable of
/// the caller's; `lhead` is a `*mut proclist_head` (the type the C asserts).
#[macro_export]
macro_rules! proclist_foreach_modify {
    ($iter:ident, $lhead:expr, $link_member:ident, $body:block) => {{
        let __lhead: *mut $crate::proclist_head = $lhead;
        let mut __first: bool = true;
        $iter.cur = (*__lhead).head;
        $iter.next = if $iter.cur == $crate::INVALID_PROC_NUMBER {
            $crate::INVALID_PROC_NUMBER
        } else {
            (*$crate::proclist_node_get(
                $iter.cur,
                ::core::mem::offset_of!($crate::PGPROC, $link_member),
            ))
            .next
        };
        loop {
            if !__first {
                $iter.cur = $iter.next;
                $iter.next = if $iter.cur == $crate::INVALID_PROC_NUMBER {
                    $crate::INVALID_PROC_NUMBER
                } else {
                    (*$crate::proclist_node_get(
                        $iter.cur,
                        ::core::mem::offset_of!($crate::PGPROC, $link_member),
                    ))
                    .next
                };
            }
            #[allow(unused_assignments)] /* never read after the last pass */
            {
                __first = false;
            }
            if !($iter.cur != $crate::INVALID_PROC_NUMBER) {
                break;
            }
            $body
        }
    }};
}

/// Insert a process at the beginning of a list.
///
/// ```c
/// static inline void
/// proclist_push_head_offset(proclist_head *list, int procno, size_t node_offset)
/// {
///     proclist_node *node = proclist_node_get(procno, node_offset);
///
///     Assert(node->next == 0 && node->prev == 0);
///
///     if (list->head == INVALID_PROC_NUMBER)
///     {
///         Assert(list->tail == INVALID_PROC_NUMBER);
///         node->next = node->prev = INVALID_PROC_NUMBER;
///         list->head = list->tail = procno;
///     }
///     else
///     {
///         Assert(list->tail != INVALID_PROC_NUMBER);
///         Assert(list->head != procno);
///         Assert(list->tail != procno);
///         node->next = list->head;
///         proclist_node_get(node->next, node_offset)->prev = procno;
///         node->prev = INVALID_PROC_NUMBER;
///         list->head = procno;
///     }
/// }
/// ```
#[inline(always)]
pub unsafe fn proclist_push_head_offset(
    list: *mut proclist_head,
    procno: c_int,
    node_offset: usize,
) {
    let node: *mut proclist_node = proclist_node_get(procno, node_offset);

    Assert!((*node).next == 0 && (*node).prev == 0);

    if (*list).head == INVALID_PROC_NUMBER {
        Assert!((*list).tail == INVALID_PROC_NUMBER);
        (*node).prev = INVALID_PROC_NUMBER;
        (*node).next = (*node).prev;
        (*list).tail = procno;
        (*list).head = (*list).tail;
    } else {
        Assert!((*list).tail != INVALID_PROC_NUMBER);
        Assert!((*list).head != procno);
        Assert!((*list).tail != procno);
        (*node).next = (*list).head;
        (*proclist_node_get((*node).next, node_offset)).prev = procno;
        (*node).prev = INVALID_PROC_NUMBER;
        (*list).head = procno;
    }
}

/// ```c
/// #define proclist_push_head(list, procno, link_member) \
///     proclist_push_head_offset((list), (procno), offsetof(PGPROC, link_member))
/// ```
#[macro_export]
macro_rules! proclist_push_head {
    ($list:expr, $procno:expr, $link_member:ident) => {
        $crate::proclist_push_head_offset(
            $list,
            $procno,
            ::core::mem::offset_of!($crate::PGPROC, $link_member),
        )
    };
}

/// Check whether a process is currently in a specific list.
///
/// ```c
/// static inline bool
/// proclist_contains_offset(const proclist_head *list, int procno,
///                          size_t node_offset)
/// {
///     const proclist_node *node = proclist_node_get(procno, node_offset);
///
///     /* If it's not in any list, it's definitely not in this one. */
///     if (node->prev == 0 && node->next == 0)
///         return false;
///
///     /*
///      * It must, in fact, be in this list.  Ideally, in assert-enabled builds,
///      * we'd verify that.  But since this function is typically used while
///      * holding a spinlock, crawling the whole list is unacceptable.  However,
///      * we can verify matters in O(1) time when the node is a list head or
///      * tail, and that seems worth doing, since in practice that should often
///      * be enough to catch mistakes.
///      */
///     Assert(node->prev != INVALID_PROC_NUMBER || list->head == procno);
///     Assert(node->next != INVALID_PROC_NUMBER || list->tail == procno);
///
///     return true;
/// }
/// ```
#[inline(always)]
pub unsafe fn proclist_contains_offset(
    list: *const proclist_head,
    procno: c_int,
    node_offset: usize,
) -> bool {
    let node: *const proclist_node = proclist_node_get(procno, node_offset);

    /* If it's not in any list, it's definitely not in this one. */
    if (*node).prev == 0 && (*node).next == 0 {
        return false;
    }

    /*
     * It must, in fact, be in this list.  Ideally, in assert-enabled builds,
     * we'd verify that.  But since this function is typically used while
     * holding a spinlock, crawling the whole list is unacceptable.  However,
     * we can verify matters in O(1) time when the node is a list head or
     * tail, and that seems worth doing, since in practice that should often
     * be enough to catch mistakes.
     */
    Assert!((*node).prev != INVALID_PROC_NUMBER || (*list).head == procno);
    Assert!((*node).next != INVALID_PROC_NUMBER || (*list).tail == procno);

    true
}

/// Remove and return the first process from a list (there must be one).
///
/// ```c
/// static inline PGPROC *
/// proclist_pop_head_node_offset(proclist_head *list, size_t node_offset)
/// {
///     PGPROC     *proc;
///
///     Assert(!proclist_is_empty(list));
///     proc = GetPGProcByNumber(list->head);
///     proclist_delete_offset(list, list->head, node_offset);
///     return proc;
/// }
/// ```
#[inline(always)]
pub unsafe fn proclist_pop_head_node_offset(
    list: *mut proclist_head,
    node_offset: usize,
) -> *mut PGPROC {
    let proc: *mut PGPROC;

    Assert!(!proclist_is_empty(list));
    proc = GetPGProcByNumber((*list).head);
    proclist_delete_offset(list, (*list).head, node_offset);
    proc
}

/// ```c
/// #define proclist_pop_head_node(list, link_member) \
///     proclist_pop_head_node_offset((list), offsetof(PGPROC, link_member))
/// ```
#[macro_export]
macro_rules! proclist_pop_head_node {
    ($list:expr, $link_member:ident) => {
        $crate::proclist_pop_head_node_offset(
            $list,
            ::core::mem::offset_of!($crate::PGPROC, $link_member),
        )
    };
}

/// ```c
/// #define proclist_contains(list, procno, link_member) \
///     proclist_contains_offset((list), (procno), offsetof(PGPROC, link_member))
/// ```
#[macro_export]
macro_rules! proclist_contains {
    ($list:expr, $procno:expr, $link_member:ident) => {
        $crate::proclist_contains_offset(
            $list,
            $procno,
            ::core::mem::offset_of!($crate::PGPROC, $link_member),
        )
    };
}

//! Twins of the macros in src/include/lib/ilist.h.
//!
//! Only the non-ILIST_DEBUG forms exist so far.  ILIST_DEBUG is a
//! developer-only compile-time option that no supported configuration sets;
//! with it, slist_check() and friends are real functions in ilist.c.

#[cfg(not(ILIST_DEBUG))]
use crate::slist_head;

/// `#define slist_check(head) ((void) (head))`
///
/// These macros avoid unused-variable warnings in the non-debug build.
#[cfg(not(ILIST_DEBUG))]
#[inline(always)]
pub fn slist_check(_head: *const slist_head) {}

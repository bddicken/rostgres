//! Twins of macros and inline functions in src/include/utils/relcache.h.

/// ```c
/// #ifdef USE_ASSERT_CHECKING
/// extern void AssertCouldGetRelation(void);
/// #else
/// static inline void
/// AssertCouldGetRelation(void)
/// {
/// }
/// #endif
/// ```
///
/// With assertions the function is the C one, from the bindings.  Without,
/// the header has this empty inline function, which bindgen does not emit.
#[cfg(not(USE_ASSERT_CHECKING))]
#[inline(always)]
pub unsafe fn AssertCouldGetRelation() {}

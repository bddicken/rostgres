//! Twins of the "global" variables of libxml2 that its headers make
//! macros: libxml/globals.h in libxml2 2.9 (the libxml2 of the macOS SDK,
//! and Debian's), libxml/xmlerror.h and libxml/xmlmemory.h in later
//! versions, which declare the same things.  Which declaration a header
//! gives depends on libxml2's configuration (LIBXML_THREAD_ENABLED,
//! LIBXML_THREAD_ALLOC_ENABLED) and, in Apple's headers, on the SDK
//! (LIBXML_HAS_DEPRECATED_MEMORY_ALLOCATION_FUNCTIONS).  build.rs makes
//! each of those a cfg exactly when the headers bindgen reads define it
//! (LIBXML_CFGS), and the twins choose as the headers' `#if`s do.

use core::ffi::*;

use crate::*;

/*
 * The error handler variables.  With threads, each is a macro reading
 * through a function that returns the current thread's copy:
 *
 * #ifdef LIBXML_THREAD_ENABLED
 * #define xmlStructuredError \
 * (*(__xmlStructuredError()))
 * #else
 * XMLPUBVAR xmlStructuredErrorFunc xmlStructuredError;
 * #endif
 *
 * and the same for xmlStructuredErrorContext, xmlGenericError and
 * xmlGenericErrorContext.  utils/adt/xml.c only reads them, so each twin
 * returns the value.  Every libxml2 Postgres is built with on the
 * platforms the port supports is built with threads; the branch without
 * has no twin, and a build against such a libxml2 fails here.
 */
#[cfg(not(LIBXML_THREAD_ENABLED))]
compile_error!(
    "libxml2 was configured without threads (LIBXML_THREAD_ENABLED): \
     include/libxml/globals.rs has no twins for its global variables"
);

/// `#define xmlStructuredError (*(__xmlStructuredError()))`
#[cfg(LIBXML_THREAD_ENABLED)]
#[inline(always)]
pub unsafe fn xmlStructuredError() -> xmlStructuredErrorFunc {
    *__xmlStructuredError()
}

/// `#define xmlStructuredErrorContext (*(__xmlStructuredErrorContext()))`
#[cfg(LIBXML_THREAD_ENABLED)]
#[inline(always)]
pub unsafe fn xmlStructuredErrorContext() -> *mut c_void {
    *__xmlStructuredErrorContext()
}

/// `#define xmlGenericError (*(__xmlGenericError()))`
#[cfg(LIBXML_THREAD_ENABLED)]
#[inline(always)]
pub unsafe fn xmlGenericError() -> xmlGenericErrorFunc {
    *__xmlGenericError()
}

/// `#define xmlGenericErrorContext (*(__xmlGenericErrorContext()))`
#[cfg(LIBXML_THREAD_ENABLED)]
#[inline(always)]
pub unsafe fn xmlGenericErrorContext() -> *mut c_void {
    *__xmlGenericErrorContext()
}

/*
 * xmlFree.  The headers declare it in one of three ways:
 *
 * #ifdef LIBXML_THREAD_ALLOC_ENABLED
 * #ifdef LIBXML_THREAD_ENABLED
 * XMLPUBFUN  xmlFreeFunc * XMLCALL __xmlFree(void);
 * #define xmlFree \
 * (*(__xmlFree()))
 * #else
 * XMLPUBVAR xmlFreeFunc xmlFree;
 * #endif
 * ...
 * #else // !LIBXML_THREAD_ALLOC_ENABLED
 * XMLPUBVAR xmlFreeFunc xmlFree;
 * ...
 * #endif
 *
 * and then, in Apple's headers only, after all of these:
 *
 * #if defined(LIBXML_HAS_DEPRECATED_MEMORY_ALLOCATION_FUNCTIONS)
 * #define xmlFree(ptr) free(ptr)
 * #endif
 *
 * C calls xmlFree(ptr): through the function pointer in the variable (or
 * in the current thread's copy of it), or, with Apple's function-like
 * macro, free() directly.  The twin is that call.  The variable has the
 * macro's name, so build.rs leaves it out of the bindings (BLOCKLIST) and
 * it is declared below under another Rust name, with its own link name.
 * Apple's SDK defines the last symbol (macOS); Debian's libxml2 has
 * neither LIBXML_THREAD_ALLOC_ENABLED nor it (Linux), so it calls through
 * the variable.
 */

/// `#define xmlFree(ptr) free(ptr)` (Apple's headers)
#[cfg(LIBXML_HAS_DEPRECATED_MEMORY_ALLOCATION_FUNCTIONS)]
#[inline(always)]
pub unsafe fn xmlFree<T>(ptr: *mut T) {
    free(ptr.cast::<c_void>())
}

/// `#define xmlFree (*(__xmlFree()))`, called: `xmlFree(ptr)`
#[cfg(all(
    not(LIBXML_HAS_DEPRECATED_MEMORY_ALLOCATION_FUNCTIONS),
    LIBXML_THREAD_ALLOC_ENABLED,
    LIBXML_THREAD_ENABLED
))]
#[inline(always)]
pub unsafe fn xmlFree<T>(ptr: *mut T) {
    (*__xmlFree()).unwrap_unchecked()(ptr.cast::<c_void>())
}

#[cfg(all(
    not(LIBXML_HAS_DEPRECATED_MEMORY_ALLOCATION_FUNCTIONS),
    not(all(LIBXML_THREAD_ALLOC_ENABLED, LIBXML_THREAD_ENABLED))
))]
unsafe extern "C" {
    /// `XMLPUBVAR xmlFreeFunc xmlFree;`
    ///
    /// `static mut`: libxml2 itself writes the variable (xmlMemSetup(),
    /// xmlGcMemSetup()), and xml.c's xml_memory_init() calls xmlMemSetup()
    /// mid-session under USE_LIBXMLCONTEXT.
    #[link_name = "xmlFree"]
    static mut xmlFree_variable: xmlFreeFunc;
}

/// `XMLPUBVAR xmlFreeFunc xmlFree;`, called: `xmlFree(ptr)`
#[cfg(all(
    not(LIBXML_HAS_DEPRECATED_MEMORY_ALLOCATION_FUNCTIONS),
    not(all(LIBXML_THREAD_ALLOC_ENABLED, LIBXML_THREAD_ENABLED))
))]
#[inline(always)]
pub unsafe fn xmlFree<T>(ptr: *mut T) {
    let func: xmlFreeFunc = *&raw const xmlFree_variable;
    func.unwrap_unchecked()(ptr.cast::<c_void>())
}

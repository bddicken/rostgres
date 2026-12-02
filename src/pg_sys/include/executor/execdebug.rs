//! Twins of the macros in src/include/executor/execdebug.h.
//!
//! Each prints only in a build with the developer symbol of its group
//! defined (none is in any supported build); otherwise it expands to
//! nothing and its arguments are not evaluated, as in the C.

/// ```c
/// #ifdef EXEC_NESTLOOPDEBUG
/// #define NL1_printf(s, a)                printf(s, a)
/// #else
/// #define NL1_printf(s, a)
/// #endif
/// ```
#[macro_export]
macro_rules! NL1_printf {
    ($s:literal, $a:expr) => {
        #[cfg(EXEC_NESTLOOPDEBUG)]
        $crate::printf!($s, $a);
    };
}

/// ```c
/// #ifdef EXEC_NESTLOOPDEBUG
/// #define ENL1_printf(message)            printf("ExecNestLoop: %s\n", message)
/// #else
/// #define ENL1_printf(message)
/// #endif
/// ```
#[macro_export]
macro_rules! ENL1_printf {
    ($message:expr) => {
        #[cfg(EXEC_NESTLOOPDEBUG)]
        $crate::printf!("ExecNestLoop: %s\n", $message);
    };
}

/// ```c
/// #define T_OR_F(b)               ((b) ? "true" : "false")
/// ```
#[inline(always)]
pub fn T_OR_F(b: bool) -> *const core::ffi::c_char {
    if b {
        c"true".as_ptr()
    } else {
        c"false".as_ptr()
    }
}

/// ```c
/// #define NULL_OR_TUPLE(slot)     (TupIsNull(slot) ? "null" : "a tuple")
/// ```
#[inline(always)]
pub unsafe fn NULL_OR_TUPLE(slot: *mut crate::TupleTableSlot) -> *const core::ffi::c_char {
    if crate::TupIsNull(slot) {
        c"null".as_ptr()
    } else {
        c"a tuple".as_ptr()
    }
}

/// ```c
/// #ifdef EXEC_MERGEJOINDEBUG
/// #define MJ_printf(s)                    printf(s)
/// #else
/// #define MJ_printf(s)
/// #endif
/// ```
#[macro_export]
macro_rules! MJ_printf {
    ($s:literal) => {
        #[cfg(EXEC_MERGEJOINDEBUG)]
        $crate::printf!($s);
    };
}

/// ```c
/// #ifdef EXEC_MERGEJOINDEBUG
/// #define MJ1_printf(s, p)                printf(s, p)
/// #else
/// #define MJ1_printf(s, p)
/// #endif
/// ```
#[macro_export]
macro_rules! MJ1_printf {
    ($s:literal, $p:expr) => {
        #[cfg(EXEC_MERGEJOINDEBUG)]
        $crate::printf!($s, $p);
    };
}

/// ```c
/// #ifdef EXEC_MERGEJOINDEBUG
/// #define MJ2_printf(s, p1, p2)           printf(s, p1, p2)
/// #else
/// #define MJ2_printf(s, p1, p2)
/// #endif
/// ```
#[macro_export]
macro_rules! MJ2_printf {
    ($s:literal, $p1:expr, $p2:expr) => {
        #[cfg(EXEC_MERGEJOINDEBUG)]
        $crate::printf!($s, $p1, $p2);
    };
}

/// ```c
/// #ifdef EXEC_MERGEJOINDEBUG
/// #define MJ_debugtup(slot)               debugtup(slot, NULL)
/// #else
/// #define MJ_debugtup(slot)
/// #endif
/// ```
#[macro_export]
macro_rules! MJ_debugtup {
    ($slot:expr) => {
        #[cfg(EXEC_MERGEJOINDEBUG)]
        $crate::debugtup($slot, core::ptr::null_mut());
    };
}

/// ```c
/// #ifdef EXEC_MERGEJOINDEBUG
/// #define MJ_dump(state)                  ExecMergeTupleDump(state)
/// #else
/// #define MJ_dump(state)
/// #endif
/// ```
///
/// ExecMergeTupleDump is the static function of nodeMergejoin.c, found
/// where the macro is used, as in the C.
#[macro_export]
macro_rules! MJ_dump {
    ($state:expr) => {
        #[cfg(EXEC_MERGEJOINDEBUG)]
        ExecMergeTupleDump($state);
    };
}

/// ```c
/// #ifdef EXEC_MERGEJOINDEBUG
/// #define MJ_DEBUG_COMPARE(res) \
///   MJ1_printf("  MJCompare() returns %d\n", (res))
/// #else
/// #define MJ_DEBUG_COMPARE(res)
/// #endif
/// ```
#[macro_export]
macro_rules! MJ_DEBUG_COMPARE {
    ($res:expr) => {
        $crate::MJ1_printf!("  MJCompare() returns %d\n", $res);
    };
}

/// ```c
/// #ifdef EXEC_MERGEJOINDEBUG
/// #define MJ_DEBUG_QUAL(clause, res) \
///   MJ2_printf("  ExecQual(%s, econtext) returns %s\n", \
///              CppAsString(clause), T_OR_F(res))
/// #else
/// #define MJ_DEBUG_QUAL(clause, res)
/// #endif
/// ```
///
/// CppAsString(clause) is the spelling of the argument, as a C string.
#[macro_export]
macro_rules! MJ_DEBUG_QUAL {
    ($clause:ident, $res:expr) => {
        $crate::MJ2_printf!(
            "  ExecQual(%s, econtext) returns %s\n",
            concat!(stringify!($clause), "\0").as_ptr() as *const core::ffi::c_char,
            $crate::T_OR_F($res)
        );
    };
}

/// ```c
/// #ifdef EXEC_MERGEJOINDEBUG
/// #define MJ_DEBUG_PROC_NODE(slot) \
///   MJ2_printf("  %s = ExecProcNode(...) returns %s\n", \
///              CppAsString(slot), NULL_OR_TUPLE(slot))
/// #else
/// #define MJ_DEBUG_PROC_NODE(slot)
/// #endif
/// ```
///
/// CppAsString(slot) is the spelling of the argument, as a C string.
#[macro_export]
macro_rules! MJ_DEBUG_PROC_NODE {
    ($slot:ident) => {
        $crate::MJ2_printf!(
            "  %s = ExecProcNode(...) returns %s\n",
            concat!(stringify!($slot), "\0").as_ptr() as *const core::ffi::c_char,
            $crate::NULL_OR_TUPLE($slot)
        );
    };
}

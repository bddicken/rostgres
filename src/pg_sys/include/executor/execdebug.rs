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

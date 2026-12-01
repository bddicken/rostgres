//! Twins of the macros in src/include/utils/memdebug.h.
//!
//! The header includes <valgrind/memcheck.h> under `#ifdef USE_VALGRIND`
//! and otherwise defines each Valgrind client request as an empty
//! statement.  USE_VALGRIND is a developer-only symbol of
//! pg_config_manual.h (`/* #define USE_VALGRIND */`), which no supported
//! build defines; it is a cfg of the same name (RULES.md, section 8).  The
//! client requests themselves are inline assembly in Valgrind's header and
//! have no twins yet, so a build with `--cfg USE_VALGRIND` fails to compile
//! where they are used.

use crate::*;

/// `#define VALGRIND_CHECK_MEM_IS_DEFINED(addr, size) do {} while (0)`
///
/// The C macro does not evaluate its arguments.  Callers pass expressions
/// without side effects, computed with wrapping pointer arithmetic, so that
/// evaluating them changes nothing.
#[cfg(not(USE_VALGRIND))]
#[inline(always)]
pub fn VALGRIND_CHECK_MEM_IS_DEFINED<T>(_addr: *const T, _size: Size) {}

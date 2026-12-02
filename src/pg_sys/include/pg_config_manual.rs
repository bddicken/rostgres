//! Twins of the symbols of src/include/pg_config_manual.h that the
//! headers define from other symbols, rather than leaving to the
//! developer to define by hand.

/// Define this to cause pfree()'d memory to be cleared immediately, to
/// facilitate catching bugs that refer to already-freed values.
/// Right now, this gets defined automatically if --enable-cassert.
///
/// ```c
/// #ifdef USE_ASSERT_CHECKING
/// #define CLOBBER_FREED_MEMORY
/// #endif
/// ```
///
/// The header derives the symbol, so the preprocessor decides it: build.rs
/// reads it back from the bindings (MANUAL_CFGS, manual_cfgs.h) and sets a
/// cfg of the same name for pg_sys and for every crate with the
/// config_cfgs.rs build script.  The constant is that cfg as a value, for
/// code that keeps both branches compiled: `#ifdef CLOBBER_FREED_MEMORY`
/// becomes `if CLOBBER_FREED_MEMORY` (list.rs) or
/// `#[cfg(CLOBBER_FREED_MEMORY)]` (bump.rs, slab.rs).
pub const CLOBBER_FREED_MEMORY: bool = cfg!(CLOBBER_FREED_MEMORY);

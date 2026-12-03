//! Twins of the inline functions in src/include/port/pg_cpu.h.
//!
//! The header declares everything only `#if defined(USE_SSE2) ||
//! defined(__i386__)`; c.h defines USE_SSE2 when `__x86_64__` (or
//! `_M_AMD64`) is defined (see port/simd.rs), so the twin is under the
//! target's cfg, not CONFIG_CFGS.  On other targets bindgen binds nothing
//! from the header and this module is empty.

/// ```c
/// static inline bool
/// x86_feature_available(X86FeatureId feature)
/// {
///     if (X86Features[INIT_PG_X86] == false)
///         set_x86_features();
///
///     return X86Features[feature];
/// }
/// ```
///
/// `X86Features` is `extern bool X86Features[]`, bound as a zero-length
/// array, so it is indexed through a pointer.
#[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
#[allow(clippy::bool_comparison)] /* as the C writes it */
#[inline(always)]
pub unsafe fn x86_feature_available(feature: crate::X86FeatureId) -> bool {
    let features: *const bool = (&raw const crate::X86Features).cast::<bool>();

    if *features.add(crate::INIT_PG_X86 as usize) == false {
        crate::set_x86_features();
    }

    *features.add(feature as usize)
}

//! Twins of the macros of libxml2's libxml/xmlversion.h.

use crate::*;

/// LIBXML_TEST_VERSION:
///
/// Macro to check that the libxml version in use is compatible with
/// the version the software has been compiled against
///
/// `#define LIBXML_TEST_VERSION xmlCheckVersion(20913);`
///
/// The header writes the number of the version it belongs to, which is
/// LIBXML_VERSION of the same header.  The C's use has no semicolon after
/// the macro, so the twin is a statement.
#[inline(always)]
pub unsafe fn LIBXML_TEST_VERSION() {
    xmlCheckVersion(LIBXML_VERSION);
}

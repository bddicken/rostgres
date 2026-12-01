/*
 * system_headers.h
 *	  System headers that pg_sys takes declarations from and that none of
 *	  the backend headers in wrapper.h includes.
 *
 * Bindgen emits only the items of these headers that build.rs names in
 * SYSTEM_ALLOWLIST (and the types those items use).  Each header is listed
 * with the port that first needed it.
 */

/* utils/adt/genfile.c: struct stat and stat(), S_IFMT, S_IFDIR, S_IFREG */
#include <sys/stat.h>

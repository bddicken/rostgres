/*
 * extra_decls.h
 *	  Prototypes from backend headers that cannot be given to bindgen whole.
 *
 * Each declaration here is copied exactly from the header named above it.
 * That header is left out of wrapper.h, which includes this file last, so
 * that the rest of the header never reaches bindgen.  build.rs allowlists
 * this file so that bindgen emits what is declared in it.
 */

/*
 * utils/ascii.h: includes port/simd.h, which pulls in <arm_neon.h> on arm64
 * and makes binding generation take minutes instead of seconds.  The only
 * other thing the header declares is the static inline is_valid_ascii(),
 * which no port uses yet.
 */
extern void ascii_safe_strlcpy(char *dest, const char *src, size_t destsiz);

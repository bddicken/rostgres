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

/*
 * utils/misc/guc_internal.h: a header of the backend directory, not of
 * src/include, so not on bindgen's include path.  utils/misc/guc_funcs.c
 * and utils/misc/guc.c use its three prototypes.
 */
extern int	guc_name_compare(const char *namea, const char *nameb);
extern ConfigVariable *ProcessConfigFileInternal(GucContext context,
												 bool applySettings, int elevel);
extern void record_config_file_error(const char *errmsg,
									 const char *config_file,
									 int lineno,
									 ConfigVariable **head_p,
									 ConfigVariable **tail_p);

/*
 * libpq-be-fe-helpers.h: backend source files may not include it (it
 * includes libpq-fe.h).  libpq/be-fe-helpers.c defines the function and
 * carries its own copy of this declaration.
 */
extern bool libpqsrv_is_valid_proxy_option(const char *keyword);

# Copyright (c) 2022-2026, PostgreSQL Global Development Group

common_sources = files(
  'archive.c',
  'base64.c',
  'binaryheap.c',
  'blkreftable.c',
  'checksum_helper.c',
  'compression.c',
  'controldata_utils.c',
  'encnames.c',
  'exec.c',
  'file_perm.c',
  'file_utils.c',
  'hashfn.c',
  'instr_time.c',
  'ip.c',
  'jsonapi.c',
  'keywords.c',
  'kwlookup.c',
  'link-canary.c',
  'md5_common.c',
  'parse_manifest.c',
  'percentrepl.c',
  'pg_get_line.c',
  'pg_lzcompress.c',
  'pg_prng.c',
  'pgfnames.c',
  'psprintf.c',
  'relpath.c',
  'rmtree.c',
  'saslprep.c',
  'scram-common.c',
  'string.c',
  'stringinfo.c',
  'unicode_case.c',
  'unicode_category.c',
  'unicode_norm.c',
  'username.c',
  'wait_error.c',
  'wchar.c',
)

if ssl.found()
  common_sources += files(
    'cryptohash_openssl.c',
    'hmac_openssl.c',
  )
else
  common_sources += files(
    'cryptohash.c',
    'hmac.c',
    'md5.c',
    'sha1.c',
    'sha2.c',
  )
endif

# Files whose server build is their Rust port (port/shared-c.tsv;
# port/DECISIONS.md, decision 3).  The _srv variant leaves them out, of
# common_sources and of the sub-libraries with flags of their own alike,
# and the server links src/common/crate.rs instead; the frontend variants
# compile them as before.  The _srv_c variant compiles them as the server
# would, for port/tools/shared-c-check.py (src/backend/meson.build) only:
# nothing links it.  port/tools/land.py adds to this list.
common_sources_rust = [
  'archive.c',
  'base64.c',
  'binaryheap.c',
  'blkreftable.c',
  'checksum_helper.c',
  'compression.c',
  'config_info.c',
  'controldata_utils.c',
  'cryptohash_openssl.c',
  'd2s.c',
  'encnames.c',
  'exec.c',
  'f2s.c',
  'file_perm.c',
  'file_utils.c',
  'hashfn.c',
  'hmac_openssl.c',
  'instr_time.c',
  'ip.c',
  'jsonapi.c',
  'keywords.c',
  'kwlookup.c',
  'link-canary.c',
  'md5_common.c',
  'parse_manifest.c',
  'percentrepl.c',
  'pg_get_line.c',
  'pg_lzcompress.c',
  'pg_prng.c',
  'pgfnames.c',
  'psprintf.c',
  'relpath.c',
  'rmtree.c',
  'saslprep.c',
  'scram-common.c',
  'string.c',
  'stringinfo.c',
  'unicode_case.c',
  'unicode_category.c',
  'unicode_norm.c',
  'username.c',
  'wait_error.c',
  'wchar.c',
]

# kwlist_d.rs is the same list in Rust, for keywords.rs (the server's
# keywords.c; port/RULES.md, section 13).  Only the header is a C source.
common_kwlist = custom_target('kwlist',
  input: files('../include/parser/kwlist.h'),
  output: ['kwlist_d.h', 'kwlist_d.rs'],
  depend_files: gen_kwlist_deps,
  command: [gen_kwlist_cmd, '--extern', '--rust'])
generated_sources += common_kwlist.to_list()
common_sources += common_kwlist[0]

# The code imported from Ryu gets a pass on declaration-after-statement,
# in order to keep it more closely aligned with its upstream.
ryu_sources = files(
  'd2s.c',
  'f2s.c',
)
ryu_cflags = []

ryu_cflags += cflags_no_decl_after_statement

config_info_sources = files('config_info.c',)
config_info_cflags = [
  '-DVAL_CC="@0@"'.format(var_cc),
  '-DVAL_CPPFLAGS="@0@"'.format(var_cppflags),
  '-DVAL_CFLAGS="@0@"'.format(var_cflags),
  '-DVAL_CFLAGS_SL="@0@"'.format(var_cflags_sl),
  '-DVAL_LDFLAGS="@0@"'.format(var_ldflags),
  '-DVAL_LDFLAGS_EX="@0@"'.format(var_ldflags_ex),
  '-DVAL_LDFLAGS_SL="@0@"'.format(var_ldflags_sl),
  '-DVAL_LIBS="@0@"'.format(var_libs),
]

# The same values for config_info.c's Rust port (config_info.rs), which the
# server links (port/DECISIONS.md, 3): a Rust file in the build directory,
# written from the same variables, each value the bytes the C compiler
# reads from its -D"..." literal above.  rostgres_rust_depends
# (src/backend/meson.build) holds it, so that it exists before cargo runs.
config_info_vals_rs = custom_target('config_info_vals_rs',
  output: 'config_info_vals.rs',
  depend_files: files('../tools/gen_config_info_vals.py'),
  command: [python, files('../tools/gen_config_info_vals.py'), '@OUTPUT@',
    'VAL_CC=' + var_cc,
    'VAL_CPPFLAGS=' + var_cppflags,
    'VAL_CFLAGS=' + var_cflags,
    'VAL_CFLAGS_SL=' + var_cflags_sl,
    'VAL_LDFLAGS=' + var_ldflags,
    'VAL_LDFLAGS_EX=' + var_ldflags_ex,
    'VAL_LDFLAGS_SL=' + var_ldflags_sl,
    'VAL_LIBS=' + var_libs,
  ],
)

# Some files need to be built with different cflags. The different sets are
# defined here.
common_cflags = {
  'ryu': ryu_cflags,
  'config_info': config_info_cflags,
}
common_sources_cflags = {
  'ryu': ryu_sources,
  'config_info': config_info_sources
}

# Each list of sources, split into what the server compiles (_srv) and
# what it takes from the Rust (_srv_c).
common_sources_split = {}
common_sources_rust_count = 0
common_sources_srv_count = 0
foreach listname, sources : {'': common_sources} + common_sources_cflags
  srv = []
  srv_c = []
  foreach f : sources
    if fs.name(f) in common_sources_rust
      srv_c += f
    else
      srv += f
    endif
  endforeach
  common_sources_split += {listname: {'_srv': srv, '_srv_c': srv_c}}
  common_sources_rust_count += srv_c.length()
  # (a generated header in a list is not a file to compile)
  foreach f : srv
    if fs.name(f).endswith('.c')
      common_sources_srv_count += 1
    endif
  endforeach
endforeach


# A few files are currently only built for frontend, not server.
# logging.c is excluded from OBJS_FRONTEND_SHLIB (shared library) as
# a matter of policy, because it is not appropriate for general purpose
# libraries such as libpq to report errors directly.  fe_memutils.c is
# excluded because libpq must not exit() on allocation failure.
#
# The excluded files for _shlib builds are pulled into their own static
# library, for the benefit of test programs that need not follow the
# shlib rules.

common_sources_frontend_shlib = common_sources
common_sources_frontend_shlib += files(
  'restricted_token.c',
  'sprompt.c',
)

common_sources_excluded_shlib = files(
  'fe_memutils.c',
  'logging.c',
)

common_sources_frontend_static = [
  common_sources_frontend_shlib,
  common_sources_excluded_shlib,
]

# Build pgcommon once for backend, once for use in frontend binaries, and
# once for use in shared libraries
#
# XXX: in most environments we could probably link_whole pgcommon_shlib
# against pgcommon_static, instead of compiling twice.
#
# For the server build of pgcommon, depend on lwlocknames_h and because at
# least cryptohash_openssl.c, hmac_openssl.c depend on it.
# controldata_utils.c depends on wait_event_types_h. That's arguably a
# layering violation, but ...
pgcommon = {}
pgcommon_variants = {
  '_srv': internal_lib_args + {
    'sources': common_sources_split['']['_srv'] + [lwlocknames_h] + [wait_event_types_h],
    'dependencies': [backend_common_code],
  },
  '_srv_c': internal_lib_args + {
    # kwlist_d.h, which keywords.c includes, is generated before this
    # variant compiles it, as for _srv
    'sources': common_sources_split['']['_srv_c'] + [common_kwlist[0]] + [lwlocknames_h] + [wait_event_types_h],
    'dependencies': [backend_common_code],
  },
  '': default_lib_args + {
    'sources': common_sources_frontend_static,
    'dependencies': [frontend_common_code],
    # Files in libpgcommon.a should use/export the "xxx_private" versions
    # of pg_char_to_encoding() and friends.
    'c_args': ['-DUSE_PRIVATE_ENCODING_FUNCS'],
  },
  '_shlib': default_lib_args + {
    'pic': true,
    'sources': common_sources_frontend_shlib,
    'dependencies': [frontend_common_code],
    # The JSON API normally exits on out-of-memory; disable that behavior for
    # shared library builds. This requires libpq's pqexpbuffer.h.
    'c_args': ['-DJSONAPI_USE_PQEXPBUFFER'],
    'include_directories': include_directories('../interfaces/libpq'),
  },
}

foreach name, opts : pgcommon_variants
  # (an empty static library is an error on macOS).  Once every file the
  # server compiles from this directory is Rust, there is no
  # libpgcommon_srv: common_srv is then an empty list, which the server's
  # link and shared_c_check take as "no library".
  if name == '_srv_c' and common_sources_rust_count == 0
    continue
  endif
  if name == '_srv' and common_sources_srv_count == 0
    continue
  endif

  # Build internal static libraries for sets of files that need to be built
  # with different cflags
  cflag_libs = []
  foreach cflagname, sources : common_sources_cflags
    sources = common_sources_split[cflagname].get(name, sources)
    if sources.length() == 0
      continue
    endif
    c_args = opts.get('c_args', []) + common_cflags[cflagname]
    cflag_libs += static_library('libpgcommon@0@_@1@'.format(name, cflagname),
      c_pch: pch_c_h,
      kwargs: opts + {
        'include_directories': [
          include_directories('.'),
          opts.get('include_directories', []),
        ],
        'sources': sources,
        'c_args': c_args,
        'build_by_default': false,
        'install': false,
      },
    )
  endforeach

  lib = static_library('libpgcommon@0@'.format(name),
      link_with: cflag_libs,
      link_whole: cflag_libs,
      c_pch: pch_c_h,
      kwargs: opts + {
        'include_directories': [
          include_directories('.'),
          opts.get('include_directories', []),
        ],
        'dependencies': opts['dependencies'] + [ssl],
        'install': install_internal_static_lib and not name.startswith('_srv'),
      }
    )
  pgcommon += {name: lib}
endforeach

common_srv = pgcommon.get('_srv', [])
common_srv_c = pgcommon.get('_srv_c', [])
common_shlib = pgcommon['_shlib']
common_static = pgcommon['']

common_excluded_shlib = static_library('libpgcommon_excluded_shlib',
  sources: common_sources_excluded_shlib,
  dependencies: [frontend_common_code],
  build_by_default: false,
  kwargs: default_lib_args + {
    'install': false,
  },
)

subdir('unicode')

# Copyright (c) 2022-2026, PostgreSQL Global Development Group

backend_build_deps = [backend_code]
backend_sources = []
backend_link_with = [pgport_srv, common_srv]

generated_backend_sources = []
post_export_backend_sources = []

subdir('access')
subdir('archive')
subdir('backup')
subdir('bootstrap')
subdir('catalog')
subdir('commands')
subdir('executor')
subdir('foreign')
subdir('jit')
subdir('lib')
subdir('libpq')
subdir('main')
subdir('nodes')
subdir('optimizer')
subdir('parser')
subdir('partitioning')
subdir('port')
subdir('postmaster')
subdir('regex')
subdir('replication')
subdir('rewrite')
subdir('statistics')
subdir('storage')
subdir('tcop')
subdir('tsearch')
subdir('utils')

subdir('po', if_found: libintl)

# The C half of the Rust form of PG_TRY, which has to call sigsetjmp() from
# C.  Not part of the port; it goes away in phase F (see the file).
backend_sources += files('../pg_sys/pg_rust_try.c')


backend_link_args = []
backend_link_depends = []


# Files that frontend programs also compile, whose server build is their
# Rust port (port/shared-c.tsv; port/DECISIONS.md, decision 3).  postgres
# leaves them out of what it compiles, wherever a subdirectory added them
# (rmgr_desc_sources, xlogreader_sources, timezone_sources and the rest),
# and links the Rust instead; the frontend programs that name them
# (pg_waldump, pg_rewind, initdb) still compile the C.  The same files are
# compiled once more as the server would compile them, into a library that
# nothing links: it is what shared_c_check below holds the Rust library
# against.  src/common and src/port keep lists of their own
# (common_sources_rust, pgport_sources_rust).  port/tools/land.py adds to
# this list.
backend_sources_rust = files(
  '../timezone/localtime.c',
  'access/rmgrdesc/brindesc.c',
  'access/rmgrdesc/clogdesc.c',
  'access/rmgrdesc/committsdesc.c',
  'access/rmgrdesc/dbasedesc.c',
  'access/rmgrdesc/genericdesc.c',
  'access/rmgrdesc/gindesc.c',
  'access/rmgrdesc/gistdesc.c',
  'access/rmgrdesc/hashdesc.c',
  'access/rmgrdesc/heapdesc.c',
  'access/rmgrdesc/logicalmsgdesc.c',
  'access/rmgrdesc/mxactdesc.c',
  'access/rmgrdesc/nbtdesc.c',
  'access/rmgrdesc/relmapdesc.c',
  'access/rmgrdesc/replorigindesc.c',
  'access/rmgrdesc/rmgrdesc_utils.c',
  'access/rmgrdesc/seqdesc.c',
  'access/rmgrdesc/smgrdesc.c',
  'access/rmgrdesc/spgdesc.c',
  'access/rmgrdesc/standbydesc.c',
  'access/rmgrdesc/tblspcdesc.c',
  'access/rmgrdesc/xactdesc.c',
  'access/rmgrdesc/xlogdesc.c',
  'access/transam/xlogreader.c',
  'access/transam/xlogstats.c',
)

backend_sources_rust_paths = []
foreach f : backend_sources_rust
  backend_sources_rust_paths += f.full_path()
endforeach
backend_sources_c = []
foreach f : backend_sources
  if f.full_path() not in backend_sources_rust_paths
    backend_sources_c += f
  endif
endforeach
backend_sources = backend_sources_c
# timezone_sources comes from src/timezone/meson.build, and the list above
# names its files as '../timezone/...': the two full paths are equal only
# where Meson normalizes them (1.12 on macOS does, 1.7 in the Linux image
# does not), so these are compared by file name within the directory.
timezone_sources_rust_names = []
foreach f : backend_sources_rust
  if fs.name(fs.parent(f.full_path())) == 'timezone'
    timezone_sources_rust_names += fs.name(f)
  endif
endforeach
timezone_sources_c = []
foreach f : timezone_sources
  if fs.name(f) not in timezone_sources_rust_names
    timezone_sources_c += f
  endif
endforeach
timezone_sources = timezone_sources_c

postgres_rust_c = []
if backend_sources_rust.length() > 0
  postgres_rust_c = static_library('postgres_rust_c',
    backend_sources_rust,
    dependencies: backend_build_deps,
    kwargs: internal_lib_args,
  )
endif


# The Rust half of the backend.  Every ported subsystem is a crate next to
# the C it replaces; src/backend/crate.rs gathers them into one static
# library.  It is linked in whole rather than on demand for two reasons: a
# ported function may be referenced only by loadable modules, and linking in
# whole turns "ported, but the C file is still in the build" into a duplicate
# symbol error instead of a silent choice between the two.
cargo = find_program('cargo')

# Every cargo invocation builds pg_sys, whose bindings are generated from
# the C headers, some of them generated (gram.h by backend_parser): each
# custom target that runs cargo depends on all of them.
rostgres_rust_depends = [generated_backend_headers_stamp, backend_parser]
# kwlist_d.rs, which src/common/keywords.rs includes
rostgres_rust_depends += common_kwlist
# src/common/config_info.rs includes config_info_vals.rs (src/common/meson.build)
rostgres_rust_depends += config_info_vals_rs

# The Cargo profile (Cargo.toml): release or cassert, with thin LTO or
# without.  LTO makes an incremental build more than twice as slow, so by
# default only the build without cassert has it.
rust_lto = get_option('rostgres_lto').enabled() or (get_option('rostgres_lto').auto() and not get_option('cassert'))
if get_option('cassert')
  cargo_profile = rust_lto ? 'cassert-lto' : 'cassert'
else
  cargo_profile = rust_lto ? 'release' : 'release-nolto'
endif

# Profile-guided optimisation of the Rust, off by default; nothing below
# changes when it is off.  port/tools/pgo-build.sh drives the two stages:
# 'generate' instruments every Rust library (the backend's and the
# modules') and links the LLVM profiler runtime into each (rustc's
# profiler_builtins, which a static library carries); a process writes its
# counts at exit() (proc_exit), not at _exit().  'use' optimizes with the
# merged profile.  The flags reach rustc through cargo-build.sh's
# --rustflags, for the libraries' crates only, not build scripts.
# port/perf/README.md, "Profile-guided optimisation".
rust_pgo = get_option('rostgres_pgo')
cargo_pgo_args = []
cargo_pgo_depend_files = []
if rust_pgo == 'generate'
  rust_pgo_dir = get_option('rostgres_pgo_profile')
  if rust_pgo_dir == ''
    rust_pgo_dir = meson.project_build_root() / 'pgo-raw'
  endif
  # Value profiling (the targets of indirect calls, and the sizes of
  # memcpy and memset calls) keeps a few values per site; the default runs
  # out on fmgr's and the executor's calls, and says so on every exit.
  cargo_pgo_args = ['--rustflags',
    '-Cprofile-generate=' + rust_pgo_dir + ' -Cllvm-args=-vp-counters-per-site=4']
  # A forked child starts with its parent's counts, which it would add to
  # the profile once more at its exit: the postmaster's, once per
  # connection.  This resets them in the child.
  backend_sources += files('../pg_sys/pgo_generate.c')
elif rust_pgo == 'use'
  rust_pgo_profile = get_option('rostgres_pgo_profile')
  if rust_pgo_profile == '' or not fs.is_file(rust_pgo_profile)
    error('-Drostgres_pgo=use needs -Drostgres_pgo_profile=<merged .profdata file> (port/tools/pgo-build.sh)')
  endif
  # The profile gives branch weights (block layout, which side of a branch
  # falls through, where spills go) and nothing else:
  # - no function or call site counts as hot or cold.  With them, the
  #   inliner takes hot callees into recursive functions
  #   (eval_const_expressions_mutator's frame grew from 160 to 1136
  #   bytes), and a 2000-term expression or a jsonb array 7000 deep, which
  #   19.0 evaluates, ran out of stack; code the training never reached
  #   was optimized for size;
  # - no indirect call promotion, which turns a hot call through a pointer
  #   into a comparison of the pointer with a function's address and a
  #   direct call or the inlined body: comparisons that
  #   fn-address-check.py would have to tell apart from the code's own,
  #   and, in the interpreter, a dispatch that is no longer a jump.
  # port/perf/README.md, "Profile-guided optimisation", has the numbers.
  cargo_pgo_args = ['--rustflags',
    '-Cprofile-use=' + rust_pgo_profile + ' -Cllvm-args=-disable-icp' +
    ' -Cllvm-args=-profile-summary-hot-count=1000000000000000000' +
    ' -Cllvm-args=-profile-summary-cold-count=0']
  cargo_pgo_depend_files = files(rust_pgo_profile)
endif

rostgres_backend = custom_target('rostgres_backend',
  output: 'librostgres_backend.a',
  depfile: 'librostgres_backend.d',
  depend_files: cargo_pgo_depend_files,
  command: [
    files('../../port/tools/cargo-build.sh'),
  ] + cargo_pgo_args + [
    cargo,
    meson.project_source_root(),
    meson.project_build_root(),
    cargo_profile,
    '@DEPFILE@',
    'rostgres_backend', '@OUTPUT@',
  ],
  # The bindings are generated from the C headers, some of which are
  # themselves generated (gram.h, for gram_wrapper.h, by backend_parser).
  depends: rostgres_rust_depends,
  console: true,
  build_by_default: false,
)

if host_system == 'darwin'
  backend_link_args += '-Wl,-force_load,' + rostgres_backend.full_path()
else
  backend_link_args += [
    '-Wl,--whole-archive', rostgres_backend.full_path(), '-Wl,--no-whole-archive',
  ]
endif
backend_link_depends += rostgres_backend

# Linking the Rust library in whole makes a function that is both C and
# Rust in postgres_lib a duplicate symbol.  It does not do that for the
# static libraries linked on demand (libpgcommon_srv, libpgport_srv), and a
# shared file whose C the server no longer compiles but whose Rust is
# missing would fail the link only if postgres itself calls it, not if only
# loadable modules do.  This check fails the build in both cases, before
# postgres is linked: see port/tools/shared-c-check.py.
shared_c_check = custom_target('shared_c_check',
  output: 'shared-c-check.stamp',
  depend_files: files('../../port/shared-c.tsv'),
  command: [
    python, files('../../port/tools/shared-c-check.py'),
    '--nm', nm,
    '--list', files('../../port/shared-c.tsv'),
    '--stamp', '@OUTPUT@',
    '--rust', rostgres_backend,
    '--ported-c', postgres_rust_c, common_srv_c, pgport_srv_c,
    '--server-c', common_srv, pgport_srv,
  ],
  build_by_default: false,
)
backend_link_depends += shared_c_check


# On Windows also make the backend depend on dbghelp, for backtrace support
if host_system == 'windows' and cc.get_id() == 'msvc'
  backend_build_deps += cc.find_library('dbghelp')
endif


# On windows when compiling with msvc we need to make postgres export all its
# symbols so that extension libraries can use them. For that we need to scan
# the constituting objects and generate a file specifying all the functions as
# exported (variables need an "import" declaration in the header, hence
# PGDLLEXPORT, but functions work without that, due to import libraries
# basically being trampolines).
#
# For dtrace probes we need to invoke dtrace on all input files, before
# linking the final executable (see more below).
#
#
# On meson there's currently no easy way to do this that I found. So we build
# a static library with all the input objects, run our script to generate
# exports, and build the final executable using that static library
#
# We could do that only if either dtrace or msvc is in use, but it seems
# easier to just always do so.
#
# Can't name the static library 'postgres', because msbuild ends up with a
# conflict for the .pdb file otherwise.

postgres_lib = static_library('postgres_lib',
  backend_sources + timezone_sources + generated_backend_sources,
  link_whole: backend_link_with,
  dependencies: backend_build_deps,
  c_pch: pch_postgres_h,
  kwargs: internal_lib_args,
)

if cc.get_id() == 'msvc'
  postgres_def = custom_target('postgres.def',
    command: [perl, files('../tools/msvc_gendef.pl'),
              '--arch', host_cpu,
              '--tempdir', '@PRIVATE_DIR@',
              '--deffile', '@OUTPUT@',
              '@INPUT@'],
    input: [postgres_lib, common_srv, pgport_srv],
    output: 'postgres.def',
    depends: [postgres_lib, common_srv, pgport_srv],
    install: false,
    build_by_default: false,
  )

  backend_link_args += '/DEF:@0@'.format(postgres_def.full_path())
  backend_link_depends += postgres_def
  # Due to the way msvc and meson's precompiled headers implementation
  # interact, we need to have symbols from the full library available. Could
  # be restricted to b_pch=true.
  backend_link_with += postgres_lib

elif host_system == 'aix'
  # The '.' argument leads mkldexport.sh to emit "#! .", which refers to the
  # main executable, allowing extension libraries to resolve their undefined
  # symbols to symbols in the postgres binary.
  postgres_imp = custom_target('postgres.imp',
    command: [files('port/aix/mkldexport.sh'), '@INPUT@', '.'],
    input: postgres_lib,
    output: 'postgres.imp',
    capture: true,
    install: true,
    install_dir: dir_lib_pkg,
    build_by_default: false,
  )
  # -Wl,-bE:exportfile indicates these symbols are exported by postgres binary
  backend_link_args += '-Wl,-bE:@0@'.format(postgres_imp.full_path())
  backend_link_depends += postgres_imp
  install_data(
	'port/aix/mkldexport.sh',
	install_dir: dir_pgxs / 'src/backend/port/aix')
endif

backend_input = []
backend_objs = [postgres_lib.extract_all_objects(recursive: false)]

# As of 1/2010:
# The probes.o file is necessary for dtrace support on Solaris, and on recent
# versions of systemtap.  (Older systemtap releases just produce an empty
# file, but that's okay.)  However, macOS's dtrace doesn't use it and doesn't
# even recognize the -G option.  So, build probes.o except on macOS.
# This might need adjustment as other platforms add dtrace support.
#
# On at least linux we don't actually need to pass in all the objects, but
# at least on FreeBSD and Solaris we have to.
#
# XXX: The reason we don't use the objects for generated sources is that doing
# so is not supported in older meson versions. Luckily we don't have probes in
# generated sources...
if dtrace.found() and host_system != 'darwin'
  backend_input += custom_target(
    'probes.o',
    input: ['utils/probes.d', postgres_lib.extract_objects(backend_sources, timezone_sources)],
    output: 'probes.o',
    command: [dtrace, '-C', '-G', '-o', '@OUTPUT@', '-s', '@INPUT@'],
    install: false,
  )
endif

if host_system == 'windows'
  post_export_backend_sources += rc_bin_gen.process(win32ver_rc, extra_args: [
    '--NAME', 'postgres',
    '--FILEDESC', 'PostgreSQL Server',])
endif

postgres = executable('postgres',
  backend_input,
  sources: post_export_backend_sources,
  objects: backend_objs,
  link_args: backend_link_args,
  link_with: backend_link_with,
  link_depends: backend_link_depends,
  export_dynamic: true,
  implib: 'postgres',
  dependencies: backend_build_deps,
  kwargs: default_bin_args,
)

backend_targets += postgres

# A function whose address the code compares (ssup->comparator ==
# ssup_datum_signed_cmp) must not share it with another function, which
# LLVM's function merging would do to two functions with identical bodies;
# and the expression interpreter's step functions must keep distinct
# addresses and end in jumps.  This check reads the linked postgres's
# machine code and fails the build unless each compared function the Rust
# defines has a section of its own and an address no other symbol has, and
# the step functions are as they must be: see port/tools/fn-address-check.py
# and port/RULES.md, section 3.
if host_system != 'windows'
  objdump = find_program('objdump', 'llvm-objdump', native: true)
  fn_address_check = custom_target('fn_address_check',
    input: [postgres, rostgres_backend],
    output: 'fn-address-check.stamp',
    command: [
      python, files('../../port/tools/fn-address-check.py'),
      '--nm', nm,
      '--objdump', objdump,
      '--source-root', meson.project_source_root(),
      '--rust-lib', '@INPUT1@',
      '--stamp', '@OUTPUT@',
    # A profile-guided build's register allocation leaves registers that
    # hold a function's address on one path and a pointer on another,
    # which a path-insensitive reading takes for a comparison: there, an
    # operand counts only if it holds a function's address on every path.
    ] + (rust_pgo == 'use' ? ['--all-paths'] : []) + [
      '@INPUT0@',
    ],
    build_by_default: true,
  )
endif

pg_mod_c_args = cflags_mod
pg_mod_cxx_args = cxxflags_mod
pg_mod_link_args = ldflags_sl + ldflags_mod
pg_mod_link_depend = []

# A few platforms like MacOS and Windows link shared modules against postgres,
# or a [import] library derived from it. Set up the link flags for that.
if mod_link_args_fmt.length() > 0
  # To avoid unnecessary build-time dependencies on other operating systems,
  # only add the dependency when necessary.
  pg_mod_link_depend += postgres

  name = mod_link_with_name.format('postgres')
  link_with_uninst = meson.current_build_dir() / name
  link_with_inst = '${@0@}/@1@'.format(mod_link_with_dir, name)

  foreach el : mod_link_args_fmt
    pg_mod_link_args += el.format(link_with_uninst)
  endforeach
endif


# Note there's intentionally no dependency on pgport/common here - we want the
# symbols from the main binary for extension modules, rather than the
# extension linking separately to pgport/common.
backend_mod_code = declare_dependency(
  compile_args: pg_mod_c_args,
  include_directories: postgres_inc,
  link_args: pg_mod_link_args,
  sources: generated_backend_headers_stamp,
  dependencies: backend_mod_deps,
)

# normal extension modules
pg_mod_args = default_mod_args + {
  'dependencies': [backend_mod_code],
  'cpp_args': pg_mod_cxx_args,
  'link_depends': pg_mod_link_depend,
}

# extension modules that shouldn't be installed by default, as they're only
# for testing
pg_test_mod_args = pg_mod_args + {
  'install': false
}



# Loadable modules built from Rust (port/RULES.md, section 12;
# port/DECISIONS.md, decision 5): the module's name, and the directory,
# relative to the top of the source tree, of its crate, whose package is
# 'mod_' + the name.  One cargo invocation builds the static libraries of
# all of them; the module's own meson.build links its library into the
# shared_module of the module's name with pg_rust_mod_args[name].
rust_modules = {
  'cyrillic': 'src/backend/utils/mb/conversion_procs/cyrillic',
  'dict_snowball': 'src/backend/snowball',
  'euc2004_sjis2004': 'src/backend/utils/mb/conversion_procs/euc2004_sjis2004',
  'euc_jp_and_sjis': 'src/backend/utils/mb/conversion_procs/euc_jp_and_sjis',
  'euc_tw_and_big5': 'src/backend/utils/mb/conversion_procs/euc_tw_and_big5',
  'latin2_and_win1250': 'src/backend/utils/mb/conversion_procs/latin2_and_win1250',
  'libpqwalreceiver': 'src/backend/replication/libpqwalreceiver',
  'pgoutput': 'src/backend/replication/pgoutput',
  'pgrepack': 'src/backend/replication/pgrepack',
  'utf8_and_big5': 'src/backend/utils/mb/conversion_procs/utf8_and_big5',
  'utf8_and_cyrillic': 'src/backend/utils/mb/conversion_procs/utf8_and_cyrillic',
  'utf8_and_euc2004': 'src/backend/utils/mb/conversion_procs/utf8_and_euc2004',
  'utf8_and_euc_cn': 'src/backend/utils/mb/conversion_procs/utf8_and_euc_cn',
  'utf8_and_euc_jp': 'src/backend/utils/mb/conversion_procs/utf8_and_euc_jp',
  'utf8_and_euc_kr': 'src/backend/utils/mb/conversion_procs/utf8_and_euc_kr',
  'utf8_and_euc_tw': 'src/backend/utils/mb/conversion_procs/utf8_and_euc_tw',
  'utf8_and_gb18030': 'src/backend/utils/mb/conversion_procs/utf8_and_gb18030',
  'utf8_and_gbk': 'src/backend/utils/mb/conversion_procs/utf8_and_gbk',
  'utf8_and_iso8859': 'src/backend/utils/mb/conversion_procs/utf8_and_iso8859',
  'utf8_and_iso8859_1': 'src/backend/utils/mb/conversion_procs/utf8_and_iso8859_1',
  'utf8_and_johab': 'src/backend/utils/mb/conversion_procs/utf8_and_johab',
  'utf8_and_sjis': 'src/backend/utils/mb/conversion_procs/utf8_and_sjis',
  'utf8_and_sjis2004': 'src/backend/utils/mb/conversion_procs/utf8_and_sjis2004',
  'utf8_and_uhc': 'src/backend/utils/mb/conversion_procs/utf8_and_uhc',
  'utf8_and_win': 'src/backend/utils/mb/conversion_procs/utf8_and_win',
}

# Loadable modules built from Rust whose crate needs files that the
# module's own meson.build generates, after this point (plpgsql's crate
# binds pl_gram.h and includes the Rust of the two keyword lists).  Each
# has a cargo target of its own in its meson.build, defined after those
# files, with rust_module_cargo_command and `depends: rostgres_rust_depends
# + [<the generated targets>]`, and links its static library into its
# shared_module with pg_rust_mod_link_args[name] + {'link_with': <that
# target>}, plus rust_mod_load_fmt (below) with the library's path where
# that is not empty.
rust_modules_own_target = {
  'plpgsql': 'src/pl/plpgsql/src',
}

# The start of the command of every cargo target for modules; pairs of a
# package and its output follow (port/tools/cargo-build.sh).
rust_module_cargo_command = [
  files('../../port/tools/cargo-build.sh'),
] + cargo_pgo_args + [
  cargo,
  meson.project_source_root(),
  meson.project_build_root(),
  cargo_profile,
  '@DEPFILE@',
]
rust_module_command = rust_module_cargo_command
rust_module_outputs = []
foreach name, dir : rust_modules
  rust_module_command += ['mod_' + name, '@OUTPUT@0@@'.format(rust_module_outputs.length())]
  rust_module_outputs += 'libmod_@0@.a'.format(name)
endforeach

# Cargo locks its target directory, so this and rostgres_backend run one
# after the other when both need building.
rostgres_modules = custom_target('rostgres_modules',
  output: rust_module_outputs,
  depfile: 'rostgres_modules.d',
  depend_files: cargo_pgo_depend_files,
  command: rust_module_command,
  depends: rostgres_rust_depends,
  console: true,
  build_by_default: false,
)

# How a module's static library is linked.  The library holds the module's
# crate and, after it, all of pg_sys, core and compiler_builtins.  It is
# linked as an ordinary archive, so only the members that are needed are
# pulled in, starting from the module's exports, which -u names (ld64
# would pull them in for the export list alone; GNU ld does not).  The
# export list, made from exports.txt in the crate's directory (the C
# module's exports, name for name), hides every other symbol, as
# -fvisibility=hidden does for the C.  Dead-stripping then drops every
# function and object that no export reaches, so that nothing of pg_sys or
# core stays in the module unless the module calls it.
#
# rust_mod_load_fmt: the archive once more, by path, on macOS with
# -force_load (added where the library is known, below and in a module's
# own meson.build).  Modules there are linked with -bundle_loader
# postgres, and ld64 binds an undefined symbol to the bundle loader's
# definition rather than load the archive member that defines it, whatever
# the order of the two on the line, with -load_hidden, and without
# -undefined dynamic_lookup.  This tree's postgres exports the Rust core
# library and rust_eh_personality, so a module's calls into Rust's own
# runtime (the panic functions that bounds and overflow checks call under
# the cassert profile) were bound to postgres, and 19.0's postgres cannot
# satisfy them (port/RULES.md, section 12).  With every member loaded, the
# module's own copy is the definition; dead-stripping then drops what no
# export reaches, except compiler-rt's outline-atomic helpers (lse_*.o,
# objects without subsections), which ld64 keeps, hidden and unreferenced.
# GNU ld has no loader on the link line and takes the archive's members
# for every symbol they define, so nothing is added there.
if host_system == 'darwin'
  rust_mod_undefined_fmt = '-Wl,-u,_@0@'
  rust_mod_gc_args = ['-Wl,-dead_strip']
  rust_mod_load_fmt = '-Wl,-force_load,@0@'
else
  rust_mod_undefined_fmt = '-Wl,--require-defined=@0@'
  rust_mod_gc_args = ['-Wl,--gc-sections']
  rust_mod_load_fmt = ''
endif

# The C half of PG_TRY (src/pg_sys/pg_rust_try.c), compiled into a module
# whose Rust uses PG_TRY, so that the module does not call this tree's
# postgres for it: 19.0's has no pg_rust_try() (port/RULES.md, section
# 12).  The export list hides it, as -fvisibility=hidden does.
rust_mod_try_sources = files('../pg_sys/pg_rust_try.c')

# pg_rust_mod_link_args[name]: the shared_module arguments of every module
# built from Rust except the static library (link_with).
pg_rust_mod_link_args = {}
foreach name, dir : rust_modules + rust_modules_own_target
  exports = meson.project_source_root() / dir / 'exports.txt'
  export_file = custom_target(name + '.exports',
    kwargs: gen_export_kwargs + {
      'input': exports,
      'output': name + '.' + export_file_suffix,
    },
  )

  link_args = [export_fmt.format(export_file.full_path())] + rust_mod_gc_args
  # The profiler runtime's registration of its exit handler, which nothing
  # in an instrumented library refers to (a C compiler's driver adds this
  # -u); the export list keeps the runtime's symbols local to the module.
  if rust_pgo == 'generate'
    link_args += rust_mod_undefined_fmt.format('__llvm_profile_runtime')
  endif
  foreach line : fs.read(exports).split('\n')
    words = line.strip().split()
    if words.length() > 0 and not words[0].startswith('#')
      link_args += rust_mod_undefined_fmt.format(words[0])
    endif
  endforeach

  pg_rust_mod_link_args += {
    name: pg_mod_args + {
      'link_args': link_args,
      'link_depends': pg_mod_args['link_depends'] + [export_file],
    },
  }
endforeach

# pg_rust_mod_args[name]: those of a module in rust_modules, with its
# static library from rostgres_modules.
pg_rust_mod_args = {}
foreach name, dir : rust_modules
  lib = rostgres_modules[pg_rust_mod_args.keys().length()]
  args = pg_rust_mod_link_args[name] + {'link_with': lib}
  if rust_mod_load_fmt != ''
    args += {'link_args': args['link_args'] + [rust_mod_load_fmt.format(lib.full_path())]}
  endif
  pg_rust_mod_args += {name: args}
endforeach


# Shared modules that, on some system, link against the server binary. Only
# enter these after we defined the server build.

subdir('jit/llvm')
subdir('replication/libpqwalreceiver')
subdir('replication/pgoutput')
subdir('replication/pgrepack')
subdir('snowball')
subdir('utils/mb/conversion_procs')

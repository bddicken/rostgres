# Copyright (c) 2022-2026, PostgreSQL Global Development Group

# pl_comp.c, pl_exec.c, pl_funcs.c, pl_handler.c and pl_scanner.c are
# Rust, in the crate mod_plpgsql of this directory (port/RULES.md,
# section 12), built by plpgsql_rust below.
plpgsql_sources = []

pl_gram = custom_target('gram',
  input: 'pl_gram.y',
  kwargs: bison_kw,
)
generated_sources += pl_gram.to_list()
plpgsql_sources += pl_gram

# The condition names, also as Rust (--rust), which pl_comp.rs includes;
# no C file of the module includes plerrcodes.h any more.
gen_plerrcodes = files('generate-plerrcodes.pl')
pl_errcodes = custom_target('plerrcodes',
  input: ['../../../../src/backend/utils/errcodes.txt'],
  output: ['plerrcodes.h', 'plerrcodes.rs'],
  command: [perl, gen_plerrcodes, '--outfile', '@OUTPUT0@',
    '--rust', '@OUTPUT1@', '@INPUT0@'],
)
generated_sources += pl_errcodes.to_list()

# The keyword lists, also as Rust (--rust), which pl_scanner.rs includes;
# no C file of the module includes them any more.
pl_reserved = custom_target('pl_reserved_kwlist',
  input: ['pl_reserved_kwlist.h'],
  output: ['pl_reserved_kwlist_d.h', 'pl_reserved_kwlist_d.rs'],
  depend_files: gen_kwlist_deps,
  command: [gen_kwlist_cmd, '--varname', 'ReservedPLKeywords', '--rust'],
)
generated_sources += pl_reserved.to_list()

pl_unreserved = custom_target('pl_unreserved_kwlist',
  input: ['pl_unreserved_kwlist.h'],
  output: ['pl_unreserved_kwlist_d.h', 'pl_unreserved_kwlist_d.rs'],
  depend_files: gen_kwlist_deps,
  command: [gen_kwlist_cmd, '--varname', 'UnreservedPLKeywords', '--rust'],
)
generated_sources += pl_unreserved.to_list()

# The Rust part of the module, the static library of the crate mod_plpgsql
# (src/backend/meson.build, rust_modules_own_target): its own cargo
# invocation, which runs after the files generated above, since the
# crate's build script binds pl_gram.h and pl_scanner.rs includes the
# keyword lists' Rust.  Cargo locks its target directory, and the console
# pool runs one cargo target at a time.
plpgsql_rust = custom_target('rostgres_mod_plpgsql',
  output: 'libmod_plpgsql.a',
  depfile: 'libmod_plpgsql.d',
  depend_files: cargo_pgo_depend_files,
  command: rust_module_cargo_command + ['mod_plpgsql', '@OUTPUT@'],
  depends: rostgres_rust_depends + [pl_gram, pl_errcodes, pl_reserved, pl_unreserved],
  console: true,
  build_by_default: false,
)

if host_system == 'windows'
  plpgsql_sources += rc_lib_gen.process(win32ver_rc, extra_args: [
    '--NAME', 'plpgsql',
    '--FILEDESC', 'PL/pgSQL - procedural language',])
endif

# pl_exec.rs and pl_handler.rs use PG_TRY.
plpgsql_sources += rust_mod_try_sources

plpgsql_link_args = pg_rust_mod_link_args['plpgsql'] + {'link_with': plpgsql_rust}
if rust_mod_load_fmt != ''
  plpgsql_link_args += {
    'link_args': plpgsql_link_args['link_args'] +
      [rust_mod_load_fmt.format(plpgsql_rust.full_path())],
  }
endif

plpgsql = shared_module('plpgsql',
  plpgsql_sources,
  c_pch: pch_postgres_h,
  include_directories: include_directories('.'),
  kwargs: plpgsql_link_args,
)
pl_targets += plpgsql

install_data(
  'plpgsql.control',
  'plpgsql--1.0.sql',
  install_dir: dir_data_extension,
)

install_headers(
  'plpgsql.h',
  install_dir: dir_include_server
)


tests += {
  'name': 'plpgsql',
  'sd': meson.current_source_dir(),
  'bd': meson.current_build_dir(),
  'regress': {
    'sql': [
      'plpgsql_array',
      'plpgsql_cache',
      'plpgsql_call',
      'plpgsql_control',
      'plpgsql_copy',
      'plpgsql_domain',
      'plpgsql_misc',
      'plpgsql_record',
      'plpgsql_simple',
      'plpgsql_transaction',
      'plpgsql_trap',
      'plpgsql_trigger',
      'plpgsql_varprops',
    ],
  },
}

subdir('po', if_found: libintl)

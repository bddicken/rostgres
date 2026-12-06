# Copyright (c) 2022-2026, PostgreSQL Global Development Group

# libpqwalreceiver.c is Rust, in the crate mod_libpqwalreceiver of this
# directory (port/RULES.md, section 12), linked in by
# pg_rust_mod_args['libpqwalreceiver'].  Its Rust uses PG_TRY (the twins of
# libpq/libpq-be-fe-helpers.h), whose C half is compiled into the module.
libpqwalreceiver_sources = rust_mod_try_sources

if host_system == 'windows'
  libpqwalreceiver_sources += rc_lib_gen.process(win32ver_rc, extra_args: [
    '--NAME', 'pqwalreceiver',
    '--FILEDESC', 'libpqwalreceiver - receive WAL during streaming replication',])
endif

libpqwalreceiver = shared_module('pqwalreceiver',
  libpqwalreceiver_sources,
  kwargs: pg_rust_mod_args['libpqwalreceiver'] + {
    'name_prefix': 'lib',
    'dependencies': pg_rust_mod_args['libpqwalreceiver']['dependencies'] + [libpq],
  }
)

backend_targets += libpqwalreceiver

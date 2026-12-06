# Copyright (c) 2026, PostgreSQL Global Development Group

# pgrepack.c is Rust, in the crate mod_pgrepack of this directory
# (port/RULES.md, section 12), linked in by pg_rust_mod_args['pgrepack'].
pgrepack_sources = []

if host_system == 'windows'
  pgrepack_sources += rc_lib_gen.process(win32ver_rc, extra_args: [
    '--NAME', 'pgrepack',
    '--FILEDESC', 'pgrepack - logical replication output plugin for REPACK',])
endif

pgrepack = shared_module('pgrepack',
  pgrepack_sources,
  kwargs: pg_rust_mod_args['pgrepack'],
)

backend_targets += pgrepack

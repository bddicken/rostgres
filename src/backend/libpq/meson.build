# Copyright (c) 2022-2026, PostgreSQL Global Development Group

backend_sources += files(
  'auth-oauth.c',
  'auth-scram.c',
  'auth.c',
  'be-fsstubs.c',
  'hba.c',
)

if ssl.found()
  backend_sources += files('be-secure-openssl.c')
endif

if gssapi.found()
  backend_sources += files(
    'be-secure-gssapi.c',
    'be-gssapi-common.c'
  )
endif

install_data(
  'pg_hba.conf.sample',
  'pg_ident.conf.sample',
  'pg_hosts.conf.sample',
  install_dir: dir_data,
)

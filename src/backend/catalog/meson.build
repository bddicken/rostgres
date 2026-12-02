# Copyright (c) 2022-2026, PostgreSQL Global Development Group

backend_sources += files(
  'aclchk.c',
  'dependency.c',
  'heap.c',
  'index.c',
  'namespace.c',
  'objectaddress.c',
  'pg_operator.c',
  'pg_proc.c',
  'pg_shdepend.c',
  'pg_type.c',
  'storage.c',
)


install_data(
  'information_schema.sql',
  'sql_features.txt',
  'system_functions.sql',
  'system_views.sql',
  install_dir: dir_data,
)

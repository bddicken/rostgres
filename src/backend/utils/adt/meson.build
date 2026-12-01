# Copyright (c) 2022-2026, PostgreSQL Global Development Group

# Some code in numeric.c benefits from auto-vectorization
numeric_backend_lib = static_library('numeric_backend_lib',
  'numeric.c',
  dependencies: backend_build_deps,
  kwargs: internal_lib_args,
  c_args: vectorize_cflags,
)

backend_link_with += numeric_backend_lib

backend_sources += files(
  'acl.c',
  'array_selfuncs.c',
  'array_typanalyze.c',
  'array_userfuncs.c',
  'arrayfuncs.c',
  'arraysubs.c',
  'bytea.c',
  'cash.c',
  'date.c',
  'datetime.c',
  'datum.c',
  'dbsize.c',
  'encode.c',
  'enum.c',
  'expandedrecord.c',
  'float.c',
  'formatting.c',
  'genfile.c',
  'geo_ops.c',
  'geo_spgist.c',
  'int.c',
  'int8.c',
  'json.c',
  'jsonb.c',
  'jsonb_gin.c',
  'jsonb_util.c',
  'jsonfuncs.c',
  'jsonpath.c',
  'jsonpath_exec.c',
  'like_support.c',
  'lockfuncs.c',
  'misc.c',
  'multirangetypes.c',
  'multirangetypes_selfuncs.c',
  'network.c',
  'network_gist.c',
  'network_selfuncs.c',
  'network_spgist.c',
  'numutils.c',
  'oracle_compat.c',
  'orderedsetaggs.c',
  'pg_dependencies.c',
  'pg_locale.c',
  'pg_locale_icu.c',
  'pg_locale_libc.c',
  'pg_ndistinct.c',
  'pgstatfuncs.c',
  'rangetypes.c',
  'rangetypes_gist.c',
  'rangetypes_selfuncs.c',
  'rangetypes_spgist.c',
  'regexp.c',
  'regproc.c',
  'ri_triggers.c',
  'rowtypes.c',
  'ruleutils.c',
  'selfuncs.c',
  'timestamp.c',
  'tsgistidx.c',
  'tsquery.c',
  'tsrank.c',
  'tsvector_op.c',
  'uuid.c',
  'varbit.c',
  'varchar.c',
  'varlena.c',
  'windowfuncs.c',
  'xid8funcs.c',
  'xml.c',
)


jsonpath_scan = custom_target('jsonpath_scan',
  input: 'jsonpath_scan.l',
  output: 'jsonpath_scan.c',
  command: [flex_cmd, '--no-backup', '--', '-CF', '-p', '-p'],
)
generated_sources += jsonpath_scan

jsonpath_gram = custom_target('jsonpath_parse',
  input: 'jsonpath_gram.y',
  kwargs: bison_kw,
)
generated_sources += jsonpath_gram.to_list()

# so we don't need to add . as an include dir for the whole backend
backend_link_with += static_library('jsonpath',
  jsonpath_scan, jsonpath_gram,
  dependencies: [backend_code],
  include_directories: include_directories('.'),
  kwargs: internal_lib_args,
)

#generated_backend_sources += jsonpath_gram.to_list()

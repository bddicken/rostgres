# Copyright (c) 2022-2026, PostgreSQL Global Development Group

encodings = {
  'cyrillic': ['cyrillic/cyrillic.c'],
  'euc2004_sjis2004': ['euc2004_sjis2004/euc2004_sjis2004.c'],
  'euc_jp_and_sjis': ['euc_jp_and_sjis/euc_jp_and_sjis.c'],
  'euc_tw_and_big5': [
    'euc_tw_and_big5/euc_tw_and_big5.c',
    'euc_tw_and_big5/big5.c',
  ],
  'utf8_and_cyrillic': ['utf8_and_cyrillic/utf8_and_cyrillic.c'],
  'utf8_and_gb18030': ['utf8_and_gb18030/utf8_and_gb18030.c'],
  'utf8_and_iso8859': ['utf8_and_iso8859/utf8_and_iso8859.c'],
  'utf8_and_iso8859_1': ['utf8_and_iso8859_1/utf8_and_iso8859_1.c'],
  'utf8_and_win': ['utf8_and_win/utf8_and_win.c'],
}

foreach encoding, sources : encodings
  source_files = files(sources)

  if host_system == 'windows'
    source_files += rc_lib_gen.process(win32ver_rc, extra_args: [
      '--NAME', encoding])
  endif

  backend_targets += shared_module(encoding,
    source_files,
    kwargs: pg_mod_args,
  )
endforeach

# The modules built from Rust: src/backend/meson.build lists them in
# rust_modules and builds their static libraries.
foreach encoding : [
    'latin2_and_win1250',
    'utf8_and_big5',
    'utf8_and_euc2004',
    'utf8_and_euc_cn',
    'utf8_and_euc_jp',
    'utf8_and_euc_kr',
    'utf8_and_euc_tw',
    'utf8_and_gbk',
    'utf8_and_johab',
    'utf8_and_sjis',
    'utf8_and_sjis2004',
    'utf8_and_uhc',
  ]
  source_files = []

  if host_system == 'windows'
    source_files += rc_lib_gen.process(win32ver_rc, extra_args: [
      '--NAME', encoding])
  endif

  backend_targets += shared_module(encoding,
    source_files,
    kwargs: pg_rust_mod_args[encoding],
  )
endforeach

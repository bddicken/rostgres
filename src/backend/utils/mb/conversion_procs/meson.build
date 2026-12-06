# Copyright (c) 2022-2026, PostgreSQL Global Development Group

# Every conversion module is built from Rust: src/backend/meson.build lists
# them in rust_modules and builds their static libraries.
foreach encoding : [
    'cyrillic',
    'euc2004_sjis2004',
    'euc_jp_and_sjis',
    'euc_tw_and_big5',
    'latin2_and_win1250',
    'utf8_and_big5',
    'utf8_and_cyrillic',
    'utf8_and_euc2004',
    'utf8_and_euc_cn',
    'utf8_and_euc_jp',
    'utf8_and_euc_kr',
    'utf8_and_euc_tw',
    'utf8_and_gb18030',
    'utf8_and_gbk',
    'utf8_and_iso8859',
    'utf8_and_iso8859_1',
    'utf8_and_johab',
    'utf8_and_sjis',
    'utf8_and_sjis2004',
    'utf8_and_uhc',
    'utf8_and_win',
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

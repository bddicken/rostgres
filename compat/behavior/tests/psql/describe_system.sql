-- psql's describe commands over the system's own objects: the catalogs,
-- built-in functions, operators, types, casts, conversions, access methods
-- with their operator classes and families, text search, collations,
-- languages, schemas, roles, settings and the system views.  Nothing is
-- made but two roles; what is described is what initdb left, so that the
-- catalog contents the port's bootstrap writes and the queries psql runs
-- over them are both compared.  Listings that run to thousands of lines
-- (\dfS, \dOS with every ICU locale) are taken by pattern only.

CREATE ROLE sys_reader LOGIN;
CREATE ROLE sys_monitor LOGIN IN ROLE pg_monitor;

------------------------------------------------------------------------------
-- Functions and aggregates.
------------------------------------------------------------------------------

--@ psql
\echo '-- \\dfS with patterns'
\dfS+ pg_catalog.array*
\dfS pg_catalog.*json*
\dfS pg_catalog.lower
\dfS pg_catalog.substr* text
\dfS pg_catalog.date_part text date
\dfS pg_catalog.date_part text timestamp*
\dfS+ pg_catalog.pg_*size
\dfS+ pg_catalog.(sum|avg|count)
\dfS+ information_schema.*
\dfS pg_catalog.nothing_like_this
\echo '-- \\dfS by kind'
\dfwS
\dfwS+ pg_catalog.*rank*
\dfpS
\dftS
\dfnS+ pg_catalog.ts_debug
\dfanS pg_catalog.json*
\dfxS+ pg_catalog.lpad
\echo '-- \\daS'
\daS
\daS pg_catalog.*_agg
\daxS pg_catalog.percentile*
--@ end psql

--@ psql
\echo '-- \\sf of built-in functions written in SQL'
\sf pg_catalog.lpad(text, integer)
\sf+ pg_catalog.obj_description(oid, name)
\sf pg_catalog.col_description
\sf pg_catalog.age(timestamp with time zone)
\sf pg_catalog."overlaps"(time without time zone, interval, time without time zone, interval)
\sf+ pg_catalog.ts_debug(regconfig, text)
\sf pg_catalog.quote_literal(anyelement)
\sf pg_catalog.textanycat
\sf pg_catalog.pg_relation_size(regclass)
\sf+ information_schema._pg_expandarray
\sf information_schema._pg_char_max_length
\echo '-- and of functions in other languages'
\sf pg_catalog.lower(text)
\sf+ pg_catalog.now
--@ end psql

------------------------------------------------------------------------------
-- Operators, types, domains, casts, conversions.
------------------------------------------------------------------------------

--@ psql
\echo '-- \\doS'
\doS
--@ end psql

--@ psql
\echo '-- \\doS with patterns'
\doS+ pg_catalog.+
\doS pg_catalog.= integer
\doS pg_catalog.= integer bigint
\doS pg_catalog.- - integer
\doS *.@>
\doS+ ~~*
\doxS pg_catalog.||
\doS nothing
--@ end psql

--@ psql
\echo '-- \\dTS+'
\dTS+
\echo '-- \\dTS with patterns'
\dTS pg_catalog.int*
\dTS+ pg_catalog.*range
\dTS "char"
\dTS+ int4[]
\dTS pg_catalog.text[]
\dTS character varying
\dTS+ information_schema.*
\dTxS+ pg_catalog.bool
\dTS nothing
\echo '-- \\dDS'
\dDS
\dDS+ information_schema.*
\dDxS information_schema.sql_identifier
--@ end psql

--@ psql
\echo '-- \\dC'
\dC
\dC+ integer
\dC "char"
\dC+ text
\dCx+ jsonb
\dC nothing
--@ end psql

--@ psql
\echo '-- \\dcS'
\dcS
\dcS+ *utf8_to*
\dcxS+ pg_catalog.windows_1252_to_utf8
--@ end psql

------------------------------------------------------------------------------
-- Access methods, operator classes and families.
------------------------------------------------------------------------------

--@ psql
\echo '-- \\dA'
\dA
\dA+
\dAx+ gin
\echo '-- \\dAc'
\dAc
\dAc+ btree
\dAc gin
\dAc spgist text
\dAc brin *int*
\dAcx+ hash int4
\echo '-- \\dAf'
\dAf
\dAf+ btree
\dAf hash int*
\dAfx+ brin date
--@ end psql

--@ psql
\echo '-- \\dAo'
\dAo btree integer_ops
\dAo+ btree integer_ops
\dAo gin array_ops
\dAo+ spgist quad_point_ops
\dAo brin *minmax_multi*
\dAo hash text*
\dAox+ btree bool_ops
\dAo * jsonb*
\echo '-- \\dAp'
\dAp btree integer_ops
\dAp+ btree integer_ops
\dAp gin jsonb*
\dAp spgist text_ops
\dAp+ brin *inclusion*
\dApx+ hash float_ops
\dAp * nothing
--@ end psql

------------------------------------------------------------------------------
-- Text search, collations, languages, extensions.
------------------------------------------------------------------------------

--@ psql
\echo '-- \\dF'
\dF
\dF+
\dF+ english
\dFx+ pg_catalog.simple
\echo '-- \\dFd'
\dFd
\dFd+
\dFd *_stem
\dFdx+ english_stem
\echo '-- \\dFp'
\dFp
\dFp+
\dFpx+ pg_catalog.default
\echo '-- \\dFt'
\dFt
\dFt+
\dFtx+ snowball
--@ end psql

--@ psql
\echo '-- \\dO: none outside the system'
\dO
\echo '-- \\dOS with patterns'
\dOS "C"
\dOS+ pg_catalog.pg_*
\dOS+ pg_catalog.ucs_basic
\dOS+ pg_catalog.unicode
\dOS pg_catalog."POSIX"
\dOS pg_catalog.default
\dOS de*-x-icu
\dOxS+ pg_catalog."en-US-x-icu"
\dOS nothing
--@ end psql

--@ psql
\echo '-- \\dL'
\dL
\dL+
\dLS
\dLS+
\dLxS+ internal
\dLS c
\echo '-- \\dx'
\dx
\dx+ plpgsql
\dxx
--@ end psql

------------------------------------------------------------------------------
-- Schemas, roles, settings, databases, tablespaces.
------------------------------------------------------------------------------

--@ psql
\echo '-- \\dn'
\dn
\dn+
\dnS
\dnS+
\dnS pg_*
\dnxS+ information_schema
\echo '-- \\du, \\dg, \\drg'
\du
\duS
\duS+
\dgS
\dgS+ pg_*
\dgxS pg_monitor
\drg
\drgS
\drgS pg_*
\drgS sys_*
\echo '-- \\drds: none yet'
\drds
--@ end psql

--@ psql
\echo '-- \\dconfig with patterns'
\dconfig *work_mem*
\dconfig+ *work_mem*
\dconfig enable_*
\dconfig+ *wal*
\dconfig+ log_*
\dconfig+ *cost*
\dconfig+ autovacuum*
\dconfig *timeout*
\dconfig default_*
\dconfig+ shared_*
\dconfig+ *checksum*
\dconfigx+ client_encoding
\dconfig (datestyle|timezone)
\dconfig DATESTYLE
\dconfig "DateStyle"
--@ end psql

--@ psql
\echo '-- \\l and \\db without +'
\l
\lx template0
\db
\dbx pg_global
\echo '-- \\dl: none'
\dl
\dl+
\echo '-- \\dy, \\dRp, \\dRs, \\dX, \\dew, \\des, \\deu, \\det, \\dE: none'
\dy
\dy+
\dRp
\dRs
\dRs+
\dX
\dew
\des
\deu
\det
\dES
\ddp
--@ end psql

------------------------------------------------------------------------------
-- The catalogs and system views as relations.
------------------------------------------------------------------------------

--@ psql
\echo '-- \\dtS, \\diS, \\dsS, \\dmS'
\dtS pg_catalog.pg_a*
\dtS+ pg_catalog.pg_class
\dtS information_schema.*
\diS pg_catalog.pg_class*
\diS+ pg_catalog.pg_proc*
\dsS
\dmS
\dtS pg_toast.*
\dS pg_catalog.pg_type
\echo '-- \\dvS'
\dvS pg_catalog.pg_stat*
\dvS+ pg_catalog.pg_r*
\dvS information_schema.*
\dvxS pg_catalog.pg_settings
--@ end psql

--@ psql
\echo '-- \\d of catalogs'
\d pg_catalog.pg_class
\d+ pg_catalog.pg_class
\d+ pg_catalog.pg_proc
\d+ pg_catalog.pg_attribute
\d pg_catalog.pg_authid
\d+ pg_catalog.pg_database
\d pg_catalog.pg_class_oid_index
\d+ pg_catalog.pg_class_relname_nsp_index
\d+ pg_catalog.pg_proc_proname_args_nsp_index
\d pg_toast.pg_toast_1255
\d+ pg_toast.pg_toast_1255_index
\d information_schema.sql_features
--@ end psql

--@ psql
\echo '-- \\d of system views'
\d pg_catalog.pg_settings
\d+ pg_catalog.pg_roles
\d+ pg_catalog.pg_stats
\d+ pg_catalog.pg_stat_activity
\d+ information_schema.tables
\echo '-- \\sv of system views'
\sv pg_catalog.pg_settings
\sv+ pg_catalog.pg_roles
\sv pg_catalog.pg_tables
\sv pg_catalog.pg_stat_user_tables
\sv pg_catalog.pg_publication_tables
\sv information_schema.columns
\sv+ information_schema.routines
--@ end psql

--@ psql
\echo '-- \\dpS, \\zS, \\ddS'
\dpS pg_catalog.pg_a*
\dpS pg_catalog.pg_stat_*
\zS pg_catalog.pg_settings
\zS information_schema.*
\dpxS pg_catalog.pg_authid
\echo '-- \\ddS: no system constraint, class, family, rule or trigger has a comment'
\ddS
--@ end psql

------------------------------------------------------------------------------
-- As roles that see less, and with the queries shown.
------------------------------------------------------------------------------

--@ session reader user=sys_reader
--@ psql
SELECT current_user;
\dconfig+ *file*
\dconfig+ data_directory
\dconfig+ log_*
\dconfig
\dpS pg_catalog.pg_authid
\duS pg_*
\drgS pg_monitor
\dnS+
\dLS+
\l
\db
--@ end psql

--@ session monitor user=sys_monitor
--@ psql
SELECT current_user;
\dconfig+ *file*
\dconfig data_directory
\drgS sys_*
--@ end psql
--@ session main

--@ psql --echo-hidden
\dTS+ pg_catalog.int4
\doS pg_catalog.+ integer integer
\dAc btree int4
\dAo btree integer_ops
\dAp btree integer_ops
\dconfig+ work_mem
\dFp+ pg_catalog.default
\dL+
\dfS+ pg_catalog.lpad
\sf pg_catalog.lpad(text, integer)
\sv pg_catalog.pg_roles
--@ end psql

--@ psql --tuples-only --no-align
\echo '-- unaligned, tuples only'
\dTS pg_catalog.int*
\doS pg_catalog.* integer integer
\dC bigint
--@ end psql

--@ psql --csv
\dAf btree int*
\dfS pg_catalog.lpad
--@ end psql

-- Failures: a function name that is not unique, a relation that is not a
-- view, things that do not exist.
--@ psql
\set ON_ERROR_STOP off
\sf pg_catalog.lpad
\sf pg_catalog.sum(integer)
\dRp+
\dPS
\sf pg_catalog.no_such_function
\sf pg_catalog.lower(nothing)
\sv pg_catalog.pg_class
\sv pg_catalog.no_such_view
\d pg_catalog.no_such_relation
\dT+ nothing.at.all.here
\dt nosuchdb.pg_catalog.pg_class
\dt postgres.pg_catalog.pg_class
--@ end psql

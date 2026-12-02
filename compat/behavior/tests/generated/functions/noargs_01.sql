-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Functions by the category of the first argument, noargs (1 of 1): 58 statements.
-- From current_database() to version().
--@ errors unchecked

-- current_database()
SELECT pg_catalog.current_database();
-- current_query()
SELECT pg_catalog.current_query();
-- current_schema()
SELECT pg_catalog."current_schema"();
-- current_user()
SELECT pg_catalog."current_user"();
-- datemultirange()
SELECT pg_catalog.datemultirange();
-- get_current_ts_config()
SELECT pg_catalog.get_current_ts_config();
-- getdatabaseencoding()
SELECT pg_catalog.getdatabaseencoding();
-- getpgusername()
SELECT pg_catalog.getpgusername();
-- icu_unicode_version()
SELECT pg_catalog.icu_unicode_version();
-- int4multirange()
SELECT pg_catalog.int4multirange();
-- int8multirange()
SELECT pg_catalog.int8multirange();
-- json_build_array()
SELECT pg_catalog.json_build_array();
-- json_build_object()
SELECT pg_catalog.json_build_object();
-- jsonb_build_array()
SELECT pg_catalog.jsonb_build_array();
-- jsonb_build_object()
SELECT pg_catalog.jsonb_build_object();
-- lastval()
SELECT pg_catalog.lastval();
-- nummultirange()
SELECT pg_catalog.nummultirange();
-- pg_client_encoding()
SELECT pg_catalog.pg_client_encoding();
-- pg_current_snapshot()
SELECT pg_catalog.pg_current_snapshot();
-- pg_current_xact_id()
SELECT pg_catalog.pg_current_xact_id();
-- pg_current_xact_id_if_assigned()
SELECT pg_catalog.pg_current_xact_id_if_assigned();
-- pg_event_trigger_ddl_commands()
SELECT pg_catalog.pg_event_trigger_ddl_commands() LIMIT 100;
-- pg_event_trigger_dropped_objects()
SELECT pg_catalog.pg_event_trigger_dropped_objects() LIMIT 100;
-- pg_event_trigger_table_rewrite_oid()
SELECT pg_catalog.pg_event_trigger_table_rewrite_oid();
-- pg_event_trigger_table_rewrite_reason()
SELECT pg_catalog.pg_event_trigger_table_rewrite_reason();
-- pg_export_snapshot()
SELECT pg_catalog.pg_export_snapshot();
-- pg_get_catalog_foreign_keys()
SELECT pg_catalog.pg_get_catalog_foreign_keys() LIMIT 100;
-- pg_get_keywords()
SELECT pg_catalog.pg_get_keywords() LIMIT 100;
-- pg_get_loaded_modules()
SELECT pg_catalog.pg_get_loaded_modules() LIMIT 100;
-- pg_get_multixact_stats()
SELECT pg_catalog.pg_get_multixact_stats();
-- pg_get_wait_events()
SELECT pg_catalog.pg_get_wait_events() LIMIT 100;
-- pg_get_wal_resource_managers()
SELECT pg_catalog.pg_get_wal_resource_managers() LIMIT 100;
-- pg_hba_file_rules()
SELECT pg_catalog.pg_hba_file_rules() LIMIT 100;
-- pg_ident_file_mappings()
SELECT pg_catalog.pg_ident_file_mappings() LIMIT 100;
-- pg_is_in_recovery()
SELECT pg_catalog.pg_is_in_recovery();
-- pg_jit_available()
SELECT pg_catalog.pg_jit_available();
-- pg_last_committed_xact()
SELECT pg_catalog.pg_last_committed_xact();
-- pg_listening_channels()
SELECT pg_catalog.pg_listening_channels() LIMIT 100;
-- pg_my_temp_schema()
SELECT pg_catalog.pg_my_temp_schema();
-- pg_notification_queue_usage()
SELECT pg_catalog.pg_notification_queue_usage();
-- pg_numa_available()
SELECT pg_catalog.pg_numa_available();
-- pg_prepared_statement()
SELECT pg_catalog.pg_prepared_statement() LIMIT 100;
-- pg_prepared_xact()
SELECT pg_catalog.pg_prepared_xact() LIMIT 100;
-- pg_show_all_file_settings()
SELECT pg_catalog.pg_show_all_file_settings() LIMIT 100;
-- pg_timezone_abbrevs_abbrevs()
SELECT pg_catalog.pg_timezone_abbrevs_abbrevs() LIMIT 100;
-- pg_timezone_abbrevs_zone()
SELECT pg_catalog.pg_timezone_abbrevs_zone() LIMIT 100;
-- pg_timezone_names()
SELECT pg_catalog.pg_timezone_names() LIMIT 100;
-- pg_trigger_depth()
SELECT pg_catalog.pg_trigger_depth();
-- pi()
SELECT pg_catalog.pi();
-- session_user()
SELECT pg_catalog."session_user"();
-- system_user()
SELECT pg_catalog."system_user"();
-- tsmultirange()
SELECT pg_catalog.tsmultirange();
-- tstzmultirange()
SELECT pg_catalog.tstzmultirange();
-- txid_current()
SELECT pg_catalog.txid_current();
-- txid_current_if_assigned()
SELECT pg_catalog.txid_current_if_assigned();
-- txid_current_snapshot()
SELECT pg_catalog.txid_current_snapshot();
-- unicode_version()
SELECT pg_catalog.unicode_version();
-- version()
SELECT pg_catalog.version();

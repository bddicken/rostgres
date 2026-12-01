-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Functions by the category of the first argument, internal (1 of 1): 285 statements.
-- From acldefault(char, oid) to text(char).
--@ errors unchecked

-- acldefault(char, oid)
SELECT pg_catalog.acldefault(NULL::"char", NULL::oid);
SELECT pg_catalog.acldefault(NULL::"char", '0'::oid);
SELECT pg_catalog.acldefault(NULL::"char", '1259'::oid);
SELECT pg_catalog.acldefault(NULL::"char", '4294967295'::oid);
SELECT pg_catalog.acldefault('a'::"char", NULL::oid);
SELECT pg_catalog.acldefault(''::"char", NULL::oid);
SELECT pg_catalog.acldefault('\101'::"char", NULL::oid);
SELECT pg_catalog.acldefault('é'::"char", NULL::oid);
-- bpchar(char)
SELECT pg_catalog.bpchar(NULL::"char");
SELECT pg_catalog.bpchar('a'::"char");
SELECT pg_catalog.bpchar(''::"char");
SELECT pg_catalog.bpchar('Z'::"char");
SELECT pg_catalog.bpchar('\101'::"char");
SELECT pg_catalog.bpchar('é'::"char");
SELECT pg_catalog.bpchar('ab'::"char");
-- brin_bloom_summary_out(pg_brin_bloom_summary)
SELECT pg_catalog.brin_bloom_summary_out(NULL::pg_brin_bloom_summary);
-- brin_bloom_summary_send(pg_brin_bloom_summary)
SELECT pg_catalog.brin_bloom_summary_send(NULL::pg_brin_bloom_summary);
-- brin_minmax_multi_summary_out(pg_brin_minmax_multi_summary)
SELECT pg_catalog.brin_minmax_multi_summary_out(NULL::pg_brin_minmax_multi_summary);
-- brin_minmax_multi_summary_send(pg_brin_minmax_multi_summary)
SELECT pg_catalog.brin_minmax_multi_summary_send(NULL::pg_brin_minmax_multi_summary);
-- btcharcmp(char, char)
SELECT pg_catalog.btcharcmp(NULL::"char", NULL::"char");
SELECT pg_catalog.btcharcmp(NULL::"char", 'a'::"char");
SELECT pg_catalog.btcharcmp(NULL::"char", ''::"char");
SELECT pg_catalog.btcharcmp(NULL::"char", '\101'::"char");
SELECT pg_catalog.btcharcmp(NULL::"char", 'é'::"char");
SELECT pg_catalog.btcharcmp('a'::"char", NULL::"char");
SELECT pg_catalog.btcharcmp('a'::"char", 'a'::"char");
SELECT pg_catalog.btcharcmp('a'::"char", ''::"char");
SELECT pg_catalog.btcharcmp('a'::"char", '\101'::"char");
SELECT pg_catalog.btcharcmp('a'::"char", 'é'::"char");
SELECT pg_catalog.btcharcmp(''::"char", NULL::"char");
SELECT pg_catalog.btcharcmp(''::"char", 'a'::"char");
SELECT pg_catalog.btcharcmp(''::"char", ''::"char");
SELECT pg_catalog.btcharcmp(''::"char", '\101'::"char");
SELECT pg_catalog.btcharcmp(''::"char", 'é'::"char");
SELECT pg_catalog.btcharcmp('\101'::"char", NULL::"char");
SELECT pg_catalog.btcharcmp('\101'::"char", 'a'::"char");
SELECT pg_catalog.btcharcmp('\101'::"char", ''::"char");
SELECT pg_catalog.btcharcmp('\101'::"char", '\101'::"char");
SELECT pg_catalog.btcharcmp('\101'::"char", 'é'::"char");
SELECT pg_catalog.btcharcmp('é'::"char", NULL::"char");
SELECT pg_catalog.btcharcmp('é'::"char", 'a'::"char");
SELECT pg_catalog.btcharcmp('é'::"char", ''::"char");
SELECT pg_catalog.btcharcmp('é'::"char", '\101'::"char");
SELECT pg_catalog.btcharcmp('é'::"char", 'é'::"char");
-- chareq(char, char)
SELECT pg_catalog.chareq(NULL::"char", NULL::"char");
SELECT pg_catalog.chareq(NULL::"char", 'a'::"char");
SELECT pg_catalog.chareq(NULL::"char", ''::"char");
SELECT pg_catalog.chareq(NULL::"char", '\101'::"char");
SELECT pg_catalog.chareq(NULL::"char", 'é'::"char");
SELECT pg_catalog.chareq('a'::"char", NULL::"char");
SELECT pg_catalog.chareq('a'::"char", 'a'::"char");
SELECT pg_catalog.chareq('a'::"char", ''::"char");
SELECT pg_catalog.chareq('a'::"char", '\101'::"char");
SELECT pg_catalog.chareq('a'::"char", 'é'::"char");
SELECT pg_catalog.chareq(''::"char", NULL::"char");
SELECT pg_catalog.chareq(''::"char", 'a'::"char");
SELECT pg_catalog.chareq(''::"char", ''::"char");
SELECT pg_catalog.chareq(''::"char", '\101'::"char");
SELECT pg_catalog.chareq(''::"char", 'é'::"char");
SELECT pg_catalog.chareq('\101'::"char", NULL::"char");
SELECT pg_catalog.chareq('\101'::"char", 'a'::"char");
SELECT pg_catalog.chareq('\101'::"char", ''::"char");
SELECT pg_catalog.chareq('\101'::"char", '\101'::"char");
SELECT pg_catalog.chareq('\101'::"char", 'é'::"char");
SELECT pg_catalog.chareq('é'::"char", NULL::"char");
SELECT pg_catalog.chareq('é'::"char", 'a'::"char");
SELECT pg_catalog.chareq('é'::"char", ''::"char");
SELECT pg_catalog.chareq('é'::"char", '\101'::"char");
SELECT pg_catalog.chareq('é'::"char", 'é'::"char");
-- charge(char, char)
SELECT pg_catalog.charge(NULL::"char", NULL::"char");
SELECT pg_catalog.charge(NULL::"char", 'a'::"char");
SELECT pg_catalog.charge(NULL::"char", ''::"char");
SELECT pg_catalog.charge(NULL::"char", '\101'::"char");
SELECT pg_catalog.charge(NULL::"char", 'é'::"char");
SELECT pg_catalog.charge('a'::"char", NULL::"char");
SELECT pg_catalog.charge('a'::"char", 'a'::"char");
SELECT pg_catalog.charge('a'::"char", ''::"char");
SELECT pg_catalog.charge('a'::"char", '\101'::"char");
SELECT pg_catalog.charge('a'::"char", 'é'::"char");
SELECT pg_catalog.charge(''::"char", NULL::"char");
SELECT pg_catalog.charge(''::"char", 'a'::"char");
SELECT pg_catalog.charge(''::"char", ''::"char");
SELECT pg_catalog.charge(''::"char", '\101'::"char");
SELECT pg_catalog.charge(''::"char", 'é'::"char");
SELECT pg_catalog.charge('\101'::"char", NULL::"char");
SELECT pg_catalog.charge('\101'::"char", 'a'::"char");
SELECT pg_catalog.charge('\101'::"char", ''::"char");
SELECT pg_catalog.charge('\101'::"char", '\101'::"char");
SELECT pg_catalog.charge('\101'::"char", 'é'::"char");
SELECT pg_catalog.charge('é'::"char", NULL::"char");
SELECT pg_catalog.charge('é'::"char", 'a'::"char");
SELECT pg_catalog.charge('é'::"char", ''::"char");
SELECT pg_catalog.charge('é'::"char", '\101'::"char");
SELECT pg_catalog.charge('é'::"char", 'é'::"char");
-- chargt(char, char)
SELECT pg_catalog.chargt(NULL::"char", NULL::"char");
SELECT pg_catalog.chargt(NULL::"char", 'a'::"char");
SELECT pg_catalog.chargt(NULL::"char", ''::"char");
SELECT pg_catalog.chargt(NULL::"char", '\101'::"char");
SELECT pg_catalog.chargt(NULL::"char", 'é'::"char");
SELECT pg_catalog.chargt('a'::"char", NULL::"char");
SELECT pg_catalog.chargt('a'::"char", 'a'::"char");
SELECT pg_catalog.chargt('a'::"char", ''::"char");
SELECT pg_catalog.chargt('a'::"char", '\101'::"char");
SELECT pg_catalog.chargt('a'::"char", 'é'::"char");
SELECT pg_catalog.chargt(''::"char", NULL::"char");
SELECT pg_catalog.chargt(''::"char", 'a'::"char");
SELECT pg_catalog.chargt(''::"char", ''::"char");
SELECT pg_catalog.chargt(''::"char", '\101'::"char");
SELECT pg_catalog.chargt(''::"char", 'é'::"char");
SELECT pg_catalog.chargt('\101'::"char", NULL::"char");
SELECT pg_catalog.chargt('\101'::"char", 'a'::"char");
SELECT pg_catalog.chargt('\101'::"char", ''::"char");
SELECT pg_catalog.chargt('\101'::"char", '\101'::"char");
SELECT pg_catalog.chargt('\101'::"char", 'é'::"char");
SELECT pg_catalog.chargt('é'::"char", NULL::"char");
SELECT pg_catalog.chargt('é'::"char", 'a'::"char");
SELECT pg_catalog.chargt('é'::"char", ''::"char");
SELECT pg_catalog.chargt('é'::"char", '\101'::"char");
SELECT pg_catalog.chargt('é'::"char", 'é'::"char");
-- charle(char, char)
SELECT pg_catalog.charle(NULL::"char", NULL::"char");
SELECT pg_catalog.charle(NULL::"char", 'a'::"char");
SELECT pg_catalog.charle(NULL::"char", ''::"char");
SELECT pg_catalog.charle(NULL::"char", '\101'::"char");
SELECT pg_catalog.charle(NULL::"char", 'é'::"char");
SELECT pg_catalog.charle('a'::"char", NULL::"char");
SELECT pg_catalog.charle('a'::"char", 'a'::"char");
SELECT pg_catalog.charle('a'::"char", ''::"char");
SELECT pg_catalog.charle('a'::"char", '\101'::"char");
SELECT pg_catalog.charle('a'::"char", 'é'::"char");
SELECT pg_catalog.charle(''::"char", NULL::"char");
SELECT pg_catalog.charle(''::"char", 'a'::"char");
SELECT pg_catalog.charle(''::"char", ''::"char");
SELECT pg_catalog.charle(''::"char", '\101'::"char");
SELECT pg_catalog.charle(''::"char", 'é'::"char");
SELECT pg_catalog.charle('\101'::"char", NULL::"char");
SELECT pg_catalog.charle('\101'::"char", 'a'::"char");
SELECT pg_catalog.charle('\101'::"char", ''::"char");
SELECT pg_catalog.charle('\101'::"char", '\101'::"char");
SELECT pg_catalog.charle('\101'::"char", 'é'::"char");
SELECT pg_catalog.charle('é'::"char", NULL::"char");
SELECT pg_catalog.charle('é'::"char", 'a'::"char");
SELECT pg_catalog.charle('é'::"char", ''::"char");
SELECT pg_catalog.charle('é'::"char", '\101'::"char");
SELECT pg_catalog.charle('é'::"char", 'é'::"char");
-- charlt(char, char)
SELECT pg_catalog.charlt(NULL::"char", NULL::"char");
SELECT pg_catalog.charlt(NULL::"char", 'a'::"char");
SELECT pg_catalog.charlt(NULL::"char", ''::"char");
SELECT pg_catalog.charlt(NULL::"char", '\101'::"char");
SELECT pg_catalog.charlt(NULL::"char", 'é'::"char");
SELECT pg_catalog.charlt('a'::"char", NULL::"char");
SELECT pg_catalog.charlt('a'::"char", 'a'::"char");
SELECT pg_catalog.charlt('a'::"char", ''::"char");
SELECT pg_catalog.charlt('a'::"char", '\101'::"char");
SELECT pg_catalog.charlt('a'::"char", 'é'::"char");
SELECT pg_catalog.charlt(''::"char", NULL::"char");
SELECT pg_catalog.charlt(''::"char", 'a'::"char");
SELECT pg_catalog.charlt(''::"char", ''::"char");
SELECT pg_catalog.charlt(''::"char", '\101'::"char");
SELECT pg_catalog.charlt(''::"char", 'é'::"char");
SELECT pg_catalog.charlt('\101'::"char", NULL::"char");
SELECT pg_catalog.charlt('\101'::"char", 'a'::"char");
SELECT pg_catalog.charlt('\101'::"char", ''::"char");
SELECT pg_catalog.charlt('\101'::"char", '\101'::"char");
SELECT pg_catalog.charlt('\101'::"char", 'é'::"char");
SELECT pg_catalog.charlt('é'::"char", NULL::"char");
SELECT pg_catalog.charlt('é'::"char", 'a'::"char");
SELECT pg_catalog.charlt('é'::"char", ''::"char");
SELECT pg_catalog.charlt('é'::"char", '\101'::"char");
SELECT pg_catalog.charlt('é'::"char", 'é'::"char");
-- charne(char, char)
SELECT pg_catalog.charne(NULL::"char", NULL::"char");
SELECT pg_catalog.charne(NULL::"char", 'a'::"char");
SELECT pg_catalog.charne(NULL::"char", ''::"char");
SELECT pg_catalog.charne(NULL::"char", '\101'::"char");
SELECT pg_catalog.charne(NULL::"char", 'é'::"char");
SELECT pg_catalog.charne('a'::"char", NULL::"char");
SELECT pg_catalog.charne('a'::"char", 'a'::"char");
SELECT pg_catalog.charne('a'::"char", ''::"char");
SELECT pg_catalog.charne('a'::"char", '\101'::"char");
SELECT pg_catalog.charne('a'::"char", 'é'::"char");
SELECT pg_catalog.charne(''::"char", NULL::"char");
SELECT pg_catalog.charne(''::"char", 'a'::"char");
SELECT pg_catalog.charne(''::"char", ''::"char");
SELECT pg_catalog.charne(''::"char", '\101'::"char");
SELECT pg_catalog.charne(''::"char", 'é'::"char");
SELECT pg_catalog.charne('\101'::"char", NULL::"char");
SELECT pg_catalog.charne('\101'::"char", 'a'::"char");
SELECT pg_catalog.charne('\101'::"char", ''::"char");
SELECT pg_catalog.charne('\101'::"char", '\101'::"char");
SELECT pg_catalog.charne('\101'::"char", 'é'::"char");
SELECT pg_catalog.charne('é'::"char", NULL::"char");
SELECT pg_catalog.charne('é'::"char", 'a'::"char");
SELECT pg_catalog.charne('é'::"char", ''::"char");
SELECT pg_catalog.charne('é'::"char", '\101'::"char");
SELECT pg_catalog.charne('é'::"char", 'é'::"char");
-- charout(char)
SELECT pg_catalog.charout(NULL::"char");
SELECT pg_catalog.charout('a'::"char");
SELECT pg_catalog.charout(''::"char");
SELECT pg_catalog.charout('Z'::"char");
SELECT pg_catalog.charout('\101'::"char");
SELECT pg_catalog.charout('é'::"char");
SELECT pg_catalog.charout('ab'::"char");
-- charsend(char)
SELECT pg_catalog.charsend(NULL::"char");
SELECT pg_catalog.charsend('a'::"char");
SELECT pg_catalog.charsend(''::"char");
SELECT pg_catalog.charsend('Z'::"char");
SELECT pg_catalog.charsend('\101'::"char");
SELECT pg_catalog.charsend('é'::"char");
SELECT pg_catalog.charsend('ab'::"char");
-- hashchar(char)
SELECT pg_catalog.hashchar(NULL::"char");
SELECT pg_catalog.hashchar('a'::"char");
SELECT pg_catalog.hashchar(''::"char");
SELECT pg_catalog.hashchar('Z'::"char");
SELECT pg_catalog.hashchar('\101'::"char");
SELECT pg_catalog.hashchar('é'::"char");
SELECT pg_catalog.hashchar('ab'::"char");
-- hashcharextended(char, int8)
SELECT pg_catalog.hashcharextended(NULL::"char", NULL::int8);
SELECT pg_catalog.hashcharextended(NULL::"char", '0'::int8);
SELECT pg_catalog.hashcharextended(NULL::"char", '1'::int8);
SELECT pg_catalog.hashcharextended(NULL::"char", '-1'::int8);
SELECT pg_catalog.hashcharextended(NULL::"char", '9223372036854775807'::int8);
SELECT pg_catalog.hashcharextended(NULL::"char", '-9223372036854775808'::int8);
SELECT pg_catalog.hashcharextended('a'::"char", NULL::int8);
SELECT pg_catalog.hashcharextended('a'::"char", '0'::int8);
SELECT pg_catalog.hashcharextended('a'::"char", '1'::int8);
SELECT pg_catalog.hashcharextended('a'::"char", '-1'::int8);
SELECT pg_catalog.hashcharextended('a'::"char", '9223372036854775807'::int8);
SELECT pg_catalog.hashcharextended('a'::"char", '-9223372036854775808'::int8);
SELECT pg_catalog.hashcharextended(''::"char", NULL::int8);
SELECT pg_catalog.hashcharextended(''::"char", '0'::int8);
SELECT pg_catalog.hashcharextended(''::"char", '1'::int8);
SELECT pg_catalog.hashcharextended(''::"char", '-1'::int8);
SELECT pg_catalog.hashcharextended(''::"char", '9223372036854775807'::int8);
SELECT pg_catalog.hashcharextended(''::"char", '-9223372036854775808'::int8);
SELECT pg_catalog.hashcharextended('\101'::"char", NULL::int8);
SELECT pg_catalog.hashcharextended('\101'::"char", '0'::int8);
SELECT pg_catalog.hashcharextended('\101'::"char", '1'::int8);
SELECT pg_catalog.hashcharextended('\101'::"char", '-1'::int8);
SELECT pg_catalog.hashcharextended('\101'::"char", '9223372036854775807'::int8);
SELECT pg_catalog.hashcharextended('\101'::"char", '-9223372036854775808'::int8);
SELECT pg_catalog.hashcharextended('é'::"char", NULL::int8);
SELECT pg_catalog.hashcharextended('é'::"char", '0'::int8);
SELECT pg_catalog.hashcharextended('é'::"char", '1'::int8);
SELECT pg_catalog.hashcharextended('é'::"char", '-1'::int8);
SELECT pg_catalog.hashcharextended('é'::"char", '9223372036854775807'::int8);
SELECT pg_catalog.hashcharextended('é'::"char", '-9223372036854775808'::int8);
-- int4(char)
SELECT pg_catalog.int4(NULL::"char");
SELECT pg_catalog.int4('a'::"char");
SELECT pg_catalog.int4(''::"char");
SELECT pg_catalog.int4('Z'::"char");
SELECT pg_catalog.int4('\101'::"char");
SELECT pg_catalog.int4('é'::"char");
SELECT pg_catalog.int4('ab'::"char");
-- pg_dependencies_out(pg_dependencies)
SELECT pg_catalog.pg_dependencies_out(NULL::pg_dependencies);
SELECT pg_catalog.pg_dependencies_out('[{"attributes": [1], "dependency": 2, "degree": 0.5}]'::pg_dependencies);
-- pg_dependencies_send(pg_dependencies)
SELECT pg_catalog.pg_dependencies_send(NULL::pg_dependencies);
SELECT pg_catalog.pg_dependencies_send('[{"attributes": [1], "dependency": 2, "degree": 0.5}]'::pg_dependencies);
-- pg_get_expr(pg_node_tree, oid)
SELECT pg_catalog.pg_get_expr(NULL::pg_node_tree, NULL::oid);
SELECT pg_catalog.pg_get_expr(NULL::pg_node_tree, '0'::oid);
SELECT pg_catalog.pg_get_expr(NULL::pg_node_tree, '1259'::oid);
SELECT pg_catalog.pg_get_expr(NULL::pg_node_tree, '4294967295'::oid);
-- pg_get_expr(pg_node_tree, oid, bool)
SELECT pg_catalog.pg_get_expr(NULL::pg_node_tree, '1259'::oid, 't'::bool);
SELECT pg_catalog.pg_get_expr(NULL::pg_node_tree, NULL::oid, 't'::bool);
SELECT pg_catalog.pg_get_expr(NULL::pg_node_tree, '0'::oid, 't'::bool);
SELECT pg_catalog.pg_get_expr(NULL::pg_node_tree, '1'::oid, 't'::bool);
SELECT pg_catalog.pg_get_expr(NULL::pg_node_tree, '4294967295'::oid, 't'::bool);
SELECT pg_catalog.pg_get_expr(NULL::pg_node_tree, '4294967294'::oid, 't'::bool);
SELECT pg_catalog.pg_get_expr(NULL::pg_node_tree, '1259'::oid, NULL::bool);
SELECT pg_catalog.pg_get_expr(NULL::pg_node_tree, '1259'::oid, 'f'::bool);
SELECT pg_catalog.pg_get_expr(NULL::pg_node_tree, NULL::oid, NULL::bool);
-- pg_mcv_list_items(pg_mcv_list)
SELECT pg_catalog.pg_mcv_list_items(NULL::pg_mcv_list) LIMIT 100;
-- pg_mcv_list_out(pg_mcv_list)
SELECT pg_catalog.pg_mcv_list_out(NULL::pg_mcv_list);
-- pg_mcv_list_send(pg_mcv_list)
SELECT pg_catalog.pg_mcv_list_send(NULL::pg_mcv_list);
-- pg_ndistinct_out(pg_ndistinct)
SELECT pg_catalog.pg_ndistinct_out(NULL::pg_ndistinct);
SELECT pg_catalog.pg_ndistinct_out('[{"attributes": [1, 2], "ndistinct": 4}]'::pg_ndistinct);
-- pg_ndistinct_send(pg_ndistinct)
SELECT pg_catalog.pg_ndistinct_send(NULL::pg_ndistinct);
SELECT pg_catalog.pg_ndistinct_send('[{"attributes": [1, 2], "ndistinct": 4}]'::pg_ndistinct);
-- pg_node_tree_out(pg_node_tree)
SELECT pg_catalog.pg_node_tree_out(NULL::pg_node_tree);
-- pg_node_tree_send(pg_node_tree)
SELECT pg_catalog.pg_node_tree_send(NULL::pg_node_tree);
-- text(char)
SELECT pg_catalog.text(NULL::"char");
SELECT pg_catalog.text('a'::"char");
SELECT pg_catalog.text(''::"char");
SELECT pg_catalog.text('Z'::"char");
SELECT pg_catalog.text('\101'::"char");
SELECT pg_catalog.text('é'::"char");
SELECT pg_catalog.text('ab'::"char");

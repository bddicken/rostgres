-- The state probe.
--
-- The runner executes this file in a connection of its own when a test is
-- over, after every session of the test has gone, and wherever a test says
-- "--@ snapshot".  Its answers are compared between the two servers like
-- the answers to any other statement.  It asks for what the test's own
-- queries may not have looked at: the state the test left behind.
--
-- Results are reported as notices, one line per relation, so that a
-- difference names the relation.  Sums of row hashes keep the output small;
-- to see which row differs, query the relation in the test itself.

-- Every table, materialized view and TOAST table the test created: its size
-- on disk, and a hash over each row's position (ctid), inserting transaction
-- (xmin) and contents.  Every index: its size on disk, except GiST indexes:
-- GiST breaks ties between equally good pages with a random number, so the
-- same statements build an index of a different size each time.
DO $probe$
DECLARE
    root text := regexp_replace(current_setting('data_directory'), '/data$', '');
    -- Spelled in two parts: the runner replaces the whole word, in this
    -- file too, by the directory, and the mask would then be no mask.
    mask text := '@RUN' || '@';
    r record;
    n bigint;
    h numeric;
BEGIN
    FOR r IN
        SELECT c.oid, c.relkind, format('%I.%I', n.nspname, c.relname) AS name,
               c.relam = (SELECT oid FROM pg_am WHERE amname = 'gist') AS gist
        FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE c.oid >= 16384 AND c.relkind IN ('r', 'm', 't', 'i')
          AND c.relpersistence <> 't'
        ORDER BY c.oid
    LOOP
        IF r.relkind = 'i' AND r.gist THEN
            RAISE NOTICE 'index % (gist)', r.name;
        ELSIF r.relkind = 'i' THEN
            RAISE NOTICE 'index % bytes %', r.name, pg_relation_size(r.oid);
        ELSE
            EXECUTE format(
                $$SELECT count(*),
                         coalesce(sum(hashtextextended(t.ctid::text || t.xmin::text
                                      || replace(%s, %L, %L), 0)::numeric), 0)
                  FROM ONLY %s t$$,
                CASE WHEN r.relkind = 't'
                     THEN $$t.chunk_id::text || ' ' || t.chunk_seq::text || ' ' || t.chunk_data::text$$
                     ELSE 't::text' END,
                root, mask, r.name)
            INTO n, h;
            RAISE NOTICE 'table % bytes % rows % hash %', r.name, pg_relation_size(r.oid), n, h;
        END IF;
    END LOOP;
END
$probe$;

-- Every system catalog: a hash over the contents of its rows.  Attribute
-- versions (pg_attver in pg_attribute.attoptions) are WAL positions and are
-- left out; see compat/EXEMPTIONS.md.  So are the page and row counts that
-- pg_class keeps for GiST indexes.
DO $probe$
DECLARE
    root text := regexp_replace(current_setting('data_directory'), '/data$', '');
    mask text := '@RUN' || '@';
    r record;
    n bigint;
    h numeric;
BEGIN
    FOR r IN
        SELECT c.relname FROM pg_class c
        WHERE c.relnamespace = 'pg_catalog'::regnamespace AND c.relkind = 'r'
        ORDER BY c.relname
    LOOP
        EXECUTE format(
            $$SELECT count(*),
                     coalesce(sum(hashtextextended(replace(%s, %L, %L), 0)::numeric), 0)
              FROM pg_catalog.%I t$$,
            CASE r.relname
                 WHEN 'pg_attribute'
                 THEN $$regexp_replace(t::text, 'pg_attver=[0-9A-F/]+', 'pg_attver=', 'g')$$
                 WHEN 'pg_class'
                 THEN $$CASE WHEN t.relam = (SELECT oid FROM pg_am WHERE amname = 'gist')
                             THEN json_populate_record(t, '{"relpages": 0, "reltuples": 0, "relallvisible": 0, "relallfrozen": 0}')::text
                             ELSE t::text END$$
                 ELSE 't::text' END,
            root, mask, r.relname)
        INTO n, h;
        RAISE NOTICE 'catalog % rows % hash %', r.relname, n, h;
    END LOOP;
END
$probe$;

-- The relations the test created, in full, with the transaction that last
-- wrote each catalog row.
SELECT c.xmin, (m.r).*
FROM pg_class c,
     LATERAL (SELECT CASE WHEN c.relam = (SELECT oid FROM pg_am WHERE amname = 'gist')
                          THEN json_populate_record(c, '{"relpages": 0, "reltuples": 0, "relallvisible": 0, "relallfrozen": 0}')
                          ELSE c END AS r) m
WHERE c.oid >= 16384
ORDER BY c.oid;

SELECT schemaname, sequencename, last_value FROM pg_sequences ORDER BY 1, 2;

-- The next transaction ID, which says how many the test used up.  Read from
-- a snapshot: asking for a transaction ID would use one, and the probe must
-- leave no trace, because a test may run it in the middle (--@ snapshot).
SELECT pg_snapshot_xmax(pg_current_snapshot());

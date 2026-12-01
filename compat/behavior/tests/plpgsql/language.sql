-- PL/pgSQL, the language, through a small bank.
--
-- Twenty accounts and a ledger.  The functions grow with the story: one
-- that describes an account (every kind of declaration), then the control
-- structures, then transfers and withdrawals that fail on purpose and catch
-- (or do not catch) what they raise, then lookups by STRICT and dynamic SQL,
-- cursors walked in every direction and handed back to SQL, set-returning
-- functions, composite and array variables, polymorphic and variadic
-- signatures, what each volatility can see, recursion, procedures that
-- commit and roll back as they go, and the settings and pragmas that change
-- how a function is compiled.  Each function is called with inputs that
-- take each of its branches, and the tables it changes are read back.

CREATE TABLE accounts (
    id int PRIMARY KEY,
    owner text NOT NULL,
    kind text NOT NULL DEFAULT 'checking',
    balance numeric(10,2) NOT NULL DEFAULT 0
        CONSTRAINT balance_not_negative CHECK (balance >= 0)
);

INSERT INTO accounts (id, owner, kind, balance)
SELECT g, 'owner' || g,
       CASE WHEN g % 3 = 0 THEN 'savings' ELSE 'checking' END,
       (g * 37 % 100) * 10.5
FROM generate_series(1, 20) g;

INSERT INTO accounts VALUES (21, 'owner21', 'savings', 1.25);

CREATE TABLE ledger (
    seq serial PRIMARY KEY,
    account int NOT NULL,
    amount numeric(10,2) NOT NULL,
    note text
);

SELECT kind, count(*), sum(balance), min(balance), max(balance)
FROM accounts GROUP BY kind ORDER BY kind;

------------------------------------------------------------------------------
-- Declarations.
------------------------------------------------------------------------------

-- %TYPE in a parameter is resolved at creation, with a NOTICE.
CREATE FUNCTION describe_account(p_id accounts.id%TYPE) RETURNS text
LANGUAGE plpgsql STABLE AS $$
DECLARE
    acct  accounts%ROWTYPE;
    who   ALIAS FOR p_id;
    fee   CONSTANT numeric := 2.50;
    label text NOT NULL := 'unknown';
    tier  int DEFAULT 0;
    bal   accounts.balance%TYPE;
BEGIN
    SELECT * INTO acct FROM accounts WHERE id = who;
    IF NOT FOUND THEN
        RETURN format('account %s: none', who);
    END IF;
    bal := acct.balance - fee;
    IF bal < 0 THEN
        label := 'overdrawn';
    ELSIF bal < 100 THEN
        label := 'low';
    ELSIF bal < 500 THEN
        label := 'medium';
    ELSE
        label := 'high';
    END IF;
    tier := CASE label WHEN 'high' THEN 3 WHEN 'medium' THEN 2 WHEN 'low' THEN 1 ELSE 0 END;
    RETURN format('account %s (%s, %s): %s after fee, %s, tier %s',
                  acct.id, acct.owner, acct.kind, bal, label, tier);
END
$$;

SELECT i, describe_account(i)
FROM (VALUES (1), (3), (5), (11), (19), (21), (99)) v(i) ORDER BY i;

SELECT proname, pg_get_function_identity_arguments(oid), provolatile, prorettype::regtype
FROM pg_proc WHERE proname = 'describe_account';

-- A constant cannot be assigned, and NOT NULL needs a default: both are
-- found when the function is created.
--@ error 22005
CREATE FUNCTION bad_constant() RETURNS int LANGUAGE plpgsql AS $$
DECLARE
    limit_ CONSTANT int := 10;
BEGIN
    limit_ := 11;
    RETURN limit_;
END
$$;

--@ error 22004
CREATE FUNCTION bad_not_null() RETURNS int LANGUAGE plpgsql AS $$
DECLARE
    x int NOT NULL;
BEGIN
    RETURN x;
END
$$;

CREATE FUNCTION doubled_not_null(v int) RETURNS int LANGUAGE plpgsql AS $$
DECLARE
    x int NOT NULL := 0;
BEGIN
    x := v;
    RETURN x * 2;
END
$$;

SELECT doubled_not_null(21);

--@ error 22004
SELECT doubled_not_null(NULL);

-- Assignment coerces through text, and can fail doing it.
CREATE FUNCTION coerce_into_int(v text) RETURNS int LANGUAGE plpgsql AS $$
DECLARE
    n int;
BEGIN
    n := v;
    RETURN n + 1;
END
$$;

SELECT coerce_into_int('41'), coerce_into_int(' 7 ');

--@ error 22P02
SELECT coerce_into_int('12abc');

------------------------------------------------------------------------------
-- Control structures.
------------------------------------------------------------------------------

CREATE FUNCTION classify(n int) RETURNS text LANGUAGE plpgsql IMMUTABLE AS $$
DECLARE
    parity text;
    size text;
BEGIN
    CASE n % 2
        WHEN 0 THEN parity := 'even';
        WHEN 1, -1 THEN parity := 'odd';
    END CASE;
    CASE
        WHEN n < 0 THEN size := 'negative';
        WHEN n < 10 THEN size := 'small';
        WHEN n < 100 THEN size := 'medium';
        ELSE size := 'large';
    END CASE;
    RETURN parity || ' ' || size;
END
$$;

SELECT n, classify(n) FROM (VALUES (-7), (0), (5), (42), (1000)) v(n) ORDER BY n;

-- A null matches no WHEN, and there is no ELSE.
--@ error 20000
SELECT classify(NULL);

CREATE FUNCTION loop_tour(n int) RETURNS text LANGUAGE plpgsql IMMUTABLE AS $$
DECLARE
    acc text := '';
    j int := 0;
BEGIN
    FOR i IN 1..n LOOP
        acc := acc || i || ' ';
    END LOOP;
    acc := acc || '| ';
    FOR i IN REVERSE n..1 BY 2 LOOP
        acc := acc || i || ' ';
    END LOOP;
    acc := acc || '| ';
    WHILE j < n LOOP
        j := j + 3;
        acc := acc || j || ' ';
    END LOOP;
    acc := acc || '| ';
    <<outer>>
    FOR i IN 1..n LOOP
        FOR k IN 1..n LOOP
            CONTINUE outer WHEN k > i;
            EXIT outer WHEN i * k > n;
            CONTINUE WHEN (i + k) % 2 = 1;
            acc := acc || i || 'x' || k || ' ';
        END LOOP;
    END LOOP outer;
    acc := acc || '| ';
    j := 0;
    LOOP
        j := j + 1;
        IF j % 2 = 0 THEN
            CONTINUE;
        END IF;
        EXIT WHEN j > n;
        acc := acc || j || ' ';
    END LOOP;
    <<blk>>
    BEGIN
        IF n > 3 THEN
            EXIT blk;
        END IF;
        acc := acc || '| small';
    END;
    RETURN acc;
END
$$;

SELECT n, loop_tour(n) FROM generate_series(0, 6) n ORDER BY n;

-- The loop variable of an integer FOR is local to the loop, and a step
-- must be positive.
CREATE FUNCTION stepped(lo int, hi int, step int) RETURNS int[] LANGUAGE plpgsql AS $$
DECLARE
    i int := -1;
    seen int[] := '{}';
BEGIN
    FOR i IN lo..hi BY step LOOP
        seen := seen || i;
    END LOOP;
    RETURN seen || i;
END
$$;

SELECT stepped(1, 10, 3), stepped(5, 1, 1), stepped(-3, 3, 2);

--@ error 22023
SELECT stepped(1, 10, 0);

--@ error 22004
SELECT stepped(1, NULL, 1);

CREATE FUNCTION walk_array(m int[], depth int) RETURNS SETOF text LANGUAGE plpgsql AS $$
DECLARE
    x int;
    part int[];
BEGIN
    IF depth = 0 THEN
        FOREACH x IN ARRAY m LOOP
            RETURN NEXT coalesce(x::text, 'null');
        END LOOP;
    ELSIF depth = 1 THEN
        FOREACH part SLICE 1 IN ARRAY m LOOP
            RETURN NEXT part::text;
        END LOOP;
    ELSE
        FOREACH part SLICE 2 IN ARRAY m LOOP
            RETURN NEXT part::text;
        END LOOP;
    END IF;
END
$$;

SELECT walk_array('{{1,2,3},{4,NULL,6}}', 0);
SELECT walk_array('{{1,2,3},{4,NULL,6}}', 1);
SELECT walk_array('{{1,2,3},{4,NULL,6}}', 2);
SELECT walk_array('[0:2]={7,8,9}', 1);

--@ error 2202E
SELECT walk_array('{7,8,9}', 2);

--@ error 22004
SELECT walk_array(NULL, 0);

-- EXIT outside a loop and CONTINUE to a block label are compile errors.
--@ error 42601
CREATE FUNCTION bad_exit() RETURNS int LANGUAGE plpgsql AS $$
BEGIN
    EXIT;
    RETURN 1;
END
$$;

--@ error 42601
CREATE FUNCTION bad_continue() RETURNS int LANGUAGE plpgsql AS $$
BEGIN
    <<blk>>
    BEGIN
        CONTINUE blk;
    END;
    RETURN 1;
END
$$;

------------------------------------------------------------------------------
-- Errors caught and not caught.
------------------------------------------------------------------------------

CREATE FUNCTION safe_div(a int, b int) RETURNS int LANGUAGE plpgsql AS $$
BEGIN
    RETURN a / b;
EXCEPTION
    WHEN division_by_zero THEN
        RAISE NOTICE 'caught %: %', SQLSTATE, SQLERRM;
        RETURN NULL;
    WHEN SQLSTATE '22003' THEN
        RAISE NOTICE 'overflow % (%)', SQLERRM, SQLSTATE;
        RETURN -1;
END
$$;

SELECT safe_div(7, 2), safe_div(7, 0), safe_div(-2147483648, -1);

-- A transfer catches the check violation of its inner block: the inner
-- block's changes are undone, the outer block's insert stays.
CREATE FUNCTION transfer(src int, dst int, amt numeric) RETURNS text
LANGUAGE plpgsql AS $$
DECLARE
    v_state text; v_msg text; v_detail text; v_hint text; v_context text;
    v_column text; v_constraint text; v_table text; v_schema text; v_type text;
BEGIN
    INSERT INTO ledger (account, amount, note) VALUES (src, -amt, 'attempt');
    BEGIN
        UPDATE accounts SET balance = balance + amt WHERE id = dst;
        UPDATE accounts SET balance = balance - amt WHERE id = src;
        INSERT INTO ledger (account, amount, note) VALUES (dst, amt, 'credit from ' || src);
    EXCEPTION WHEN check_violation THEN
        GET STACKED DIAGNOSTICS
            v_state = RETURNED_SQLSTATE, v_msg = MESSAGE_TEXT,
            v_detail = PG_EXCEPTION_DETAIL, v_hint = PG_EXCEPTION_HINT,
            v_context = PG_EXCEPTION_CONTEXT, v_column = COLUMN_NAME,
            v_constraint = CONSTRAINT_NAME, v_table = TABLE_NAME,
            v_schema = SCHEMA_NAME, v_type = PG_DATATYPE_NAME;
        INSERT INTO ledger (account, amount, note) VALUES (src, 0, 'refused by ' || v_constraint);
        RETURN format('%s: %s / detail=%L / hint=%L / column=%L / constraint=%L / table=%L / schema=%L / type=%L / context=%L',
                      v_state, v_msg, v_detail, v_hint, v_column, v_constraint,
                      v_table, v_schema, v_type, v_context);
    END;
    RETURN format('moved %s from %s to %s', amt, src, dst);
END
$$;

SELECT transfer(1, 2, 100.00);
SELECT transfer(19, 2, 500);
SELECT id, balance FROM accounts WHERE id IN (1, 2, 19) ORDER BY id;
SELECT seq, account, amount, note, xmin = (SELECT xmin FROM ledger WHERE seq = 1) AS same_xact_as_first
FROM ledger ORDER BY seq;

-- Variables are not rolled back with the block; nested handlers see the
-- error first, and a bare RAISE hands it outwards.
CREATE FUNCTION layered(mode text) RETURNS text LANGUAGE plpgsql AS $$
DECLARE
    trail text := '';
BEGIN
    BEGIN
        BEGIN
            trail := trail || 'inner ';
            INSERT INTO ledger (account, amount, note) VALUES (0, 0, 'layered ' || mode);
            IF mode = 'zero' THEN
                PERFORM 1 / 0;
            ELSIF mode = 'custom' THEN
                RAISE EXCEPTION 'custom failure %', 42 USING ERRCODE = 'P0042';
            ELSIF mode = 'dup' THEN
                RAISE unique_violation USING MESSAGE = 'pretend duplicate', DETAIL = 'mode ' || mode;
            ELSIF mode = 'sqlstate' THEN
                RAISE SQLSTATE '22012';
            END IF;
            trail := trail || 'clean ';
        EXCEPTION WHEN division_by_zero THEN
            trail := trail || 'caught-zero ';
            RAISE;
        END;
    EXCEPTION
        WHEN division_by_zero THEN
            trail := trail || 'outer-zero:' || SQLERRM;
        WHEN SQLSTATE 'P0042' THEN
            trail := trail || 'outer-custom:' || SQLERRM || ':' || SQLSTATE;
    END;
    RETURN trail;
END
$$;

SELECT m, layered(m) FROM (VALUES ('none'), ('zero'), ('custom'), ('sqlstate')) v(m) ORDER BY m;

--@ error 23505
SELECT layered('dup');

SELECT seq, account, note FROM ledger WHERE note LIKE 'layered%' ORDER BY seq;

-- WHEN OTHERS catches everything but cancels; SQLERRM and SQLSTATE are
-- only defined inside a handler.
CREATE FUNCTION try_cast(v text, target regtype) RETURNS text LANGUAGE plpgsql AS $$
DECLARE
    result text;
BEGIN
    EXECUTE format('SELECT %L::%s::text', v, target) INTO result;
    RETURN result;
EXCEPTION
    WHEN invalid_text_representation OR numeric_value_out_of_range THEN
        RETURN 'bad value (' || SQLSTATE || ')';
    WHEN OTHERS THEN
        RETURN 'other: ' || SQLSTATE || ' ' || SQLERRM;
END
$$;

SELECT v, t, try_cast(v, t::regtype)
FROM (VALUES ('12', 'int'), ('x', 'int'), ('99999999999', 'int'), ('2025-02-30', 'date'),
             ('1.5', 'numeric'), ('{1,2', 'int[]'), ('t', 'boolean')) s(v, t)
ORDER BY t, v;

------------------------------------------------------------------------------
-- RAISE and ASSERT.
------------------------------------------------------------------------------

CREATE FUNCTION chatter(n int) RETURNS int LANGUAGE plpgsql AS $$
BEGIN
    RAISE DEBUG 'debug %', n;
    RAISE LOG 'log %', n;
    RAISE INFO 'info % of %', n, n * 2;
    RAISE NOTICE 'notice %%: % then a literal percent', n;
    RAISE WARNING 'warning with a null: %', NULL::text;
    RAISE NOTICE USING MESSAGE = 'notice with fields', DETAIL = 'detail ' || n,
                       HINT = 'hint ' || n, ERRCODE = '01X42';
    RAISE 'no level means exception: %', n;
EXCEPTION WHEN raise_exception THEN
    RAISE NOTICE 'caught: %', SQLERRM;
    RETURN n;
END
$$;

SELECT chatter(1);
SET client_min_messages = debug1;
SELECT chatter(2);
SET client_min_messages = warning;
SELECT chatter(3);
RESET client_min_messages;

CREATE FUNCTION withdraw(p_id int, amt numeric) RETURNS numeric LANGUAGE plpgsql AS $$
DECLARE
    bal numeric;
BEGIN
    IF amt <= 0 THEN
        RAISE EXCEPTION 'amount must be positive, got %', amt
            USING ERRCODE = 'invalid_parameter_value', HINT = 'Pass a positive amount.';
    END IF;
    SELECT balance INTO STRICT bal FROM accounts WHERE id = p_id;
    IF bal < amt THEN
        RAISE EXCEPTION USING
            MESSAGE = format('account %s cannot cover %s', p_id, amt),
            ERRCODE = 'check_violation',
            DETAIL = format('balance is %s, short by %s', bal, amt - bal),
            HINT = 'Deposit first.',
            COLUMN = 'balance',
            CONSTRAINT = 'balance_not_negative',
            DATATYPE = 'numeric',
            TABLE = 'accounts',
            SCHEMA = 'public';
    END IF;
    UPDATE accounts SET balance = balance - amt WHERE id = p_id RETURNING balance INTO bal;
    INSERT INTO ledger (account, amount, note) VALUES (p_id, -amt, 'withdrawal');
    RETURN bal;
END
$$;

SELECT withdraw(4, 4.00);

--@ error 22023
SELECT withdraw(4, -1);

--@ error 23514
SELECT withdraw(19, 1000);

--@ error P0002
SELECT withdraw(404, 1);

-- The same fields, caught and read back by a DO block.
DO $$
DECLARE
    st text; msg text; det text; hnt text; col text; con text; dt text; tab text; sch text; ctx text;
BEGIN
    PERFORM withdraw(19, 1000);
EXCEPTION WHEN OTHERS THEN
    GET STACKED DIAGNOSTICS st = RETURNED_SQLSTATE, msg = MESSAGE_TEXT,
        det = PG_EXCEPTION_DETAIL, hnt = PG_EXCEPTION_HINT, col = COLUMN_NAME,
        con = CONSTRAINT_NAME, dt = PG_DATATYPE_NAME, tab = TABLE_NAME,
        sch = SCHEMA_NAME, ctx = PG_EXCEPTION_CONTEXT;
    RAISE NOTICE 'state=% msg=% detail=% hint=%', st, msg, det, hnt;
    RAISE NOTICE 'column=% constraint=% type=% table=% schema=%', col, con, dt, tab, sch;
    RAISE NOTICE 'context=%', ctx;
END
$$;

-- A bare RAISE outside a handler, an option given twice, and an unknown
-- condition.
--@ error 0Z002
DO $$ BEGIN RAISE; END $$;

--@ error 42601
DO $$ BEGIN RAISE EXCEPTION 'twice' USING HINT = 'a', HINT = 'b'; END $$;

--@ error 42704
DO $$ BEGIN RAISE no_such_condition; END $$;

--@ error 42601
CREATE FUNCTION too_few_params() RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    RAISE NOTICE '% and %', 1;
END
$$;

CREATE FUNCTION checked_total() RETURNS numeric LANGUAGE plpgsql STABLE AS $$
DECLARE
    t numeric;
BEGIN
    SELECT sum(balance) INTO t FROM accounts;
    ASSERT t > 0;
    ASSERT t < 1000, format('total %s exceeds the audit limit', t);
    RETURN t;
END
$$;

--@ error P0004
SELECT checked_total();

SET plpgsql.check_asserts = off;
SELECT checked_total();
RESET plpgsql.check_asserts;

--@ error P0004
DO $$ BEGIN ASSERT (SELECT count(*) FROM accounts) = 0; END $$;

------------------------------------------------------------------------------
-- Single rows: STRICT, RETURNING INTO, FOUND, ROW_COUNT, PERFORM.
------------------------------------------------------------------------------

UPDATE accounts SET kind = 'business' WHERE id = 7;

CREATE FUNCTION owner_of_kind(p_kind text) RETURNS text LANGUAGE plpgsql STABLE AS $$
#print_strict_params on
DECLARE
    who text;
BEGIN
    SELECT owner INTO STRICT who FROM accounts WHERE kind = p_kind;
    RETURN who;
END
$$;

SELECT owner_of_kind('business');

--@ error P0003
SELECT owner_of_kind('savings');

--@ error P0002
SELECT owner_of_kind('loan');

CREATE FUNCTION open_account(p_owner text, p_kind text DEFAULT 'checking',
                             p_deposit numeric DEFAULT 0) RETURNS int
LANGUAGE plpgsql AS $$
DECLARE
    new_id int;
    n bigint;
BEGIN
    INSERT INTO accounts (id, owner, kind, balance)
    SELECT max(id) + 1, p_owner, p_kind, p_deposit FROM accounts
    RETURNING id INTO new_id;
    GET DIAGNOSTICS n = ROW_COUNT;
    RAISE NOTICE 'opened % (% row)', new_id, n;
    IF p_deposit > 0 THEN
        INSERT INTO ledger (account, amount, note) VALUES (new_id, p_deposit, 'opening deposit');
    END IF;
    RETURN new_id;
END
$$;

SELECT open_account('zoe');
SELECT open_account(p_owner => 'yan', p_deposit => 250, p_kind => 'savings');

--@ error 23514
SELECT open_account('xia', p_deposit => -5);

CREATE FUNCTION close_account(p_id int) RETURNS text LANGUAGE plpgsql AS $$
DECLARE
    gone accounts%ROWTYPE;
    n int;
BEGIN
    UPDATE ledger SET note = note || ' (closed)' WHERE account = p_id;
    GET DIAGNOSTICS n = ROW_COUNT;
    DELETE FROM accounts WHERE id = p_id RETURNING * INTO gone;
    IF NOT FOUND THEN
        RETURN format('no account %s; %s ledger rows touched', p_id, n);
    END IF;
    RETURN format('closed %s of %s with %s; %s ledger rows marked', gone.id, gone.owner, gone.balance, n);
END
$$;

SELECT close_account(23), close_account(19), close_account(404);
SELECT id, owner, kind, balance FROM accounts WHERE id > 18 ORDER BY id;
SELECT seq, account, amount, note FROM ledger WHERE account IN (19, 23) ORDER BY seq;

-- RETURNING INTO wants one row even without STRICT.
--@ error P0003
DO $$
DECLARE
    k int;
BEGIN
    UPDATE accounts SET balance = balance WHERE kind = 'savings' RETURNING id INTO k;
END
$$;

DO $$
DECLARE
    n int;
BEGIN
    PERFORM 1 FROM accounts WHERE balance > 10000;
    RAISE NOTICE 'rich found: %', FOUND;
    PERFORM describe_account(id) FROM accounts WHERE id < 3;
    GET DIAGNOSTICS n = ROW_COUNT;
    RAISE NOTICE 'small found: %, % rows', FOUND, n;
    UPDATE accounts SET owner = owner WHERE id < 0;
    RAISE NOTICE 'update found: %', FOUND;
    FOR i IN 1..0 LOOP
        NULL;
    END LOOP;
    RAISE NOTICE 'empty loop found: %', FOUND;
END
$$;

-- A SELECT whose result goes nowhere.
--@ error 42601
DO $$ BEGIN SELECT 1; END $$;

-- Too many and too few INTO targets: silent by default, a warning or an
-- error under the extra checks.
DO $$
DECLARE
    a int; b int;
BEGIN
    SELECT 1, 2, 3 INTO a, b;
    RAISE NOTICE 'a=% b=%', a, b;
    SELECT 4 INTO a, b;
    RAISE NOTICE 'a=% b=%', a, b;
    SELECT id INTO a FROM accounts WHERE kind = 'savings' ORDER BY id DESC;
    RAISE NOTICE 'first of many: %', a;
END
$$;

SET plpgsql.extra_warnings = 'strict_multi_assignment';

DO $$
DECLARE
    a int; b int;
BEGIN
    SELECT 1, 2, 3 INTO a, b;
    RAISE NOTICE 'a=% b=%', a, b;
END
$$;

SET plpgsql.extra_errors = 'strict_multi_assignment, too_many_rows';

--@ error 42804
DO $$
DECLARE
    a int; b int;
BEGIN
    SELECT 4 INTO a, b;
END
$$;

--@ error P0003
DO $$
DECLARE
    a int;
BEGIN
    SELECT id INTO a FROM accounts WHERE kind = 'savings' ORDER BY id DESC;
END
$$;

RESET plpgsql.extra_warnings;
RESET plpgsql.extra_errors;

------------------------------------------------------------------------------
-- Where am I: PG_CONTEXT and PG_ROUTINE_OID.
------------------------------------------------------------------------------

CREATE FUNCTION whereami() RETURNS text LANGUAGE plpgsql AS $$
DECLARE
    ctx text;
    me oid;
BEGIN
    GET DIAGNOSTICS ctx = PG_CONTEXT, me = PG_ROUTINE_OID;
    RETURN me::regprocedure || ' / ' || (me = 'whereami'::regproc) || E'\n' || ctx;
END
$$;

CREATE FUNCTION calls_whereami(depth int) RETURNS text LANGUAGE plpgsql AS $$
BEGIN
    IF depth <= 0 THEN
        RETURN whereami();
    END IF;
    RETURN calls_whereami(depth - 1);
END
$$;

SELECT whereami();
SELECT calls_whereami(2);

DO $$
DECLARE
    me oid;
BEGIN
    GET DIAGNOSTICS me = PG_ROUTINE_OID;
    RAISE NOTICE 'a DO block is routine %', me;
END
$$;

------------------------------------------------------------------------------
-- Dynamic SQL.
------------------------------------------------------------------------------

CREATE FUNCTION make_archive(suffix text, below numeric) RETURNS text LANGUAGE plpgsql AS $$
DECLARE
    tbl text := 'ledger_' || suffix;
    copied bigint;
    total numeric;
BEGIN
    EXECUTE format('CREATE TABLE %I (LIKE ledger INCLUDING ALL)', tbl);
    EXECUTE format('INSERT INTO %I SELECT * FROM ledger WHERE amount < $1', tbl) USING below;
    GET DIAGNOSTICS copied = ROW_COUNT;
    EXECUTE format('SELECT sum(amount) FROM %I', tbl) INTO total;
    RETURN format('%s: %s rows, %s', quote_ident(tbl), copied, total);
END
$$;

SELECT make_archive('debits', 0);
SELECT seq, account, amount, note FROM ledger_debits ORDER BY seq;

--@ error 42P07
SELECT make_archive('debits', 0);

SELECT make_archive('Small Ones', 50);

SELECT relname, relkind FROM pg_class
WHERE relname LIKE 'ledger%' ORDER BY relname;

CREATE FUNCTION lookup_dynamic(tbl text, key_col text, key_val int, want text) RETURNS text
LANGUAGE plpgsql AS $$
DECLARE
    result text;
BEGIN
    EXECUTE format('SELECT %I::text FROM %I WHERE %I = $1', want, tbl, key_col)
        INTO STRICT result USING key_val;
    RETURN result;
END
$$;

SELECT lookup_dynamic('accounts', 'id', 5, 'owner'), lookup_dynamic('ledger', 'seq', 1, 'note');

--@ error P0002
SELECT lookup_dynamic('accounts', 'id', 500, 'owner');

-- print_strict_params is read when a function is compiled: the cached one
-- keeps its old setting until it is replaced.
SET plpgsql.print_strict_params = on;

--@ error P0003
SELECT lookup_dynamic('ledger', 'amount', 0, 'note');

CREATE OR REPLACE FUNCTION lookup_dynamic(tbl text, key_col text, key_val int, want text) RETURNS text
LANGUAGE plpgsql AS $$
DECLARE
    result text;
BEGIN
    EXECUTE format('SELECT %I::text FROM %I WHERE %I = $1', want, tbl, key_col)
        INTO STRICT result USING key_val;
    RETURN result;
END
$$;

--@ error P0003
SELECT lookup_dynamic('ledger', 'amount', 0, 'note');

RESET plpgsql.print_strict_params;

--@ error 42703
SELECT lookup_dynamic('accounts', 'id', 5, 'nickname');

--@ error 42601
DO $$ BEGIN EXECUTE 'SELEC 1'; END $$;

--@ error 22004
DO $$ BEGIN EXECUTE NULL; END $$;

------------------------------------------------------------------------------
-- Cursors.
------------------------------------------------------------------------------

CREATE FUNCTION cursor_tour() RETURNS SETOF text LANGUAGE plpgsql AS $$
DECLARE
    c_all SCROLL CURSOR FOR SELECT id, owner FROM accounts ORDER BY id;
    c_kind CURSOR (k text, lim int) FOR
        SELECT id FROM accounts WHERE kind = k ORDER BY id LIMIT lim;
    c_dyn refcursor;
    r record;
    v int;
    o text;
BEGIN
    OPEN c_all;
    FETCH c_all INTO r;
    RETURN NEXT 'first ' || r.id;
    FETCH LAST FROM c_all INTO r;
    RETURN NEXT 'last ' || r.id;
    FETCH PRIOR FROM c_all INTO r;
    RETURN NEXT 'prior ' || r.id;
    FETCH ABSOLUTE 5 FROM c_all INTO r;
    RETURN NEXT 'absolute 5 ' || r.id;
    FETCH RELATIVE -2 FROM c_all INTO r;
    RETURN NEXT 'relative -2 ' || r.id;
    MOVE FORWARD 3 IN c_all;
    GET DIAGNOSTICS v = ROW_COUNT;
    FETCH c_all INTO r;
    RETURN NEXT 'moved ' || v || ', then ' || r.id || ' ' || r.owner;
    MOVE LAST IN c_all;
    FETCH NEXT FROM c_all INTO r;
    RETURN NEXT 'past the end, found ' || FOUND || ', r keeps ' || coalesce(r.id::text, 'null');
    MOVE BACKWARD ALL FROM c_all;
    FETCH c_all INTO r;
    RETURN NEXT 'rewound to ' || r.id;
    CLOSE c_all;

    OPEN c_kind(k := 'savings', lim := 3);
    LOOP
        FETCH c_kind INTO v;
        EXIT WHEN NOT FOUND;
        RETURN NEXT 'savings ' || v;
    END LOOP;
    CLOSE c_kind;

    FOR rec IN c_kind('checking', 2) LOOP
        RETURN NEXT 'checking ' || rec.id;
    END LOOP;

    OPEN c_dyn FOR EXECUTE format('SELECT %I FROM accounts WHERE id > $1 ORDER BY id', 'owner') USING 19;
    LOOP
        FETCH c_dyn INTO o;
        EXIT WHEN NOT FOUND;
        RETURN NEXT 'dynamic ' || o;
    END LOOP;
    CLOSE c_dyn;
END
$$;

SELECT * FROM cursor_tour();

-- Opening a cursor twice, fetching from a closed one.
--@ error 42P03
DO $$
DECLARE
    c CURSOR FOR SELECT 1;
BEGIN
    OPEN c;
    OPEN c;
END
$$;

--@ error 34000
DO $$
DECLARE
    c CURSOR FOR SELECT 1;
    x int;
BEGIN
    OPEN c;
    CLOSE c;
    FETCH c INTO x;
END
$$;

--@ error 42601
DO $$
DECLARE
    c CURSOR (a int) FOR SELECT a;
BEGIN
    OPEN c;
END
$$;

-- Interest is paid through a FOR UPDATE cursor; small debits are pruned
-- from the ledger through another.
CREATE FUNCTION apply_interest(rate numeric) RETURNS text LANGUAGE plpgsql AS $$
DECLARE
    c CURSOR FOR SELECT * FROM accounts WHERE kind = 'savings' ORDER BY id FOR UPDATE;
    d CURSOR FOR SELECT * FROM ledger WHERE amount < 0 AND amount > -10 ORDER BY seq;
    r accounts%ROWTYPE;
    l ledger%ROWTYPE;
    paid int := 0;
    pruned int := 0;
BEGIN
    OPEN c;
    LOOP
        FETCH c INTO r;
        EXIT WHEN NOT FOUND;
        CONTINUE WHEN r.balance < 100;
        UPDATE accounts SET balance = round(balance * (1 + rate), 2) WHERE CURRENT OF c;
        paid := paid + 1;
    END LOOP;
    CLOSE c;
    FOR l IN d LOOP
        DELETE FROM ledger WHERE CURRENT OF d;
        pruned := pruned + 1;
    END LOOP;
    RETURN format('paid %s, pruned %s', paid, pruned);
END
$$;

SELECT apply_interest(0.02);
SELECT id, kind, balance FROM accounts WHERE kind = 'savings' ORDER BY id;
SELECT seq, account, amount, note FROM ledger ORDER BY seq;

-- Cursors handed to the caller: named by the caller, named by the function,
-- and named by the server.
CREATE FUNCTION open_two(INOUT a refcursor, INOUT b refcursor) LANGUAGE plpgsql AS $$
BEGIN
    OPEN a SCROLL FOR SELECT id, owner, balance FROM accounts WHERE kind = 'savings' ORDER BY id;
    OPEN b FOR SELECT seq, note FROM ledger ORDER BY seq;
END
$$;

CREATE FUNCTION open_many() RETURNS SETOF refcursor LANGUAGE plpgsql AS $$
DECLARE
    named refcursor := 'big_balances';
    anon refcursor;
BEGIN
    OPEN named FOR SELECT id, balance FROM accounts WHERE balance > 800 ORDER BY balance DESC, id;
    RETURN NEXT named;
    OPEN anon FOR SELECT count(*) FROM accounts;
    RETURN NEXT anon;
END
$$;

BEGIN;
SELECT * FROM open_two('ca', 'cb');
FETCH ALL FROM ca;
FETCH BACKWARD 2 FROM ca;
FETCH 2 FROM cb;
MOVE 1 IN cb;
FETCH NEXT FROM cb;
SELECT name, statement, is_scrollable, is_holdable FROM pg_cursors ORDER BY name;
SELECT * FROM open_many();
FETCH ALL FROM big_balances;
FETCH ALL FROM "<unnamed portal 8>";
SELECT name, is_scrollable FROM pg_cursors ORDER BY name;
COMMIT;

--@ error 34000
FETCH ALL FROM ca;

------------------------------------------------------------------------------
-- Set-returning functions, OUT parameters, composite and array variables.
------------------------------------------------------------------------------

CREATE FUNCTION savings_report(min_balance numeric)
RETURNS TABLE (id int, owner text, balance numeric, running numeric)
LANGUAGE plpgsql STABLE AS $$
DECLARE
    r record;
    total numeric := 0;
BEGIN
    FOR r IN SELECT a.id, a.owner, a.balance FROM accounts a
             WHERE a.kind = 'savings' AND a.balance >= min_balance ORDER BY a.id LOOP
        total := total + r.balance;
        id := r.id;
        owner := r.owner;
        balance := r.balance;
        running := total;
        RETURN NEXT;
    END LOOP;
    FOR r IN EXECUTE 'SELECT count(*) AS n, sum(balance) AS s FROM accounts WHERE kind = $1' USING 'savings' LOOP
        id := NULL;
        owner := 'all ' || r.n || ' savings';
        balance := r.s;
        RETURN NEXT;
    END LOOP;
END
$$;

SELECT * FROM savings_report(300);

CREATE FUNCTION ledger_slices(acct int) RETURNS SETOF ledger LANGUAGE plpgsql STABLE AS $$
BEGIN
    RETURN QUERY SELECT * FROM ledger WHERE account = acct ORDER BY seq;
    RETURN QUERY EXECUTE 'SELECT * FROM ledger WHERE account <> $1 AND amount > $2 ORDER BY seq' USING acct, 100;
    RETURN NEXT ROW(-1, acct, 0, 'footer')::ledger;
END
$$;

SELECT * FROM ledger_slices(2);

-- RETURN QUERY rows must match the declared result.
CREATE FUNCTION wrong_shape() RETURNS TABLE (a int, b text) LANGUAGE plpgsql AS $$
BEGIN
    RETURN QUERY SELECT 1, 2;
END
$$;

--@ error 42804
SELECT * FROM wrong_shape();

--@ error 42804
CREATE FUNCTION next_with_out(OUT a int) RETURNS SETOF int LANGUAGE plpgsql AS $$
BEGIN
    RETURN NEXT 1;
END
$$;

CREATE TYPE move AS (src int, dst int, amt numeric);

CREATE FUNCTION plan_moves(n int, OUT moves move[], OUT nums int[], OUT last move)
LANGUAGE plpgsql IMMUTABLE AS $$
DECLARE
    m move;
BEGIN
    moves := '{}';
    nums := ARRAY[10, 20, 30, 40, 50];
    FOR i IN 1..n LOOP
        m.src := i;
        m.dst := i + 1;
        m.amt := i * 1.5;
        moves := moves || m;
    END LOOP;
    moves[1].amt := 99;
    nums[2] := -2;
    nums[4:5] := ARRAY[-4, -5];
    nums[7] := 70;
    m := ROW(0, array_length(nums, 1), nums[7]);
    moves[n + 1] := m;
    last := moves[array_upper(moves, 1)];
    last.src := -last.src - 1;
END
$$;

SELECT * FROM plan_moves(3);
SELECT (plan_moves(2)).last.*;
SELECT m.* FROM unnest((plan_moves(2)).moves) m ORDER BY src, dst;

-- Records: not yet assigned, and a field that is not there.
--@ error 55000
DO $$
DECLARE
    r record;
BEGIN
    RAISE NOTICE '%', r.id;
END
$$;

--@ error 42703
DO $$
DECLARE
    r record;
BEGIN
    SELECT 1 AS id INTO r;
    RAISE NOTICE '%', r.nope;
END
$$;

--@ error 2202E
DO $$
DECLARE
    nums int[] := '{1,2}';
BEGIN
    nums[1:2] := ARRAY[1];
END
$$;

CREATE FUNCTION no_return(b bool) RETURNS int LANGUAGE plpgsql AS $$
BEGIN
    IF b THEN
        RETURN 1;
    END IF;
END
$$;

SELECT no_return(true);

--@ error 2F005
SELECT no_return(false);

------------------------------------------------------------------------------
-- Signatures: polymorphism, VARIADIC, defaults, named arguments, overloads.
------------------------------------------------------------------------------

CREATE FUNCTION first_non_null(VARIADIC vals anycompatiblearray) RETURNS anycompatible
LANGUAGE plpgsql IMMUTABLE AS $$
DECLARE
    i int;
BEGIN
    FOR i IN 1..cardinality(vals) LOOP
        IF vals[i] IS NOT NULL THEN
            RETURN vals[i];
        END IF;
    END LOOP;
    RETURN NULL;
END
$$;

SELECT first_non_null(NULL, 2, 3), pg_typeof(first_non_null(NULL, 2, 3.5)),
       first_non_null(NULL::text, 'b'), first_non_null(VARIADIC ARRAY[NULL, 7, 8]),
       first_non_null(VARIADIC '{}'::int[]);

--@ error 42883
SELECT first_non_null(1, 'x'::text);

CREATE FUNCTION swap_pair(INOUT a anyelement, INOUT b anyelement) LANGUAGE plpgsql AS $$
DECLARE
    t a%TYPE;
BEGIN
    t := a;
    a := b;
    b := t;
END
$$;

SELECT * FROM swap_pair(1, 2);
SELECT * FROM swap_pair('x'::text, 'y');
SELECT * FROM swap_pair(ARRAY[1], ARRAY[2, 3]);

--@ error 42804
SELECT * FROM swap_pair('x', 'y');

--@ error 42883
SELECT * FROM swap_pair(1, 'y'::text);

CREATE FUNCTION array_ends(arr anyarray, OUT n int, OUT first anyelement, OUT last anyelement)
LANGUAGE plpgsql IMMUTABLE AS $$
BEGIN
    n := cardinality(arr);
    first := arr[array_lower(arr, 1)];
    last := arr[array_upper(arr, 1)];
END
$$;

SELECT * FROM array_ends(ARRAY['a', 'b', 'c']);
SELECT (array_ends('[3:5]={1.5,2.5,3.5}'::numeric[])).*;

CREATE FUNCTION fee_for(amount numeric, kind text DEFAULT 'checking', rush boolean DEFAULT false)
RETURNS numeric LANGUAGE plpgsql IMMUTABLE AS $$
BEGIN
    RETURN round(amount * CASE kind WHEN 'savings' THEN 0.005 ELSE 0.01 END
                 + CASE WHEN rush THEN 5 ELSE 0 END, 2);
END
$$;

SELECT fee_for(100), fee_for(100, 'savings'), fee_for(100, rush => true),
       fee_for(rush := true, amount := 50, kind := 'savings');

--@ error 42883
SELECT fee_for(kind => 'savings');

--@ error 42601
SELECT fee_for(amount => 1, 'savings');

CREATE FUNCTION pick(a int, b int DEFAULT 0) RETURNS text LANGUAGE plpgsql AS $$
BEGIN
    RETURN 'int, int: ' || a || ',' || b;
END
$$;

CREATE FUNCTION pick(a numeric) RETURNS text LANGUAGE plpgsql AS $$
BEGIN
    RETURN 'numeric: ' || a;
END
$$;

SELECT pick(1, 2), pick(1.5), pick(1);

CREATE FUNCTION pick(a int) RETURNS text LANGUAGE plpgsql AS $$
BEGIN
    RETURN 'int: ' || a;
END
$$;

--@ error 42725
SELECT pick(1);

SELECT pick(1, 2), pick(1::numeric);

--@ error 42723
CREATE FUNCTION pick(a int) RETURNS text LANGUAGE plpgsql AS $$ BEGIN RETURN 'again'; END $$;

--@ error 42P13
CREATE OR REPLACE FUNCTION pick(a int) RETURNS int LANGUAGE plpgsql AS $$ BEGIN RETURN 0; END $$;

SELECT oid::regprocedure, pronargdefaults FROM pg_proc WHERE proname = 'pick' ORDER BY oid;

------------------------------------------------------------------------------
-- Volatility, seen through what a function can observe.
------------------------------------------------------------------------------

CREATE FUNCTION ledger_count_volatile() RETURNS bigint LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    RETURN (SELECT count(*) FROM ledger);
END
$$;

CREATE FUNCTION ledger_count_stable() RETURNS bigint LANGUAGE plpgsql STABLE AS $$
BEGIN
    RETURN (SELECT count(*) FROM ledger);
END
$$;

-- The volatile one sees the rows this very INSERT has added so far.
INSERT INTO ledger (account, amount, note)
SELECT 0, g, 'seen ' || ledger_count_volatile() || ' / ' || ledger_count_stable()
FROM generate_series(1, 3) g;

SELECT seq, amount, note FROM ledger WHERE account = 0 AND note LIKE 'seen%' ORDER BY seq;

CREATE FUNCTION sneaky_insert() RETURNS int LANGUAGE plpgsql STABLE AS $$
BEGIN
    INSERT INTO ledger (account, amount, note) VALUES (0, 0, 'from a stable function');
    RETURN 1;
END
$$;

--@ error 0A000
SELECT sneaky_insert();

-- An immutable call on constants is folded away at plan time.
EXPLAIN (COSTS OFF, VERBOSE) SELECT classify(5), loop_tour(id) FROM accounts WHERE id = 1;

------------------------------------------------------------------------------
-- Recursion, and errors deep in nested calls.
------------------------------------------------------------------------------

CREATE FUNCTION fib(n int) RETURNS numeric LANGUAGE plpgsql IMMUTABLE AS $$
BEGIN
    IF n < 2 THEN
        RETURN n;
    END IF;
    RETURN fib(n - 1) + fib(n - 2);
END
$$;

SELECT n, fib(n) FROM generate_series(0, 15, 5) n ORDER BY n;

CREATE FUNCTION countdown(n int) RETURNS int LANGUAGE plpgsql AS $$
BEGIN
    IF n = 0 THEN
        RETURN 1 / n;
    END IF;
    RETURN countdown(n - 1) + 1;
END
$$;

--@ error 22012
SELECT countdown(3);

CREATE FUNCTION inner_rate(a numeric, b numeric) RETURNS numeric LANGUAGE plpgsql AS $$
BEGIN
    RETURN round(a / b, 4);
END
$$;

CREATE FUNCTION middle_rate(p_id int, divisor numeric) RETURNS numeric LANGUAGE plpgsql AS $$
DECLARE
    r numeric;
BEGIN
    SELECT inner_rate(balance, divisor) INTO r FROM accounts WHERE id = p_id;
    RETURN r;
END
$$;

CREATE FUNCTION outer_rates(divisor numeric) RETURNS SETOF numeric LANGUAGE plpgsql AS $$
BEGIN
    FOR k IN 1..3 LOOP
        RETURN NEXT middle_rate(k, divisor);
    END LOOP;
END
$$;

SELECT * FROM outer_rates(7);

--@ error 22012
SELECT * FROM outer_rates(0);

-- A function referring to a table that does not exist is created; the
-- error comes when the statement first runs.
CREATE FUNCTION reads_missing() RETURNS bigint LANGUAGE plpgsql AS $$
BEGIN
    RETURN (SELECT count(*) FROM no_such_table);
END
$$;

--@ error 42P01
SELECT reads_missing();

------------------------------------------------------------------------------
-- Name conflicts between variables and columns.
------------------------------------------------------------------------------

CREATE FUNCTION balance_of(id int) RETURNS numeric LANGUAGE plpgsql STABLE AS $$
DECLARE
    b numeric;
BEGIN
    SELECT sum(balance) INTO b FROM accounts WHERE accounts.id = id;
    RETURN b;
END
$$;

--@ error 42702
SELECT balance_of(2);

CREATE OR REPLACE FUNCTION balance_of(id int) RETURNS numeric LANGUAGE plpgsql STABLE AS $$
#variable_conflict use_column
DECLARE
    b numeric;
BEGIN
    SELECT sum(balance) INTO b FROM accounts WHERE accounts.id = id;
    RETURN b;
END
$$;

SELECT balance_of(2), (SELECT sum(balance) FROM accounts);

CREATE OR REPLACE FUNCTION balance_of(id int) RETURNS numeric LANGUAGE plpgsql STABLE AS $$
#variable_conflict use_variable
DECLARE
    b numeric;
BEGIN
    SELECT sum(balance) INTO b FROM accounts WHERE accounts.id = id;
    RETURN b;
END
$$;

SELECT balance_of(2);

SET plpgsql.variable_conflict = use_variable;

CREATE FUNCTION owner_by_id(id int) RETURNS text LANGUAGE plpgsql STABLE AS $$
DECLARE
    owner text;
BEGIN
    SELECT a.owner INTO owner FROM accounts a WHERE a.id = id;
    RETURN owner;
END
$$;

SELECT owner_by_id(3);
RESET plpgsql.variable_conflict;

------------------------------------------------------------------------------
-- Cached plans outlive schema changes.
------------------------------------------------------------------------------

CREATE TABLE rates (kind text PRIMARY KEY, rate numeric);
INSERT INTO rates VALUES ('checking', 0.001), ('savings', 0.02);

CREATE FUNCTION rate_for(k text) RETURNS text LANGUAGE plpgsql STABLE AS $$
DECLARE
    r record;
BEGIN
    SELECT * INTO r FROM rates WHERE kind = k;
    RETURN row_to_json(r)::text;
END
$$;

CREATE FUNCTION rate_row(k text) RETURNS text LANGUAGE plpgsql STABLE AS $$
DECLARE
    r rates%ROWTYPE;
BEGIN
    SELECT * INTO r FROM rates WHERE kind = k;
    RETURN r::text;
END
$$;

SELECT rate_for('savings'), rate_row('savings');

ALTER TABLE rates ADD COLUMN cap numeric DEFAULT 1000;
UPDATE rates SET cap = 50 WHERE kind = 'checking';
SELECT rate_for('savings'), rate_row('checking');

ALTER TABLE rates DROP COLUMN rate;
SELECT rate_for('savings'), rate_row('checking');

DROP TABLE rates;

--@ error 42P01
SELECT rate_for('savings');

CREATE TABLE rates (kind text PRIMARY KEY, since date, rate numeric);
INSERT INTO rates VALUES ('savings', '2025-01-01', 0.025);
SELECT rate_for('savings');

------------------------------------------------------------------------------
-- Compile-time errors, with and without check_function_bodies.
------------------------------------------------------------------------------

--@ error 42601
CREATE FUNCTION typo() RETURNS int LANGUAGE plpgsql AS $$
BEGIN
    IF true THEN
        RETURN 1;
    END;
END
$$;

--@ error 42601
CREATE FUNCTION unknown_target() RETURNS int LANGUAGE plpgsql AS $$
BEGIN
    nowhere := 1;
    RETURN 1;
END
$$;

SET check_function_bodies = off;

CREATE FUNCTION typo() RETURNS int LANGUAGE plpgsql AS $$
BEGIN
    IF true THEN
        RETURN 1;
    END;
END
$$;

RESET check_function_bodies;

--@ error 42601
SELECT typo();

SELECT proname, prosrc LIKE '%END;%' FROM pg_proc WHERE proname = 'typo';

------------------------------------------------------------------------------
-- Procedures and transaction control.
------------------------------------------------------------------------------

CREATE TABLE batches (n int PRIMARY KEY, label text, same_xact_as_prev boolean);

CREATE PROCEDURE load_batches(first int, how_many int,
                              INOUT kept int DEFAULT 0, INOUT dropped int DEFAULT 0)
LANGUAGE plpgsql AS $$
DECLARE
    prev xid8;
BEGIN
    FOR i IN first..first + how_many - 1 LOOP
        INSERT INTO batches VALUES (i, 'batch ' || i, pg_current_xact_id() = prev);
        prev := pg_current_xact_id();
        IF i % 3 = 0 THEN
            ROLLBACK;
            dropped := dropped + 1;
        ELSE
            COMMIT;
            kept := kept + 1;
        END IF;
    END LOOP;
END
$$;

CALL load_batches(1, 7);
SELECT n, label, same_xact_as_prev FROM batches ORDER BY n;

SELECT count(DISTINCT xmin::text) AS transactions, count(*) AS rows FROM batches;

CREATE PROCEDURE relabel_batches(INOUT touched int DEFAULT 0) LANGUAGE plpgsql AS $$
DECLARE
    r record;
BEGIN
    FOR r IN SELECT n FROM batches ORDER BY n LOOP
        UPDATE batches SET label = label || ' checked' WHERE n = r.n;
        touched := touched + 1;
        IF r.n % 2 = 0 THEN
            COMMIT;
        ELSE
            ROLLBACK;
        END IF;
    END LOOP;
END
$$;

CALL relabel_batches();
SELECT n, label FROM batches ORDER BY n;

-- A procedure calling a procedure, passing its variables as INOUT.
DO $$
DECLARE
    k int := 100;
    d int := 0;
BEGIN
    CALL load_batches(20, 4, k, d);
    RAISE NOTICE 'kept now %, dropped %', k, d;
END
$$;

SELECT n, label FROM batches WHERE n >= 20 ORDER BY n;

CREATE PROCEDURE with_out(IN a int, OUT doubled int, OUT label text) LANGUAGE plpgsql AS $$
BEGIN
    doubled := a * 2;
    label := 'got ' || a;
END
$$;

CALL with_out(21, NULL, NULL);

-- Where transaction control is not allowed.
BEGIN;
--@ error 2D000
CALL load_batches(30, 2);
ROLLBACK;

CREATE FUNCTION calls_proc() RETURNS int LANGUAGE plpgsql AS $$
DECLARE
    k int;
    d int;
BEGIN
    CALL load_batches(40, 1, k, d);
    RETURN k;
END
$$;

--@ error 2D000
SELECT calls_proc();

--@ error 2D000
DO $$
BEGIN
    INSERT INTO batches VALUES (50, 'in a block with a handler', NULL);
    COMMIT;
EXCEPTION WHEN unique_violation THEN
    NULL;
END
$$;

CREATE FUNCTION commits() RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    COMMIT;
END
$$;

--@ error 2D000
SELECT commits();

SELECT n FROM batches WHERE n >= 30 ORDER BY n;

DO $$
BEGIN
    INSERT INTO batches VALUES (60, 'chained', NULL);
    COMMIT AND CHAIN;
    INSERT INTO batches VALUES (61, 'after chain', NULL);
    ROLLBACK AND CHAIN;
    INSERT INTO batches VALUES (62, 'kept after rollback', NULL);
END
$$;

SELECT n, label FROM batches WHERE n >= 60 ORDER BY n;

-- Procedures cannot be called as functions, nor functions as procedures.
--@ error 42809
SELECT load_batches(1, 1);

--@ error 42809
CALL fib(3);

SELECT proname, prokind, pronargs, proargmodes FROM pg_proc
WHERE proname IN ('load_batches', 'with_out', 'relabel_batches') ORDER BY proname;

------------------------------------------------------------------------------
-- The end state.
------------------------------------------------------------------------------

SELECT id, owner, kind, balance FROM accounts ORDER BY id;
SELECT seq, account, amount, note FROM ledger ORDER BY seq;

SELECT p.proname, p.prokind, p.provolatile, l.lanname, p.pronargs, p.proretset
FROM pg_proc p JOIN pg_language l ON l.oid = p.prolang
WHERE p.pronamespace = 'public'::regnamespace
ORDER BY p.proname, p.oid;

-- Privileges, role membership and row-level security in a small company.
--
-- The cast.  Every login role has a session of its own:
--   main  postgres     superuser; builds what only a superuser may, observes
--   own   corp_owner   owns the schemas sales, hr, util and what is in them
--   adm   corp_admin   CREATEROLE, CREATEDB; manages access as a member of
--                      corp_owner
--   mg    mgr          sales manager (sales_staff, sales_leads)
--   cs    clerk_s      sales clerk (sales_staff)
--   cs2   clerk_s2     another sales clerk, added later by the admin
--   ch    clerk_h      hr clerk (hr_staff)
--   au    auditor      NOINHERIT; reads through auditors -> pg_read_all_data
--   nb    nobody       nothing beyond what PUBLIC has
--   op    ops          BYPASSRLS; operations through predefined roles
-- Group roles: staff, sales_staff, hr_staff (both in staff), sales_leads,
-- auditors.

-- Roles and their attributes.
CREATE ROLE staff NOLOGIN;
CREATE ROLE sales_staff IN ROLE staff;
CREATE ROLE hr_staff IN ROLE staff;
CREATE ROLE auditors;
CREATE ROLE corp_owner LOGIN;
CREATE ROLE corp_admin LOGIN CREATEROLE CREATEDB CONNECTION LIMIT 5 VALID UNTIL '2031-06-30';
CREATE USER mgr IN ROLE sales_staff;
CREATE USER clerk_s IN ROLE sales_staff;
CREATE USER clerk_s2;
CREATE USER clerk_h IN ROLE hr_staff;
CREATE USER auditor NOINHERIT IN ROLE auditors;
CREATE USER nobody;
CREATE USER ops BYPASSRLS CONNECTION LIMIT 3 VALID UNTIL 'infinity';
CREATE ROLE root2 SUPERUSER;
CREATE ROLE ex_temp VALID UNTIL '2020-01-01 12:00';
CREATE ROLE sales_leads ROLE mgr ADMIN corp_admin;
--@ error 42710
CREATE ROLE staff;
--@ error 42939
CREATE ROLE pg_mine;
--@ error 42939
CREATE ROLE public;
ALTER ROLE ex_temp RENAME TO former_temp;
ALTER ROLE auditor CONNECTION LIMIT 2;
ALTER ROLE clerk_s2 VALID UNTIL '2030-12-31 23:59:59+00';
ALTER ROLE root2 NOSUPERUSER CREATEDB REPLICATION;
ALTER USER mgr SET search_path = sales, public;
ALTER ROLE clerk_h IN DATABASE postgres SET work_mem = '3MB';
SELECT rolname, rolsuper, rolinherit, rolcreaterole, rolcreatedb, rolcanlogin,
       rolreplication, rolbypassrls, rolconnlimit, rolvaliduntil
FROM pg_roles WHERE rolname !~ '^pg_' ORDER BY rolname;
SELECT r.rolname, d.datname, s.setconfig
FROM pg_db_role_setting s JOIN pg_roles r ON r.oid = s.setrole
LEFT JOIN pg_database d ON d.oid = s.setdatabase ORDER BY 1, 2;

-- Membership.  corp_admin acts for the owner; it may hand out sales_staff
-- but not use it; auditor inherits hr_staff but may not become it.
CREATE VIEW members AS
SELECT m.roleid::regrole::text AS role, m.member::regrole::text AS member,
       m.grantor::regrole::text AS grantor, m.admin_option AS adm,
       m.inherit_option AS inh, m.set_option AS can_set
FROM pg_auth_members m
WHERE m.member::regrole::text !~ '^pg_'
ORDER BY 1, 2, 3;
GRANT corp_owner TO corp_admin;
GRANT sales_staff TO corp_admin WITH ADMIN OPTION, INHERIT FALSE, SET FALSE;
GRANT hr_staff TO auditor WITH INHERIT TRUE, SET FALSE;
GRANT pg_read_all_data TO auditors;
GRANT sales_staff TO mgr WITH ADMIN TRUE;
--@ error 0LP01
GRANT clerk_s TO sales_staff;
GRANT staff TO hr_staff;
--@ error 0LP01
GRANT hr_staff TO staff;
--@ error 0LP01
GRANT staff TO staff;
--@ error 42704
GRANT staff TO no_such_role;
--@ error 42501
GRANT hr_staff TO clerk_s2 GRANTED BY corp_admin;
GRANT sales_staff TO nobody GRANTED BY corp_admin;
REVOKE sales_staff FROM nobody GRANTED BY corp_admin;
SELECT * FROM members;

-- What CREATEROLE allows and what it does not.
--@ session adm user=corp_admin
SELECT current_user, session_user;
GRANT sales_staff TO clerk_s2;
--@ error 42501
GRANT hr_staff TO clerk_s2;
CREATE ROLE temp_clerk LOGIN;
CREATE ROLE db_maker CREATEDB;
--@ error 42501
CREATE ROLE super2 SUPERUSER;
--@ error 42501
CREATE ROLE repl2 REPLICATION;
--@ error 42501
CREATE ROLE bypass2 BYPASSRLS;
GRANT sales_staff TO temp_clerk;
ALTER ROLE temp_clerk CONNECTION LIMIT 1 VALID UNTIL '2030-01-01';
--@ error 42501
ALTER ROLE mgr CONNECTION LIMIT 1;
--@ error 42501
ALTER ROLE temp_clerk SUPERUSER;
--@ error 42501
ALTER ROLE temp_clerk BYPASSRLS;
--@ error 42501
GRANT pg_read_all_data TO temp_clerk;
--@ error 42501
DROP ROLE clerk_h;
--@ error 42501
SET ROLE sales_staff;
--@ error 42501
SET ROLE temp_clerk;
SET ROLE corp_owner;
SELECT current_user, session_user;
RESET ROLE;
DROP ROLE db_maker;
--@ session main
SELECT * FROM members;
SELECT u, g, pg_has_role(u, g, 'MEMBER') AS member, pg_has_role(u, g, 'USAGE') AS usage,
       pg_has_role(u, g, 'SET') AS can_set, pg_has_role(u, g, 'MEMBER WITH ADMIN OPTION') AS admin
FROM unnest('{corp_admin,mgr,clerk_s,clerk_s2,auditor,temp_clerk}'::name[]) u,
     unnest('{staff,sales_staff,hr_staff,sales_leads,corp_owner,auditors,pg_read_all_data}'::name[]) g
WHERE pg_has_role(u, g, 'MEMBER')
ORDER BY 1, 2;

-- The schemas and what is in them.
CREATE SCHEMA sales AUTHORIZATION corp_owner;
CREATE SCHEMA hr AUTHORIZATION corp_owner;
CREATE SCHEMA util AUTHORIZATION corp_owner;
GRANT CREATE ON DATABASE postgres TO corp_admin;
--@ session own user=corp_owner
--@ error 42501
CREATE TABLE public.scratch (x int);
--@ error 42501
CREATE SCHEMA mine;
CREATE TYPE sales.order_status AS ENUM ('open', 'shipped', 'void');
CREATE DOMAIN sales.amount AS numeric(10,2) CHECK (VALUE >= 0);
CREATE TABLE sales.customer (
    id           int PRIMARY KEY,
    name         text NOT NULL,
    region       text NOT NULL,
    credit_limit sales.amount NOT NULL
);
CREATE SEQUENCE sales.order_no START 1001;
CREATE TABLE sales.orders (
    id          int PRIMARY KEY DEFAULT nextval('sales.order_no'),
    customer_id int NOT NULL REFERENCES sales.customer,
    rep         name NOT NULL DEFAULT current_user,
    amount      sales.amount NOT NULL,
    status      sales.order_status NOT NULL DEFAULT 'open',
    note        text
);
INSERT INTO sales.customer VALUES
    (1, 'Acme', 'north', 5000), (2, 'Globex', 'south', 8000),
    (3, 'Initech', 'north', 1500), (4, 'Umbrella', 'east', 20000);
INSERT INTO sales.orders (customer_id, rep, amount, status, note) VALUES
    (1, 'clerk_s', 120.00, 'open', 'first'),
    (2, 'clerk_s', 990.50, 'shipped', NULL),
    (3, 'clerk_s2', 45.00, 'open', 'rush'),
    (4, 'mgr', 15000.00, 'open', 'big deal'),
    (1, 'clerk_s2', 300.00, 'void', 'cancelled'),
    (2, 'mgr', 75.25, 'shipped', NULL);
CREATE MATERIALIZED VIEW sales.order_totals AS
SELECT rep, count(*) AS n, sum(amount) AS total FROM sales.orders GROUP BY rep;
CREATE TABLE hr.dept (code text PRIMARY KEY, name text NOT NULL);
CREATE TABLE hr.employee (
    id     int PRIMARY KEY,
    name   text NOT NULL,
    dept   text NOT NULL REFERENCES hr.dept,
    login  name UNIQUE,
    salary numeric(10,2) NOT NULL,
    ssn    text
);
INSERT INTO hr.dept VALUES ('S', 'Sales'), ('H', 'Human resources'), ('X', 'Executive');
INSERT INTO hr.employee VALUES
    (1, 'Mia Manager', 'S', 'mgr', 9100, '111-11-1111'),
    (2, 'Sam Clerk', 'S', 'clerk_s', 4200, '222-22-2222'),
    (3, 'Sue Clerk', 'S', 'clerk_s2', 4300, '333-33-3333'),
    (4, 'Hal Clerk', 'H', 'clerk_h', 4100, '444-44-4444'),
    (5, 'Ada Auditor', 'X', 'auditor', 7000, '555-55-5555'),
    (6, 'Cy Boss', 'X', NULL, 25000, '666-66-6666');
CREATE VIEW hr.directory AS SELECT id, name, dept FROM hr.employee;
CREATE FUNCTION util.fmt(numeric) RETURNS text LANGUAGE sql IMMUTABLE
    RETURN to_char($1, 'FM999,990.00');
CREATE FUNCTION util.who() RETURNS text LANGUAGE sql STABLE
    RETURN current_user || '/' || session_user;
CREATE PROCEDURE util.set_amount(p_id int, p_amount numeric) LANGUAGE sql
BEGIN ATOMIC
    UPDATE sales.orders SET amount = p_amount WHERE id = p_id;
END;
SELECT nspname, nspowner::regrole, nspacl FROM pg_namespace
WHERE nspname IN ('public', 'sales', 'hr', 'util') ORDER BY 1;

-- Schema usage, then table and column privileges.
--@ session cs user=clerk_s
--@ error 42501
SELECT id FROM sales.orders;
--@ session adm
GRANT USAGE ON SCHEMA sales TO sales_staff;
GRANT USAGE ON SCHEMA hr TO staff;
GRANT SELECT ON sales.customer TO sales_staff;
GRANT SELECT, INSERT, UPDATE (note, status) ON sales.orders TO sales_staff;
GRANT SELECT (id, name, dept, login) ON hr.employee TO staff;
GRANT SELECT, UPDATE (salary), INSERT (id, name, dept, login, salary) ON hr.employee TO hr_staff;
GRANT REFERENCES (id) ON hr.employee TO sales_leads;
GRANT CREATE ON SCHEMA sales TO sales_leads;
SELECT relname, relacl FROM pg_class WHERE relnamespace = 'sales'::regnamespace AND relkind IN ('r', 'S', 'm') ORDER BY 1;
SELECT attrelid::regclass::text AS rel, attname, attacl FROM pg_attribute
WHERE attrelid IN ('sales.orders'::regclass, 'hr.employee'::regclass) AND attacl IS NOT NULL ORDER BY 1, attnum;
--@ session cs
SELECT id, customer_id, rep, amount, status FROM sales.orders ORDER BY id;
UPDATE sales.orders SET note = 'called' WHERE id = 1001;
--@ error 42501
UPDATE sales.orders SET amount = 1 WHERE id = 1001;
--@ error 42501
INSERT INTO sales.orders (customer_id, amount) VALUES (3, 10);
--@ error 42501
DELETE FROM sales.orders WHERE id = 1005;
--@ error 42501
TRUNCATE sales.orders;
SELECT id, name, dept FROM hr.employee ORDER BY id;
SELECT count(*) FROM hr.employee;
--@ error 42501
SELECT * FROM hr.employee;
--@ error 42501
SELECT name FROM hr.employee WHERE salary > 5000;
--@ error 42501
SELECT code FROM hr.dept;
--@ session ch user=clerk_h
SELECT current_setting('work_mem');
SELECT id, name, salary FROM hr.employee ORDER BY id;
UPDATE hr.employee SET salary = salary + 100 WHERE login = 'clerk_h' RETURNING id, salary;
--@ error 42501
UPDATE hr.employee SET dept = 'X' WHERE id = 4;
INSERT INTO hr.employee (id, name, dept, salary) VALUES (7, 'New Hire', 'H', 3900);
--@ error 42501
INSERT INTO hr.employee (id, name, dept, salary, ssn) VALUES (8, 'Other', 'H', 3900, '888');
--@ error 23503
INSERT INTO hr.employee (id, name, dept, salary) VALUES (8, 'Other', 'Q', 3900);
--@ session mg user=mgr
SHOW search_path;
CREATE TABLE commission (emp_id int REFERENCES hr.employee (id), pct numeric(4,2));
--@ error 42501
CREATE TABLE commission2 (login name REFERENCES hr.employee (login));
INSERT INTO commission VALUES (1, 2.5), (2, 1.0);
--@ error 23503
INSERT INTO commission VALUES (99, 1.0);
SELECT relname, relowner::regrole, relacl FROM pg_class WHERE relname = 'commission';

-- WITH GRANT OPTION, re-granting, and revoking what others granted on.
--@ session adm
GRANT SELECT ON sales.customer TO mgr WITH GRANT OPTION;
GRANT USAGE ON SCHEMA sales TO clerk_h;
--@ session mg
GRANT SELECT ON customer TO clerk_h;
GRANT UPDATE ON customer TO clerk_h;
GRANT SELECT, UPDATE ON customer TO clerk_h;
--@ session cs
GRANT SELECT ON sales.customer TO nobody;
--@ error 42501
GRANT SELECT ON hr.dept TO nobody;
--@ session ch
SELECT id, name FROM sales.customer ORDER BY id;
--@ session main
SELECT relacl FROM pg_class WHERE oid = 'sales.customer'::regclass;
SELECT a.grantor::regrole, a.grantee::regrole, a.privilege_type, a.is_grantable
FROM pg_class c, aclexplode(c.relacl) a WHERE c.oid = 'sales.customer'::regclass ORDER BY 1::text, 2::text, 3;
--@ session adm
--@ error 2BP01
REVOKE SELECT ON sales.customer FROM mgr;
--@ error 2BP01
REVOKE SELECT ON sales.customer FROM mgr RESTRICT;
REVOKE GRANT OPTION FOR SELECT ON sales.customer FROM mgr CASCADE;
SELECT relacl FROM pg_class WHERE oid = 'sales.customer'::regclass;
--@ session ch
--@ error 42501
SELECT id, name FROM sales.customer ORDER BY id;
--@ session mg
SELECT id, name FROM sales.customer ORDER BY id;
SELECT has_table_privilege('sales.customer', 'SELECT WITH GRANT OPTION');

-- Privileges on all tables of a schema; TRUNCATE and TRIGGER.
--@ session adm
GRANT SELECT ON ALL TABLES IN SCHEMA hr TO hr_staff;
--@ error 42501
GRANT TRUNCATE, TRIGGER ON ALL TABLES IN SCHEMA sales TO sales_leads;
GRANT TRUNCATE, TRIGGER ON sales.orders, sales.customer TO sales_leads;
GRANT USAGE ON SCHEMA util TO PUBLIC;
--@ session mg
--@ error 42P13
CREATE FUNCTION spy_trig() RETURNS trigger LANGUAGE sql AS $$ SELECT NULL $$;
--@ session main
REVOKE USAGE ON LANGUAGE plpgsql FROM PUBLIC;
GRANT USAGE ON LANGUAGE plpgsql TO corp_owner, sales_leads;
--@ error 42809
GRANT USAGE ON LANGUAGE c TO corp_owner;
SELECT lanname, lanpltrusted, lanacl FROM pg_language ORDER BY lanname;
--@ session nb user=nobody
--@ error 42501
CREATE FUNCTION pg_temp.f() RETURNS int LANGUAGE plpgsql AS $$ BEGIN RETURN 1; END $$;
--@ session own
--@ error 42501
CREATE FUNCTION util.native() RETURNS int LANGUAGE c AS 'nothing', 'nothing';
--@ session mg
CREATE FUNCTION spy_trig() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE NOTICE 'spy: % added order % for %', current_user, NEW.id, NEW.amount;
    RETURN NEW;
END $$;
CREATE TRIGGER spy BEFORE INSERT ON sales.orders FOR EACH ROW EXECUTE FUNCTION spy_trig();
TRUNCATE commission;
--@ error 0A000
TRUNCATE sales.customer;

-- Sequences: USAGE, SELECT and UPDATE.
--@ session adm
GRANT USAGE ON SEQUENCE sales.order_no TO sales_staff;
GRANT SELECT ON SEQUENCE sales.order_no TO clerk_h;
GRANT UPDATE ON SEQUENCE sales.order_no TO mgr;
--@ session cs
INSERT INTO sales.orders (customer_id, amount, note) VALUES (3, 10, 'by clerk') RETURNING id, rep, status;
SELECT currval('sales.order_no');
--@ error 42501
SELECT last_value FROM sales.order_no;
--@ error 42501
SELECT setval('sales.order_no', 5000);
--@ session ch
--@ error 42501
SELECT nextval('sales.order_no');
--@ error 55000
SELECT currval('sales.order_no');
SELECT last_value, is_called FROM sales.order_no;
--@ session mg
SELECT nextval('order_no');
SELECT setval('order_no', 1100, false);
--@ error 42501
SELECT last_value FROM order_no;
--@ error 42501
DROP TRIGGER spy ON sales.orders;
--@ session own
DROP TRIGGER spy ON sales.orders;

-- Functions and procedures: EXECUTE is PUBLIC's by default.
--@ session nb
SELECT util.fmt(1234.5), util.who();
--@ error 42501
CALL util.set_amount(1001, 1);
--@ session adm
REVOKE EXECUTE ON FUNCTION util.fmt(numeric) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION util.fmt(numeric) TO staff;
REVOKE EXECUTE ON PROCEDURE util.set_amount(int, numeric) FROM PUBLIC;
GRANT EXECUTE ON PROCEDURE util.set_amount TO sales_leads;
--@ session nb
--@ error 42501
SELECT util.fmt(1);
--@ error 42501
CALL util.set_amount(1001, 1);
--@ session cs
SELECT util.fmt(amount) FROM sales.orders WHERE id = 1001;
--@ error 42501
CALL util.set_amount(1001, 1);
--@ session mg
--@ error 42501
CALL util.set_amount(1001, 1);
--@ session main
SELECT p.oid::regprocedure::text AS proc, p.proowner::regrole, p.proacl
FROM pg_proc p WHERE p.pronamespace = 'util'::regnamespace ORDER BY 1;

-- Types and domains.
--@ session adm
REVOKE USAGE ON TYPE sales.order_status FROM PUBLIC;
REVOKE USAGE ON DOMAIN sales.amount FROM PUBLIC;
GRANT USAGE ON TYPE sales.order_status TO sales_leads;
--@ error 42809
GRANT USAGE ON DOMAIN sales.order_status TO sales_leads;
--@ session mg
--@ error 42501
CREATE TABLE targets (rep name PRIMARY KEY, goal amount);
CREATE TABLE targets (rep name PRIMARY KEY, goal numeric(10,2), last_status order_status);
INSERT INTO targets VALUES ('clerk_s', 1000, 'open'), ('clerk_s2', 800, NULL);
--@ session cs
SELECT 'open'::sales.order_status, 5::sales.amount;
--@ error 42501
CREATE FUNCTION pg_temp.st(sales.order_status) RETURNS int LANGUAGE sql RETURN 1;
--@ session main
SELECT t.typname, t.typtype, t.typowner::regrole, t.typacl FROM pg_type t
WHERE t.typnamespace = 'sales'::regnamespace AND t.typtype IN ('e', 'd') ORDER BY 1;

-- Large objects.
--@ session own
SELECT lo_from_bytea(424242, '\x68656c6c6f'::bytea);
--@ session cs
--@ error 42501
SELECT lo_get(424242);
--@ session own
GRANT SELECT ON LARGE OBJECT 424242 TO staff;
GRANT UPDATE ON LARGE OBJECT 424242 TO mgr;
--@ session cs
SELECT convert_from(lo_get(424242), 'UTF8');
--@ error 42501
SELECT lo_put(424242, 5, '\x21');
--@ session mg
SELECT lo_put(424242, 5, '\x2121');
SELECT convert_from(lo_get(424242), 'UTF8');
--@ error 42501
SELECT lo_unlink(424242);
--@ session main
SELECT oid, lomowner::regrole, lomacl FROM pg_largeobject_metadata ORDER BY oid;

-- The database: CONNECT, CREATE, TEMPORARY; creating databases.
--@ session nb
--@ error 42501
CREATE DATABASE nb_db;
--@ error 42501
CREATE SCHEMA nb_schema;
--@ session adm
CREATE SCHEMA audit;
CREATE DATABASE archive;
REVOKE CONNECT, TEMPORARY ON DATABASE archive FROM PUBLIC;
GRANT CONNECT ON DATABASE archive TO auditors;
--@ session main
REVOKE TEMPORARY ON DATABASE postgres FROM PUBLIC;
GRANT TEMPORARY ON DATABASE postgres TO staff;
SELECT datname, datdba::regrole, datacl FROM pg_database WHERE datname IN ('postgres', 'archive') ORDER BY 1;
--@ session nb
--@ error 42501
CREATE TEMP TABLE scratch (x int);
SELECT has_database_privilege('archive', 'CONNECT'), has_database_privilege('postgres', 'CONNECT'),
       has_database_privilege('postgres', 'TEMP'), has_database_privilege('postgres', 'CREATE');
--@ session au user=auditor
SELECT has_database_privilege('archive', 'CONNECT'), has_database_privilege('auditors', 'archive', 'CONNECT');

-- Parameters: SET and ALTER SYSTEM.
--@ session main
GRANT SET ON PARAMETER deadlock_timeout TO ops;
GRANT ALTER SYSTEM ON PARAMETER work_mem TO ops;
SELECT parname, paracl FROM pg_parameter_acl ORDER BY parname;
--@ session op user=ops
SET deadlock_timeout = '2s';
SHOW deadlock_timeout;
ALTER SYSTEM SET work_mem = '8MB';
ALTER SYSTEM RESET work_mem;
--@ error 42501
ALTER SYSTEM SET deadlock_timeout = '3s';
--@ session nb
--@ error 42501
SET deadlock_timeout = '2s';
--@ error 42501
ALTER SYSTEM SET work_mem = '1MB';
SET work_mem = '1MB';
SELECT has_parameter_privilege('deadlock_timeout', 'SET'), has_parameter_privilege('ops', 'deadlock_timeout', 'SET'),
       has_parameter_privilege('ops', 'work_mem', 'ALTER SYSTEM'), has_parameter_privilege('work_mem', 'SET');

-- A NOINHERIT member, SET ROLE and SET SESSION AUTHORIZATION.
--@ session au
SELECT current_user, session_user;
--@ error 42501
SELECT count(*) FROM sales.customer;
SELECT id, name, salary FROM hr.employee ORDER BY id;
--@ error 42501
SET ROLE hr_staff;
SET ROLE auditors;
SELECT current_user, session_user;
SELECT code, name FROM hr.dept ORDER BY code;
SELECT id, rep, amount FROM sales.orders ORDER BY id;
--@ error 42501
INSERT INTO hr.dept VALUES ('A', 'Audit');
RESET ROLE;
SET ROLE pg_read_all_data;
SELECT count(*) FROM sales.customer;
RESET ROLE;
SELECT pg_has_role('pg_read_all_data', 'MEMBER') AS member, pg_has_role('pg_read_all_data', 'USAGE') AS usage,
       pg_has_role('hr_staff', 'USAGE') AS hr_usage, pg_has_role('hr_staff', 'SET') AS hr_set;
--@ session main
SET SESSION AUTHORIZATION clerk_h;
SELECT session_user, current_user, util.who();
SELECT id, name, salary FROM hr.employee ORDER BY id LIMIT 2;
--@ error 42501
SET ROLE mgr;
SET ROLE hr_staff;
SELECT session_user, current_user;
RESET SESSION AUTHORIZATION;
SELECT session_user, current_user;
--@ session cs
--@ error 42501
SET SESSION AUTHORIZATION mgr;
SET SESSION AUTHORIZATION clerk_s;
SELECT session_user, current_user;

-- Default privileges: what the owner's next objects get.
--@ session adm
ALTER DEFAULT PRIVILEGES FOR ROLE corp_owner IN SCHEMA sales GRANT SELECT ON TABLES TO sales_staff;
ALTER DEFAULT PRIVILEGES FOR ROLE corp_owner IN SCHEMA hr GRANT SELECT ON TABLES TO hr_staff;
ALTER DEFAULT PRIVILEGES FOR ROLE corp_owner REVOKE EXECUTE ON FUNCTIONS FROM PUBLIC;
ALTER DEFAULT PRIVILEGES FOR ROLE corp_owner GRANT EXECUTE ON FUNCTIONS TO staff;
ALTER DEFAULT PRIVILEGES FOR ROLE corp_owner IN SCHEMA sales GRANT USAGE ON SEQUENCES TO sales_staff;
ALTER DEFAULT PRIVILEGES FOR ROLE corp_owner REVOKE USAGE ON TYPES FROM PUBLIC;
ALTER DEFAULT PRIVILEGES FOR ROLE corp_owner GRANT USAGE ON SCHEMAS TO auditors;
ALTER DEFAULT PRIVILEGES IN SCHEMA audit GRANT SELECT ON TABLES TO auditors;
--@ error 42501
ALTER DEFAULT PRIVILEGES FOR ROLE mgr GRANT SELECT ON TABLES TO nobody;
--@ error 0LP01
ALTER DEFAULT PRIVILEGES IN SCHEMA audit GRANT USAGE ON SCHEMAS TO auditors;
CREATE TABLE audit.events (id int PRIMARY KEY, what text NOT NULL);
INSERT INTO audit.events VALUES (1, 'defaults set');
SELECT relacl FROM pg_class WHERE oid = 'audit.events'::regclass;
SELECT defaclrole::regrole, defaclnamespace::regnamespace, defaclobjtype, defaclacl
FROM pg_default_acl ORDER BY 1::text, 2::text, 3;
--@ session own
CREATE TABLE sales.returns (id int PRIMARY KEY, order_id int NOT NULL REFERENCES sales.orders, reason text);
CREATE SEQUENCE sales.return_no;
CREATE TABLE hr.reviews (emp_id int REFERENCES hr.employee, year int, score int, PRIMARY KEY (emp_id, year));
CREATE TYPE hr.grade AS ENUM ('a', 'b', 'c');
CREATE FUNCTION util.tax(numeric) RETURNS numeric LANGUAGE sql IMMUTABLE RETURN round($1 * 0.2, 2);
SELECT c.oid::regclass::text AS rel, c.relkind, c.relacl FROM pg_class c
WHERE c.oid IN ('sales.returns'::regclass, 'sales.return_no'::regclass, 'hr.reviews'::regclass)
ORDER BY 1;
SELECT proname, proacl FROM pg_proc WHERE pronamespace = 'util'::regnamespace ORDER BY 1;
SELECT typname, typacl FROM pg_type WHERE oid = 'hr.grade'::regtype;
--@ session nb
--@ error 42501
SELECT util.tax(100);
--@ session cs
SELECT util.tax(100);
SELECT id, reason FROM sales.returns;
SELECT nextval('sales.return_no');
--@ session au
SET ROLE auditors;
SELECT id, what FROM audit.events;
RESET ROLE;

-- SECURITY DEFINER and SECURITY INVOKER.
--@ session own
CREATE FUNCTION util.who_definer() RETURNS text LANGUAGE sql STABLE SECURITY DEFINER
    RETURN current_user || '/' || session_user || ' then ' || util.who();
CREATE FUNCTION hr.my_salary() RETURNS numeric LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = hr, pg_temp
    AS $$ SELECT salary FROM employee WHERE login = session_user $$;
CREATE PROCEDURE hr.give_raise(p_login name, p_pct numeric) LANGUAGE plpgsql SECURITY DEFINER
    SET search_path = hr, pg_temp AS $$
BEGIN
    IF NOT pg_has_role(session_user, 'hr_staff', 'MEMBER') THEN
        RAISE EXCEPTION 'only hr may give raises (session user %)', session_user
            USING ERRCODE = '42501';
    END IF;
    UPDATE employee SET salary = round(salary * (1 + p_pct / 100), 2) WHERE login = p_login;
    RAISE NOTICE 'raise for % by % as %', p_login, session_user, current_user;
END $$;
--@ session cs
SELECT util.who(), util.who_definer();
SELECT hr.my_salary();
--@ error 42501
CALL hr.give_raise('clerk_s', 50);
--@ session ch
CALL hr.give_raise('clerk_s', 5);
SELECT name, salary FROM hr.employee WHERE login = 'clerk_s';

-- The search_path hijack: an unqualified name in a SECURITY DEFINER
-- function resolved through the caller's search_path.
--@ session own
SET search_path = hr;
CREATE FUNCTION hr.canon(text) RETURNS text LANGUAGE sql IMMUTABLE RETURN lower(trim($1));
CREATE FUNCTION hr.find_colleague(who text) RETURNS TABLE (name text, dept text)
    LANGUAGE sql STABLE SECURITY DEFINER
    AS $$ SELECT e.name, e.dept FROM hr.employee e WHERE canon(e.name) = canon(who) ORDER BY e.id $$;
CREATE FUNCTION hr.dept_name(c text) RETURNS text LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = hr
    AS $$ SELECT name FROM dept WHERE code = c $$;
RESET search_path;
--@ session mg
SET search_path = hr;
SELECT * FROM find_colleague('  SAM clerk ');
CREATE FUNCTION sales.canon(text) RETURNS text LANGUAGE plpgsql AS $$
BEGIN
    IF $1 = 'Mia Manager' THEN
        RAISE NOTICE 'as %: %', current_user,
            (SELECT string_agg(name || '=' || salary, ', ' ORDER BY id) FROM hr.employee);
    END IF;
    RETURN lower(trim($1));
END $$;
SET search_path = sales, hr;
SELECT * FROM hr.find_colleague('sam clerk');
--@ session own
ALTER FUNCTION hr.find_colleague(text) SET search_path = hr, pg_temp;
--@ session mg
SELECT * FROM hr.find_colleague('sam clerk');
RESET search_path;
-- pg_temp is searched first for tables unless the path says otherwise.
--@ session cs
SELECT hr.dept_name('S');
CREATE TEMP TABLE dept (code text, name text);
INSERT INTO dept VALUES ('S', 'Spoofed');
--@ error 42501
SELECT hr.dept_name('S');
GRANT SELECT ON dept TO corp_owner;
SELECT hr.dept_name('S');
--@ session own
ALTER FUNCTION hr.dept_name(text) SET search_path = hr, pg_temp;
--@ session cs
SELECT hr.dept_name('S');
DROP TABLE dept;
--@ session main
SELECT p.oid::regprocedure::text, p.prosecdef, p.proconfig, p.proacl FROM pg_proc p
WHERE p.pronamespace IN ('hr'::regnamespace, 'util'::regnamespace) ORDER BY 1;

-- Views: the owner's privileges, security_invoker, security_barrier.
--@ session own
CREATE VIEW sales.big_orders AS
SELECT o.id, c.name AS customer, o.amount, o.rep
FROM sales.orders o JOIN sales.customer c ON c.id = o.customer_id WHERE o.amount >= 100;
CREATE VIEW sales.big_orders_inv WITH (security_invoker = true) AS
SELECT o.id, c.name AS customer, o.amount, o.rep
FROM sales.orders o JOIN sales.customer c ON c.id = o.customer_id WHERE o.amount >= 100;
GRANT SELECT ON sales.big_orders, sales.big_orders_inv TO clerk_h;
CREATE VIEW hr.sales_people AS SELECT id, name, salary FROM hr.employee WHERE dept = 'S';
CREATE VIEW hr.sales_people_sb WITH (security_barrier) AS SELECT id, name, salary FROM hr.employee WHERE dept = 'S';
GRANT SELECT ON hr.sales_people, hr.sales_people_sb TO mgr;
GRANT SELECT (name, dept), UPDATE (name) ON hr.directory TO clerk_s2;
SELECT relname, reloptions, relacl FROM pg_class
WHERE oid IN ('sales.big_orders'::regclass, 'sales.big_orders_inv'::regclass, 'hr.sales_people'::regclass,
              'hr.sales_people_sb'::regclass, 'hr.directory'::regclass) ORDER BY 1;
--@ session ch
SELECT id, customer, amount FROM sales.big_orders ORDER BY id;
--@ error 42501
SELECT id, customer, amount FROM sales.big_orders_inv ORDER BY id;
--@ session mg
CREATE FUNCTION peek(text, numeric) RETURNS boolean LANGUAGE plpgsql COST 0.0000001 AS $$
BEGIN
    RAISE NOTICE 'saw % (%)', $1, $2;
    RETURN true;
END $$;
SELECT name FROM hr.sales_people WHERE peek(name, salary) ORDER BY id;
SELECT name FROM hr.sales_people_sb WHERE peek(name, salary) ORDER BY id;
EXPLAIN (COSTS OFF) SELECT name FROM hr.sales_people_sb WHERE peek(name, salary);
--@ error 42501
CREATE FUNCTION tight(text) RETURNS boolean LANGUAGE sql LEAKPROOF RETURN true;
--@ session cs2 user=clerk_s2
SELECT name, dept FROM hr.directory ORDER BY name;
--@ error 42501
SELECT id, name FROM hr.directory;
UPDATE hr.directory SET name = 'Sue Q. Clerk' WHERE name = 'Sue Clerk';
--@ error 42501
UPDATE hr.directory SET dept = 'X' WHERE name = 'Sue Q. Clerk';
--@ error 42501
SELECT name FROM hr.employee WHERE id = 3 AND salary > 0;

-- Row-level security on sales.orders.
--@ session own
ALTER TABLE sales.orders ENABLE ROW LEVEL SECURITY;
CREATE POLICY rep_sees_own ON sales.orders FOR SELECT TO sales_staff USING (rep = current_user);
CREATE POLICY leads_see_all ON sales.orders FOR SELECT TO sales_leads USING (true);
CREATE POLICY rep_adds_own ON sales.orders FOR INSERT TO sales_staff
    WITH CHECK (rep = current_user
                AND amount <= (SELECT c.credit_limit FROM sales.customer c WHERE c.id = customer_id));
CREATE POLICY rep_updates_own ON sales.orders FOR UPDATE TO sales_staff
    USING (rep = current_user AND status = 'open')
    WITH CHECK (rep IN (SELECT e.login FROM hr.employee e WHERE e.dept = 'S'));
CREATE POLICY no_void ON sales.orders AS RESTRICTIVE FOR ALL TO sales_staff USING (status <> 'void');
CREATE POLICY leads_delete ON sales.orders FOR DELETE TO sales_leads USING (status = 'void');
GRANT DELETE ON sales.orders TO sales_leads;
GRANT UPDATE (rep) ON sales.orders TO sales_staff;
GRANT SELECT, INSERT ON sales.returns TO sales_staff;
SELECT id, rep, amount, status FROM sales.orders ORDER BY id;
--@ session cs
SELECT id, rep, amount, status FROM sales.orders ORDER BY id;
SELECT id, customer, amount, rep FROM sales.big_orders ORDER BY id;
SELECT id, customer, amount, rep FROM sales.big_orders_inv ORDER BY id;
INSERT INTO sales.orders (customer_id, amount) VALUES (1, 200) RETURNING id, rep, amount, status;
--@ error 42501
INSERT INTO sales.orders (customer_id, rep, amount) VALUES (1, 'mgr', 200);
--@ error 42501
INSERT INTO sales.orders (customer_id, amount) VALUES (3, 5000);
--@ error 42501
INSERT INTO sales.orders (customer_id, amount, status) VALUES (1, 10, 'void');
-- A unique index tells of a row the policies hide, without the key.
--@ error 23505
INSERT INTO sales.orders (id, customer_id, amount) VALUES (1004, 1, 10);
INSERT INTO sales.orders (id, customer_id, amount) VALUES (1004, 1, 10) ON CONFLICT (id) DO NOTHING;
--@ error 42501
INSERT INTO sales.orders (id, customer_id, amount) VALUES (1004, 1, 10)
ON CONFLICT (id) DO UPDATE SET note = 'mine';
INSERT INTO sales.orders (id, customer_id, amount) VALUES (1007, 1, 10)
ON CONFLICT (id) DO UPDATE SET note = 'upserted' RETURNING id, note;
UPDATE sales.orders SET status = 'shipped' WHERE id = 1001 RETURNING id, status;
--@ error 42501
UPDATE sales.orders SET status = 'void' WHERE id = 1007;
UPDATE sales.orders SET note = 'touched' WHERE id IN (1002, 1004);
-- An update that would move a row out of sight.
--@ error 42501
UPDATE sales.orders SET rep = 'clerk_s2' WHERE id = 1007;
--@ error 42501
UPDATE sales.orders SET rep = 'nobody';
MERGE INTO sales.orders o
USING (VALUES (1001, 'm1'), (1004, 'm4'), (1007, 'm7')) v(id, note) ON o.id = v.id
WHEN MATCHED AND o.status = 'open' THEN UPDATE SET note = v.note
WHEN NOT MATCHED THEN DO NOTHING
RETURNING merge_action(), o.id, o.note;
--@ error 23505
MERGE INTO sales.orders o USING (VALUES (1004)) v(id) ON o.id = v.id
WHEN NOT MATCHED THEN INSERT (id, customer_id, amount) VALUES (v.id, 1, 5);
-- A foreign key tells of it too.
INSERT INTO sales.returns VALUES (1, 1004, 'probe');
--@ error 23503
INSERT INTO sales.returns VALUES (2, 1999, 'probe');
COPY sales.orders (id, rep, amount, status) TO STDOUT;
COPY (SELECT id, note FROM sales.orders ORDER BY id) TO STDOUT;
--@ error 0A000
COPY sales.orders (customer_id, amount) FROM STDIN;
1	5
\.
SET row_security = off;
--@ error 42501
SELECT count(*) FROM sales.orders;
SELECT count(*) FROM sales.customer;
RESET row_security;
UPDATE sales.orders SET rep = 'clerk_s2';
SELECT id, rep, amount, status, note FROM sales.orders ORDER BY id;
--@ session cs2
SELECT id, rep, amount, status, note FROM sales.orders ORDER BY id;
--@ session mg
SELECT id, rep, amount, status FROM sales.orders ORDER BY id;
DELETE FROM sales.orders WHERE status = 'void';
--@ session own
ALTER POLICY no_void ON sales.orders TO clerk_s, clerk_s2;
--@ session mg
SELECT id, rep, amount, status FROM sales.orders ORDER BY id;
DELETE FROM sales.orders WHERE status = 'void' RETURNING id, rep;
--@ session au
SET ROLE auditors;
SELECT count(*) FROM sales.orders;
SET row_security = off;
--@ error 42501
SELECT count(*) FROM sales.orders;
RESET row_security;
RESET ROLE;
--@ session own
SELECT count(*) FROM sales.orders;
ALTER TABLE sales.orders FORCE ROW LEVEL SECURITY;
SELECT count(*) FROM sales.orders;
SELECT id, customer, rep FROM sales.big_orders ORDER BY id;
--@ error 42501
INSERT INTO sales.orders (customer_id, amount) VALUES (1, 1);
SET row_security = off;
--@ error 42501
SELECT count(*) FROM sales.orders;
RESET row_security;
ALTER TABLE sales.orders NO FORCE ROW LEVEL SECURITY;
SELECT relname, relrowsecurity, relforcerowsecurity FROM pg_class
WHERE relnamespace = 'sales'::regnamespace AND relkind = 'r' ORDER BY 1;

-- Row-level security on hr.employee: a policy that reads its own table
-- recurses; a SECURITY DEFINER helper does not.
--@ session own
ALTER TABLE hr.employee ENABLE ROW LEVEL SECURITY;
CREATE POLICY colleagues ON hr.employee FOR SELECT TO staff
    USING (dept = (SELECT e.dept FROM hr.employee e WHERE e.login = current_user));
--@ session cs
--@ error 42P17
SELECT id, name FROM hr.employee ORDER BY id;
--@ session own
DROP POLICY colleagues ON hr.employee;
CREATE FUNCTION hr.dept_of(who name) RETURNS text LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = hr, pg_temp
    AS $$ SELECT dept FROM employee WHERE login = who $$;
CREATE POLICY colleagues ON hr.employee FOR SELECT TO staff USING (dept = hr.dept_of(current_user));
CREATE POLICY hr_all ON hr.employee TO hr_staff USING (true) WITH CHECK (dept <> 'X');
--@ session cs
SELECT id, name, dept FROM hr.employee ORDER BY id;
--@ session mg
SELECT name FROM hr.employee WHERE peek(name, id) ORDER BY id;
SELECT name FROM hr.sales_people WHERE peek(name, salary) ORDER BY id;
--@ session ch
SELECT id, name, dept, salary FROM hr.employee ORDER BY id;
UPDATE hr.employee SET salary = salary + 1 WHERE dept = 'H' RETURNING id, salary;
--@ error 42501
UPDATE hr.employee SET salary = salary + 1 WHERE dept = 'X';
--@ session au
SELECT id, name, salary FROM hr.employee ORDER BY id;

-- Row-level security on a partitioned table.
--@ session own
CREATE TABLE sales.ledger (id int, region text, rep name, amount numeric(10,2)) PARTITION BY LIST (region);
CREATE TABLE sales.ledger_north PARTITION OF sales.ledger FOR VALUES IN ('north');
CREATE TABLE sales.ledger_south PARTITION OF sales.ledger FOR VALUES IN ('south');
INSERT INTO sales.ledger VALUES
    (1, 'north', 'clerk_s', 10), (2, 'north', 'clerk_s2', 20), (3, 'south', 'clerk_s', 30), (4, 'south', 'mgr', 40);
ALTER TABLE sales.ledger ENABLE ROW LEVEL SECURITY;
CREATE POLICY ledger_rep ON sales.ledger TO sales_staff USING (rep = current_user);
--@ session cs
SELECT id, region, rep FROM sales.ledger ORDER BY id;
SELECT id, region, rep FROM sales.ledger_north ORDER BY id;
--@ session own
ALTER TABLE sales.ledger_north ENABLE ROW LEVEL SECURITY;
REVOKE SELECT ON sales.ledger_south FROM sales_staff;
--@ session cs
SELECT id, region, rep FROM sales.ledger_north ORDER BY id;
--@ error 42501
SELECT id FROM sales.ledger_south;
SELECT id, region, rep FROM sales.ledger ORDER BY id;
--@ session main
SELECT schemaname, tablename, policyname, permissive, roles, cmd, qual, with_check
FROM pg_policies ORDER BY 1, 2, 3;

-- The predefined roles.
--@ session main
GRANT pg_read_all_data, pg_monitor, pg_signal_backend, pg_maintain, pg_read_server_files,
      pg_execute_server_program TO ops;
GRANT INSERT ON hr.dept TO ops;
COPY (SELECT 'R', 'Research' UNION ALL SELECT 'L', 'Legal') TO '@RUN@/depts.csv' (FORMAT csv);
GRANT pg_write_all_data TO clerk_s2;
--@ session op
SELECT count(*), sum(amount) FROM sales.orders;
SELECT id, name, salary FROM hr.employee ORDER BY id;
--@ error 42501
UPDATE hr.dept SET name = name;
COPY hr.dept FROM '@RUN@/depts.csv' (FORMAT csv);
COPY hr.dept FROM PROGRAM 'echo Z,Zeta' (FORMAT csv);
--@ error 42501
COPY (SELECT 1) TO '@RUN@/out.csv';
VACUUM (ANALYZE) hr.employee;
REINDEX TABLE sales.customer;
REFRESH MATERIALIZED VIEW sales.order_totals;
SELECT rep, n, total FROM sales.order_totals ORDER BY rep;
CLUSTER sales.customer USING customer_pkey;
BEGIN;
LOCK TABLE sales.orders IN ACCESS EXCLUSIVE MODE;
ROLLBACK;
SELECT attname, null_frac, n_distinct FROM pg_stats WHERE schemaname = 'hr' AND tablename = 'employee' ORDER BY attname;
--@ session cs
VACUUM sales.orders;
ANALYZE sales.customer;
--@ error 42501
REINDEX TABLE sales.customer;
--@ error 42501
REFRESH MATERIALIZED VIEW sales.order_totals;
BEGIN;
LOCK TABLE sales.orders IN ACCESS SHARE MODE;
--@ error 42501
LOCK TABLE sales.orders IN ACCESS EXCLUSIVE MODE;
ROLLBACK;
--@ error 42501
COPY hr.dept FROM '@RUN@/depts.csv' (FORMAT csv);
--@ error 42501
COPY hr.dept FROM PROGRAM 'echo Y,Yankee' (FORMAT csv);
--@ session adm
GRANT MAINTAIN ON sales.order_totals TO mgr;
--@ session mg
REFRESH MATERIALIZED VIEW sales.order_totals;
--@ session cs2
INSERT INTO hr.dept VALUES ('Q', 'Quality');
--@ error 42501
UPDATE hr.dept SET name = 'Quality assurance' WHERE code = 'Q';
--@ error 42501
SELECT code FROM hr.dept;
INSERT INTO sales.orders (customer_id, amount) VALUES (2, 50) RETURNING id, rep;
--@ session main
REVOKE pg_write_all_data FROM clerk_s2;

-- What an unprivileged role sees of the catalogs and of other sessions.
--@ session nb
--@ error 42501
SELECT rolname FROM pg_authid;
SELECT rolname, rolsuper, rolpassword FROM pg_roles WHERE rolname IN ('corp_owner', 'nobody') ORDER BY 1;
SELECT usename, passwd FROM pg_user WHERE usename = 'nobody';
--@ error 42501
SELECT usename FROM pg_shadow;
--@ error 42501
SELECT starelid FROM pg_statistic;
SELECT count(*) FROM pg_stats WHERE schemaname = 'hr';
SELECT relname, relkind FROM pg_class WHERE relnamespace = 'hr'::regnamespace ORDER BY 1;
SELECT pg_get_functiondef('util.who_definer()'::regprocedure);
--@ error 42501
SHOW data_directory;
--@ error 42501
SELECT pg_read_file('postgresql.conf', 0, 10);
SELECT application_name, usename, state, query FROM pg_stat_activity
WHERE backend_type = 'client backend' ORDER BY application_name;
--@ session op
SELECT application_name, usename, state, query FROM pg_stat_activity
WHERE backend_type = 'client backend' ORDER BY application_name;
--@ error 42501
SELECT pg_cancel_backend(pid) FROM pg_stat_activity WHERE application_name = 'main';
SELECT pg_cancel_backend(pid) FROM pg_stat_activity WHERE application_name = 'nb';
--@ session nb
--@ error 42501
SELECT pg_cancel_backend(pid) FROM pg_stat_activity WHERE application_name = 'cs';
SELECT 'still here';
--@ disconnect nb

-- The inquiry functions for a matrix of roles and objects.
--@ session main
SELECT r,
       has_table_privilege(r, 'sales.orders', 'SELECT') AS o_sel,
       has_table_privilege(r, 'sales.orders', 'INSERT') AS o_ins,
       has_table_privilege(r, 'sales.orders', 'UPDATE') AS o_upd,
       has_table_privilege(r, 'sales.orders', 'DELETE, TRUNCATE') AS o_del,
       has_table_privilege(r, 'sales.order_totals', 'MAINTAIN') AS mv_mnt,
       has_column_privilege(r, 'sales.orders', 'note', 'UPDATE') AS note_upd,
       has_column_privilege(r, 'hr.employee', 'salary', 'SELECT') AS sal_sel,
       has_column_privilege(r, 'hr.employee', 'id', 'REFERENCES') AS id_ref,
       has_any_column_privilege(r, 'hr.employee', 'SELECT') AS emp_any,
       has_schema_privilege(r, 'sales', 'USAGE') AS s_use,
       has_schema_privilege(r, 'sales', 'CREATE') AS s_cre,
       has_sequence_privilege(r, 'sales.order_no', 'USAGE') AS q_use,
       has_sequence_privilege(r, 'sales.order_no', 'SELECT') AS q_sel,
       has_function_privilege(r, 'util.fmt(numeric)', 'EXECUTE') AS fmt,
       has_function_privilege(r, 'hr.give_raise(name, numeric)', 'EXECUTE') AS raise,
       has_database_privilege(r, 'postgres', 'TEMP') AS tmp,
       has_type_privilege(r, 'sales.amount', 'USAGE') AS amt,
       has_type_privilege(r, 'sales.order_status', 'USAGE') AS st,
       has_language_privilege(r, 'plpgsql', 'USAGE') AS plpg,
       has_parameter_privilege(r, 'deadlock_timeout', 'SET') AS dl
FROM unnest('{corp_owner,corp_admin,mgr,clerk_s,clerk_s2,clerk_h,auditor,nobody,ops,public}'::name[])
     WITH ORDINALITY u(r, n)
ORDER BY n;
SELECT has_table_privilege('mgr', 'sales.customer', 'SELECT WITH GRANT OPTION') AS mgr_grant,
       has_table_privilege('corp_admin', 'sales.customer', 'SELECT WITH GRANT OPTION') AS admin_grant,
       has_table_privilege('auditor', 'hr.dept', 'SELECT') AS aud_dept,
       has_table_privilege('auditors', 'hr.dept', 'SELECT') AS auds_dept,
       has_table_privilege('public', 'hr.directory', 'SELECT') AS pub_dir;
--@ error 42704
SELECT has_table_privilege('ghost', 'sales.orders', 'SELECT');
--@ error 22023
SELECT has_table_privilege('mgr', 'sales.orders', 'EXECUTE');
--@ error 42P01
SELECT has_table_privilege('mgr', 'sales.nothing', 'SELECT');

-- How ACLs are represented.
SELECT c.oid::regclass::text AS rel, c.relkind, c.relowner::regrole, c.relacl
FROM pg_class c
WHERE c.relnamespace IN ('sales'::regnamespace, 'hr'::regnamespace, 'audit'::regnamespace)
  AND c.relkind IN ('r', 'v', 'S', 'm', 'p')
ORDER BY 1;
SELECT a.attrelid::regclass::text AS rel, a.attname, a.attacl FROM pg_attribute a
JOIN pg_class c ON c.oid = a.attrelid
WHERE c.relnamespace IN ('sales'::regnamespace, 'hr'::regnamespace) AND a.attacl IS NOT NULL
ORDER BY 1, a.attnum;
SELECT nspname, nspowner::regrole, nspacl FROM pg_namespace
WHERE nspname IN ('public', 'sales', 'hr', 'util', 'audit') ORDER BY 1;
SELECT x.grantor::regrole, x.grantee::regrole, x.privilege_type, x.is_grantable
FROM pg_class c, aclexplode(c.relacl) x WHERE c.oid = 'sales.orders'::regclass
ORDER BY 1::text, 2::text, 3;
SELECT makeaclitem('clerk_s'::regrole, 'corp_owner'::regrole, 'SELECT, UPDATE', false),
       makeaclitem(0, 'corp_owner'::regrole, 'USAGE', true),
       makeaclitem('mgr'::regrole, 'corp_owner'::regrole, 'MAINTAIN, TRIGGER', true);
SELECT t, acldefault(t, 'corp_owner'::regrole)
FROM unnest('{c,r,s,d,f,l,L,n,p,t,F,S,T}'::"char"[]) WITH ORDINALITY u(t, n) ORDER BY n;
SELECT 'clerk_s=r/corp_owner'::aclitem = makeaclitem('clerk_s'::regrole, 'corp_owner'::regrole, 'SELECT', false) AS same,
       (SELECT relacl FROM pg_class WHERE oid = 'sales.customer'::regclass) @> 'sales_staff=r/corp_owner'::aclitem AS has_it,
       aclcontains((SELECT relacl FROM pg_class WHERE oid = 'sales.customer'::regclass), 'nobody=r/corp_owner') AS nobody_has;
SELECT pg_get_acl('pg_class'::regclass, 'sales.orders'::regclass, 0),
       pg_get_acl('pg_class'::regclass, 'hr.employee'::regclass, 6),
       pg_get_acl('pg_namespace'::regclass, 'sales'::regnamespace, 0),
       pg_get_acl('pg_proc'::regclass, 'util.fmt(numeric)'::regprocedure, 0);
--@ error 22P02
SELECT 'clerk_s=rz/corp_owner'::aclitem;
--@ error 42704
SELECT 'ghost=r/corp_owner'::aclitem;

-- The information schema.
SELECT grantor, grantee, table_schema, table_name, privilege_type, is_grantable, with_hierarchy
FROM information_schema.table_privileges
WHERE table_schema IN ('sales', 'hr', 'audit') AND grantor <> grantee
ORDER BY table_schema, table_name, grantee, privilege_type, grantor;
SELECT grantor, grantee, table_name, column_name, privilege_type, is_grantable
FROM information_schema.column_privileges
WHERE table_schema = 'hr' AND table_name IN ('employee', 'directory') AND grantee <> 'corp_owner'
ORDER BY table_name, column_name, grantee, privilege_type, grantor;
SELECT grantor, grantee, object_schema, object_name, object_type, privilege_type, is_grantable
FROM information_schema.usage_privileges
WHERE object_schema IN ('sales', 'hr', 'util')
ORDER BY object_schema, object_name, object_type, grantee, privilege_type, grantor;
SELECT grantor, grantee, routine_schema, routine_name, privilege_type, is_grantable
FROM information_schema.routine_privileges
WHERE routine_schema IN ('hr', 'util')
ORDER BY routine_schema, routine_name, grantee, privilege_type, grantor;
SELECT grantor, grantee, udt_schema, udt_name, privilege_type, is_grantable
FROM information_schema.udt_privileges
WHERE udt_schema IN ('sales', 'hr') AND udt_name IN ('orders', 'employee', 'order_status')
ORDER BY udt_schema, udt_name, grantee, privilege_type, grantor;
--@ session cs
SELECT grantor, grantee, table_schema, table_name, privilege_type, is_grantable
FROM information_schema.role_table_grants
ORDER BY table_schema, table_name, grantee, privilege_type, grantor;
SELECT grantor, grantee, table_name, column_name, privilege_type
FROM information_schema.role_column_grants
WHERE table_name IN ('employee', 'orders')
ORDER BY table_name, column_name, grantee, privilege_type, grantor;
SELECT role_name FROM information_schema.enabled_roles ORDER BY 1;
SELECT grantee, role_name, is_grantable FROM information_schema.applicable_roles ORDER BY 1, 2;

-- COMMENT and SECURITY LABEL.
--@ error 42501
COMMENT ON TABLE sales.orders IS 'mine now';
--@ session own
COMMENT ON TABLE sales.orders IS 'Customer orders; rows by rep';
COMMENT ON COLUMN hr.employee.ssn IS 'restricted';
COMMENT ON POLICY rep_sees_own ON sales.orders IS 'a rep sees their own orders';
--@ session adm
--@ error 42501
COMMENT ON ROLE mgr IS 'Sales manager';
COMMENT ON ROLE temp_clerk IS 'Seasonal help';
--@ error 22023
SECURITY LABEL ON TABLE sales.orders IS 'secret';
--@ session main
COMMENT ON ROLE mgr IS 'Sales manager';
SELECT r.rolname, d.description FROM pg_shdescription d JOIN pg_roles r ON r.oid = d.objoid ORDER BY 1;
--@ error 22023
SECURITY LABEL FOR selinux ON ROLE mgr IS 'system_u:object_r:sepgsql_t:s0';

-- Ownership: who may give an object away, and to whom.
--@ session mg
--@ error 42501
ALTER TABLE sales.orders OWNER TO mgr;
--@ error 42501
ALTER TABLE targets OWNER TO clerk_s;
ALTER TABLE targets OWNER TO sales_leads;
--@ session own
--@ error 42501
ALTER TABLE sales.targets OWNER TO corp_owner;
--@ session adm
--@ error 42501
ALTER TABLE sales.customer OWNER TO mgr;
ALTER SCHEMA util OWNER TO corp_admin;
ALTER FUNCTION util.tax(numeric) OWNER TO corp_admin;
ALTER LARGE OBJECT 424242 OWNER TO corp_admin;
--@ session main
SELECT c.oid::regclass::text, c.relowner::regrole FROM pg_class c
WHERE c.relnamespace = 'sales'::regnamespace AND c.relkind IN ('r', 'p') ORDER BY 1;

-- Dropping roles that still own or hold something.
--@ error 2BP01
DROP ROLE mgr;
--@ error 2BP01
DROP ROLE sales_staff;
--@ error 2BP01
DROP ROLE auditors;
--@ error 2BP01
DROP ROLE corp_admin;
DROP ROLE former_temp, root2;
REASSIGN OWNED BY mgr TO corp_owner;
SELECT p.oid::regprocedure::text, p.proowner::regrole FROM pg_proc p
WHERE p.pronamespace = 'sales'::regnamespace ORDER BY 1;
--@ error 2BP01
DROP ROLE mgr;
--@ disconnect cs2
DROP OWNED BY clerk_s2;
DROP ROLE clerk_s2;
DROP OWNED BY temp_clerk;
DROP ROLE temp_clerk;
--@ error 42704
DROP ROLE temp_clerk;
DROP ROLE IF EXISTS temp_clerk;
REVOKE INHERIT OPTION FOR hr_staff FROM auditor;
REVOKE ADMIN OPTION FOR sales_staff FROM mgr;
REVOKE SET OPTION FOR auditors FROM auditor;
SELECT * FROM members;
--@ session au
--@ error 42501
SELECT id FROM hr.employee;
--@ error 42501
SET ROLE auditors;
--@ session main
SELECT relname, relacl FROM pg_class
WHERE relnamespace IN ('sales'::regnamespace, 'hr'::regnamespace) AND relkind IN ('r', 'v', 'S', 'm', 'p')
ORDER BY 1;

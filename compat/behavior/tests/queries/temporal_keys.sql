-- Application time: tables whose rows are facts valid over a period, kept
-- honest by temporal keys.
--
-- A company's departments and employees are recorded with the period each
-- fact held.  PRIMARY KEY and UNIQUE ... WITHOUT OVERLAPS say that a key has
-- at most one fact at any moment; FOREIGN KEY ... PERIOD says that a child
-- fact is covered, over its whole period, by the parent's facts taken
-- together.  The test loads computed data, breaks every rule once on purpose
-- (with the error and its detail compared), and asks the questions temporal
-- tables are for: as of a date, coalesced histories, gaps, temporal joins
-- and temporal aggregation.  This server has no UPDATE/DELETE FOR PORTION
-- OF; the test shows the syntax error and does the same work by hand, with a
-- writable CTE that returns old and new rows and a trigger that watches.
-- Then multiranges, partitions, inheritance, ON CONFLICT, deferred checks,
-- the same rules written as EXCLUDE constraints, and the catalog's view of
-- all of it.
--
-- Every key here is backed by a GiST index.  GiST breaks ties between
-- equally good pages at random, so the test asks only what the indexes
-- answer, never their sizes (the state probe leaves GiST sizes out too).
-- The tables are small enough that every GiST index is one leaf page, where
-- there is no tie to break.  The last statements REINDEX every GiST index
-- and ask the rebuilt ones the same questions once more.

------------------------------------------------------------------------------
-- Ranges: the values the periods are made of.
------------------------------------------------------------------------------

-- Canonical forms: a discrete range is always shown [lower, upper).
SELECT '[2020-01-01,2020-12-31]'::daterange AS closed,
       '(2019-12-31,2021-01-01)'::daterange AS open,
       '(2020-01-01,2020-01-02)'::daterange AS nothing_inside,
       daterange('2020-01-01', NULL) AS from_then_on,
       daterange(NULL, '2020-01-01', '[]') AS until_then;

SELECT r, isempty(r), lower(r), upper(r), lower_inc(r), upper_inc(r),
       lower_inf(r), upper_inf(r)
FROM (VALUES (1, '[2020-01-01,2021-01-01)'::daterange),
             (2, '[2020-01-01,)'),
             (3, '(,2020-01-01)'),
             (4, 'empty'),
             (5, '(,)')) AS v(n, r)
ORDER BY n;

-- The same for timestamps, which are continuous: no canonical form.
SELECT '[2020-01-01 09:00,2020-01-01 17:00]'::tsrange AS closed,
       '(2020-01-01 09:00,2020-01-01 09:00]'::tsrange AS empty_one,
       tsrange('2020-01-01 09:00', '2020-01-01 17:00', '(]') AS left_open;

--@ error 22000
SELECT daterange('2021-01-01', '2020-01-01');

-- The relations between two periods, each against a fixed one.
SELECT x,
       x && '[2020-03-01,2020-06-01)'::daterange AS overlaps,
       x @> '[2020-03-01,2020-06-01)'::daterange AS contains,
       x <@ '[2020-03-01,2020-06-01)'::daterange AS within,
       x -|- '[2020-03-01,2020-06-01)'::daterange AS adjacent,
       x << '[2020-03-01,2020-06-01)'::daterange AS before,
       x >> '[2020-03-01,2020-06-01)'::daterange AS after,
       x &< '[2020-03-01,2020-06-01)'::daterange AS not_past,
       x &> '[2020-03-01,2020-06-01)'::daterange AS not_before
FROM (VALUES ('[2020-01-01,2020-03-01)'::daterange),
             ('[2020-01-01,2020-04-01)'),
             ('[2020-04-01,2020-05-01)'),
             ('[2020-01-01,2021-01-01)'),
             ('[2020-06-01,2020-07-01)'),
             ('[2020-07-01,2020-08-01)'),
             ('empty')) AS v(x)
ORDER BY x;

-- Union, intersection, difference; a union with a hole needs a multirange.
SELECT '[2020-01-01,2020-04-01)'::daterange + '[2020-03-01,2020-06-01)' AS union_,
       '[2020-01-01,2020-04-01)'::daterange * '[2020-03-01,2020-06-01)' AS intersection,
       '[2020-01-01,2020-04-01)'::daterange - '[2020-03-01,2020-06-01)' AS difference,
       '[2020-01-01,2020-04-01)'::daterange * '[2020-05-01,2020-06-01)' AS disjoint,
       range_merge('[2020-01-01,2020-02-01)'::daterange, '[2020-05-01,2020-06-01)') AS merged;

--@ error 22000
SELECT '[2020-01-01,2020-04-01)'::daterange + '[2020-05-01,2020-06-01)';

--@ error 22000
SELECT '[2020-01-01,2021-01-01)'::daterange - '[2020-05-01,2020-06-01)';

SELECT multirange('[2020-01-01,2021-01-01)'::daterange) - multirange('[2020-05-01,2020-06-01)'::daterange) AS with_hole,
       '{[2020-01-01,2020-03-01), [2020-02-01,2020-04-01), [2020-06-01,2020-07-01)}'::datemultirange AS normalized,
       '{[2020-01-01,2020-03-01), [2020-06-01,2020-07-01)}'::datemultirange
           * '{[2020-02-01,2020-06-15)}'::datemultirange AS intersected,
       '{}'::datemultirange AS none,
       range_merge('{[2020-01-01,2020-03-01), [2020-06-01,2020-07-01)}'::datemultirange) AS hull;

SELECT u, lower(u), upper(u), u <@ '{[2020-01-01,2020-03-01), [2020-06-01,2020-07-01)}'::datemultirange AS inside
FROM unnest('{[2020-06-01,2020-07-01), [2020-01-01,2020-03-01), [2020-09-01,2020-09-02)}'::datemultirange) AS u
ORDER BY u;

------------------------------------------------------------------------------
-- Temporal primary keys.
------------------------------------------------------------------------------

-- A scalar column in a GiST index needs btree_gist.
--@ error 42704
CREATE TABLE departments (
    dept_id int,
    valid_at daterange,
    name text NOT NULL,
    budget numeric(10,2) NOT NULL,
    PRIMARY KEY (dept_id, valid_at WITHOUT OVERLAPS)
);

CREATE EXTENSION btree_gist;

CREATE TABLE departments (
    dept_id int,
    valid_at daterange,
    name text NOT NULL,
    budget numeric(10,2) NOT NULL,
    PRIMARY KEY (dept_id, valid_at WITHOUT OVERLAPS),
    UNIQUE (name, valid_at WITHOUT OVERLAPS)
);

-- What WITHOUT OVERLAPS will not take.
--@ error 42804
CREATE TABLE bad (id int, valid_at int, PRIMARY KEY (id, valid_at WITHOUT OVERLAPS));
--@ error 42601
CREATE TABLE bad (id int, valid_at daterange, PRIMARY KEY (valid_at WITHOUT OVERLAPS));
--@ error 42601
CREATE TABLE bad (id int, valid_at daterange, PRIMARY KEY (valid_at WITHOUT OVERLAPS, id));

-- Research has three budget periods back to back; Sales closes for a quarter
-- and reopens under a new name; Support closes; Legal opens late.
INSERT INTO departments VALUES
    (10, '[2018-01-01,2020-01-01)', 'Research', 100000),
    (10, '[2020-01-01,2022-07-01)', 'Research', 150000),
    (10, '[2022-07-01,)',           'Research', 120000),
    (20, '[2018-01-01,2021-01-01)', 'Sales', 80000),
    (20, '[2021-04-01,)',           'Sales & Marketing', 95000),
    (30, '[2019-01-01,2023-01-01)', 'Support', 60000),
    (40, '[2020-06-01,)',           'Legal', 70000);

-- Overlapping the same key: refused, naming the row it overlaps.
--@ error 23P01
INSERT INTO departments VALUES (10, '[2021-06-01,2021-07-01)', 'Research', 1);

-- Touching is not overlapping.
INSERT INTO departments VALUES (30, '[2018-07-01,2019-01-01)', 'Support', 50000);

-- The name is unique over time too: Sales was "Sales" until 2021.
--@ error 23P01
INSERT INTO departments VALUES (50, '[2020-06-01,2020-09-01)', 'Sales', 1);
INSERT INTO departments VALUES (50, '[2021-01-01,2021-04-01)', 'Sales', 1000);
DELETE FROM departments WHERE dept_id = 50;

-- No key value is NULL in a primary key, and no period is empty.
--@ error 23502
INSERT INTO departments VALUES (60, NULL, 'Nowhere', 0);
--@ error 23514
INSERT INTO departments VALUES (60, 'empty', 'Nowhere', 0);
--@ error 23514
UPDATE departments SET valid_at = '(2020-01-01,2020-01-02)' WHERE dept_id = 40;

-- An update that moves a period onto a neighbour is refused like an insert.
--@ error 23P01
UPDATE departments SET valid_at = '[2019-06-01,2022-07-01)'
WHERE dept_id = 10 AND lower(valid_at) = '2020-01-01';

SELECT dept_id, valid_at, name, budget FROM departments ORDER BY dept_id, valid_at;

------------------------------------------------------------------------------
-- Temporal foreign keys.
------------------------------------------------------------------------------

CREATE TABLE employees (
    emp_id int,
    valid_at daterange,
    name text NOT NULL,
    salary int NOT NULL,
    dept_id int NOT NULL,
    PRIMARY KEY (emp_id, valid_at WITHOUT OVERLAPS),
    FOREIGN KEY (dept_id, PERIOD valid_at) REFERENCES departments (dept_id, PERIOD valid_at)
);

-- PERIOD on one side only, and actions other than NO ACTION, are refused.
--@ error 42830
CREATE TABLE bad (d int, valid_at daterange,
    FOREIGN KEY (d, valid_at) REFERENCES departments (dept_id, PERIOD valid_at));
--@ error 42830
CREATE TABLE bad (d int, valid_at daterange,
    FOREIGN KEY (d, PERIOD valid_at) REFERENCES departments (dept_id, valid_at));
--@ error 0A000
CREATE TABLE bad (d int, valid_at daterange,
    FOREIGN KEY (d, PERIOD valid_at) REFERENCES departments (dept_id, PERIOD valid_at) ON DELETE CASCADE);
--@ error 0A000
CREATE TABLE bad (d int, valid_at daterange,
    FOREIGN KEY (d, PERIOD valid_at) REFERENCES departments (dept_id, PERIOD valid_at) ON UPDATE SET NULL);
--@ error 42804
CREATE TABLE bad (d int, valid_at tsrange,
    FOREIGN KEY (d, PERIOD valid_at) REFERENCES departments (dept_id, PERIOD valid_at));

-- Twenty-four employees in Research, each with one to three yearly salary
-- periods back to back; every fourth one is still employed.
INSERT INTO employees
SELECT e,
       daterange(hire + k * 365,
                 CASE WHEN k = e % 3 AND e % 4 = 0 THEN NULL ELSE hire + (k + 1) * 365 END),
       'emp' || e,
       40000 + e * 1000 + k * 2500,
       10
FROM generate_series(1, 24) AS e,
     LATERAL (SELECT date '2018-01-01' + (e * 47) % 900 AS hire) AS h,
     LATERAL generate_series(0, e % 3) AS k
ORDER BY e, k;

SELECT count(*), count(DISTINCT emp_id), min(lower(valid_at)), max(upper(valid_at)),
       count(*) FILTER (WHERE upper_inf(valid_at)) AS current_rows, sum(salary)
FROM employees;

SELECT emp_id, valid_at, salary FROM employees WHERE emp_id IN (3, 4, 5, 12) ORDER BY emp_id, valid_at;

-- A child period must be covered by the parent's periods taken together:
-- Research's three rows cover anything from 2018 on, Legal starts in June
-- 2020, Sales has a hole in the first quarter of 2021, Support ends.
INSERT INTO employees VALUES (101, '[2019-01-01,2023-06-01)', 'span', 50000, 10);
INSERT INTO employees VALUES (102, '[2020-06-01,2021-06-01)', 'lawyer', 90000, 40);
--@ error 23503
INSERT INTO employees VALUES (103, '[2020-05-01,2021-06-01)', 'early', 90000, 40);
--@ error 23503
INSERT INTO employees VALUES (104, '[2020-06-01,2021-06-01)', 'gap', 60000, 20);
INSERT INTO employees VALUES (104, '[2020-06-01,2021-01-01)', 'seller', 60000, 20),
                             (104, '[2021-04-01,2022-01-01)', 'seller', 62000, 20);
--@ error 23503
INSERT INTO employees VALUES (105, '[2022-01-01,)', 'forever', 45000, 30);
INSERT INTO employees VALUES (105, '[2018-07-01,2023-01-01)', 'helper', 45000, 30);
--@ error 23503
INSERT INTO employees VALUES (106, '[2020-01-01,2021-01-01)', 'ghost', 1, 99);

-- Changing the child: a longer period, or another department.
--@ error 23503
UPDATE employees SET valid_at = '[2018-01-01,2023-06-01)' WHERE emp_id = 105;
--@ error 23503
UPDATE employees SET dept_id = 20 WHERE emp_id = 102;
UPDATE employees SET dept_id = 30 WHERE emp_id = 102 RETURNING emp_id, valid_at, dept_id;

-- Changing the parent: a period still referenced may not shrink or go,
-- unless what is left still covers the children.
--@ error 23503
DELETE FROM departments WHERE dept_id = 30;
--@ error 23503
UPDATE departments SET valid_at = '[2019-01-01,2022-01-01)'
WHERE dept_id = 30 AND lower(valid_at) = '2019-01-01';
--@ error 23503
DELETE FROM departments WHERE dept_id = 20 AND lower(valid_at) = '2021-04-01';
-- Legal can lose its first months: lawyer 102 moved to Support.
UPDATE departments SET valid_at = '[2021-01-01,)' WHERE dept_id = 40
RETURNING dept_id, valid_at;
-- Splitting a referenced Research row in two, in one statement, keeps the
-- cover whole; the check runs at the end of the statement.
WITH old AS (
    DELETE FROM departments WHERE dept_id = 10 AND lower(valid_at) = '2020-01-01'
    RETURNING *)
INSERT INTO departments
SELECT dept_id, p, name, budget FROM old,
       unnest(multirange(valid_at) - multirange(daterange('2021-01-01', '2021-01-01', '[]'))) AS p
UNION ALL
SELECT dept_id, daterange('2021-01-01', '2021-01-01', '[]'), name, budget FROM old
RETURNING dept_id, valid_at, budget;
SELECT dept_id, valid_at, budget FROM departments WHERE dept_id = 10 ORDER BY valid_at;

------------------------------------------------------------------------------
-- FOR PORTION OF, by hand.
------------------------------------------------------------------------------

--@ error 42601
UPDATE employees FOR PORTION OF valid_at FROM '2021-01-01' TO '2021-07-01'
SET salary = salary + 1000 WHERE emp_id = 4;

-- A trigger that says what happens to the rows.
CREATE TABLE emp_log (n serial PRIMARY KEY, op text, emp_id int, valid_at daterange, salary int);
CREATE FUNCTION emp_log_row() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        INSERT INTO emp_log (op, emp_id, valid_at, salary)
        VALUES (TG_OP, OLD.emp_id, OLD.valid_at, OLD.salary);
        RETURN OLD;
    END IF;
    INSERT INTO emp_log (op, emp_id, valid_at, salary)
    VALUES (TG_OP, NEW.emp_id, NEW.valid_at, NEW.salary);
    RETURN NEW;
END $$;
CREATE TRIGGER emp_log_row AFTER INSERT OR UPDATE OR DELETE ON employees
FOR EACH ROW EXECUTE FUNCTION emp_log_row();

-- A raise for the first half of 2021 only: the row that covers it is cut
-- down to the portion and changed; what lay outside the portion goes back
-- in as new rows with the old values.
WITH upd AS (
    UPDATE employees SET valid_at = valid_at * '[2021-01-01,2021-07-01)', salary = salary + 1000
    WHERE emp_id = 4 AND valid_at && '[2021-01-01,2021-07-01)'
    RETURNING old.valid_at AS was, old.salary AS old_salary, new.*),
ins AS (
    INSERT INTO employees
    SELECT upd.emp_id, leftover, upd.name, upd.old_salary, upd.dept_id
    FROM upd, unnest(multirange(upd.was) - multirange('[2021-01-01,2021-07-01)'::daterange)) AS leftover
    RETURNING *)
SELECT 'updated' AS what, emp_id, valid_at, salary FROM upd
UNION ALL
SELECT 'inserted', emp_id, valid_at, salary FROM ins
ORDER BY valid_at;

SELECT emp_id, valid_at, salary FROM employees WHERE emp_id = 4 ORDER BY valid_at;
SELECT op, emp_id, valid_at, salary FROM emp_log ORDER BY n;

-- The same as a function, for any portion over several rows.
CREATE FUNCTION raise_for_portion(e int, portion daterange, amount int)
RETURNS TABLE (valid_at daterange, salary int) LANGUAGE plpgsql AS $$
DECLARE
    r employees;
    piece daterange;
BEGIN
    FOR r IN SELECT * FROM employees x WHERE x.emp_id = e AND x.valid_at && portion
             ORDER BY x.valid_at
    LOOP
        UPDATE employees x SET valid_at = r.valid_at * portion, salary = r.salary + amount
        WHERE x.emp_id = e AND x.valid_at = r.valid_at;
        FOR piece IN SELECT u FROM unnest(multirange(r.valid_at) - multirange(portion)) AS u ORDER BY u
        LOOP
            INSERT INTO employees VALUES (e, piece, r.name, r.salary, r.dept_id);
        END LOOP;
    END LOOP;
    RETURN QUERY SELECT x.valid_at, x.salary FROM employees x WHERE x.emp_id = e ORDER BY x.valid_at;
END $$;

TRUNCATE emp_log;
SELECT * FROM raise_for_portion(5, '[2019-06-01,2020-06-01)', 500);
SELECT op, emp_id, valid_at, salary FROM emp_log ORDER BY n;

-- DELETE for a portion: the row is cut down to what lies outside.
TRUNCATE emp_log;
WITH del AS (
    DELETE FROM employees WHERE emp_id = 12 AND valid_at && '[2020-03-01,2020-04-01)'
    RETURNING *),
ins AS (
    INSERT INTO employees
    SELECT del.emp_id, leftover, del.name, del.salary, del.dept_id
    FROM del, unnest(multirange(del.valid_at) - multirange('[2020-03-01,2020-04-01)'::daterange)) AS leftover
    RETURNING *)
SELECT emp_id, valid_at, salary FROM ins ORDER BY valid_at;
SELECT op, emp_id, valid_at, salary FROM emp_log ORDER BY n;
SELECT emp_id, valid_at, salary FROM employees WHERE emp_id = 12 ORDER BY valid_at;

DROP TRIGGER emp_log_row ON employees;

------------------------------------------------------------------------------
-- Temporal queries.
------------------------------------------------------------------------------

-- As of a date: one row per key at most.
SELECT emp_id, name, salary, dept_id FROM employees
WHERE valid_at @> date '2020-06-15' ORDER BY emp_id;

SELECT d.dept_id, d.name, d.budget,
       (SELECT count(*) FROM employees e WHERE e.dept_id = d.dept_id
          AND e.valid_at @> date '2021-02-01') AS staff
FROM departments d WHERE d.valid_at @> date '2021-02-01'
ORDER BY d.dept_id;

-- Coalescing: an employee's rows, period by period, merged into the spans
-- of employment, and the salary rows that touch merged when equal.
SELECT emp_id, range_agg(valid_at) AS employed, count(*) AS rows_
FROM employees WHERE emp_id IN (4, 5, 12, 104) GROUP BY emp_id ORDER BY emp_id;

SELECT emp_id, span
FROM (SELECT emp_id, range_agg(valid_at) AS m FROM employees GROUP BY emp_id) AS x,
     unnest(m) AS span
WHERE emp_id IN (4, 12, 104)
ORDER BY emp_id, span;

SELECT emp_id, salary, range_agg(valid_at) AS when_paid
FROM employees WHERE emp_id IN (4, 5, 12) GROUP BY emp_id, salary ORDER BY emp_id, salary;

-- Gaps: the times a department did not exist between its first and last day.
SELECT dept_id,
       multirange(range_merge(range_agg(valid_at))) - range_agg(valid_at) AS gaps
FROM departments GROUP BY dept_id ORDER BY dept_id;

-- Research's rows with the same budget, merged back into one row each, in
-- one statement; the employees that reference them stay covered.
WITH old AS (
    DELETE FROM departments WHERE dept_id = 10 RETURNING *),
merged AS (
    SELECT dept_id, name, budget, range_agg(valid_at) AS m FROM old GROUP BY dept_id, name, budget)
INSERT INTO departments
SELECT dept_id, span, name, budget FROM merged, unnest(m) AS span
ORDER BY span
RETURNING dept_id, valid_at, budget;

-- Employment gaps across the whole staff, as rows.
SELECT emp_id, gap
FROM (SELECT emp_id, multirange(range_merge(range_agg(valid_at))) - range_agg(valid_at) AS g
      FROM employees GROUP BY emp_id) AS x,
     unnest(g) AS gap
ORDER BY emp_id, gap;

-- range_intersect_agg: when were employees 4, 12, 104 and 105 all employed,
-- and when the first three; then the same over single ranges.
SELECT range_intersect_agg(m) AS all_four,
       range_intersect_agg(m) FILTER (WHERE emp_id <> 105) AS first_three
FROM (SELECT emp_id, range_agg(valid_at) AS m FROM employees
      WHERE emp_id IN (4, 12, 104, 105) GROUP BY emp_id) AS x;
SELECT range_intersect_agg(valid_at) AS shared, range_agg(valid_at) AS together
FROM employees WHERE emp_id IN (12, 101, 105) AND salary <> 52000;

-- A temporal join: each employee row joined to the department rows it
-- overlaps, the result valid over the intersection.
SELECT e.emp_id, e.valid_at * d.valid_at AS valid_at, e.salary, d.name, d.budget
FROM employees e JOIN departments d
  ON d.dept_id = e.dept_id AND d.valid_at && e.valid_at
WHERE e.emp_id IN (4, 101, 104)
ORDER BY e.emp_id, 2;

EXPLAIN (COSTS OFF)
SELECT e.emp_id, e.valid_at * d.valid_at AS valid_at, e.salary, d.name, d.budget
FROM employees e JOIN departments d
  ON d.dept_id = e.dept_id AND d.valid_at && e.valid_at
WHERE e.emp_id IN (4, 101, 104)
ORDER BY e.emp_id, 2;

-- Temporal aggregation: at every date where something changes, how many
-- employees and what payroll, until the next change.
WITH points AS (
    SELECT lower(valid_at) AS at FROM employees
    UNION SELECT upper(valid_at) FROM employees WHERE NOT upper_inf(valid_at)),
periods AS (
    SELECT at, lead(at) OVER (ORDER BY at) AS next FROM points)
SELECT daterange(p.at, p.next) AS period, count(e.emp_id) AS headcount,
       coalesce(sum(e.salary), 0) AS payroll
FROM periods p
LEFT JOIN employees e ON e.valid_at @> p.at
GROUP BY p.at, p.next
ORDER BY p.at;

-- Headcount per department as of the first of each year.
SELECT y, d.name, count(e.emp_id)
FROM generate_series(2018, 2024) AS y
CROSS JOIN LATERAL (SELECT make_date(y, 1, 1) AS day) AS t
JOIN departments d ON d.valid_at @> t.day
LEFT JOIN employees e ON e.dept_id = d.dept_id AND e.valid_at @> t.day
GROUP BY y, d.name
ORDER BY y, d.name;

-- The key's index answers period questions.
SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT emp_id, salary FROM employees WHERE emp_id = 7 AND valid_at @> date '2019-05-01';
SELECT emp_id, salary FROM employees WHERE emp_id = 7 AND valid_at @> date '2019-05-01';
EXPLAIN (COSTS OFF) SELECT emp_id, valid_at FROM employees WHERE valid_at && '[2022-01-01,2022-01-02)' ORDER BY emp_id;
SELECT emp_id, valid_at FROM employees WHERE valid_at && '[2022-01-01,2022-01-02)' ORDER BY emp_id;
RESET enable_seqscan;

------------------------------------------------------------------------------
-- Multiranges as the period.
------------------------------------------------------------------------------

CREATE TABLE desks (
    desk int,
    booked datemultirange,
    PRIMARY KEY (desk, booked WITHOUT OVERLAPS)
);
INSERT INTO desks VALUES
    (1, '{[2024-01-01,2024-01-08), [2024-02-01,2024-02-08)}'),
    (1, '{[2024-01-08,2024-01-15)}'),
    (2, '{[2024-01-01,2024-03-01)}');
--@ error 23P01
INSERT INTO desks VALUES (1, '{[2024-02-05,2024-02-06), [2024-05-01,2024-05-02)}');
--@ error 23514
INSERT INTO desks VALUES (3, '{}');

CREATE TABLE desk_uses (
    desk int,
    used datemultirange,
    who text,
    FOREIGN KEY (desk, PERIOD used) REFERENCES desks (desk, PERIOD booked)
);
INSERT INTO desk_uses VALUES (1, '{[2024-01-03,2024-01-12), [2024-02-02,2024-02-03)}', 'ann');
--@ error 23503
INSERT INTO desk_uses VALUES (1, '{[2024-01-20,2024-01-21)}', 'bob');
--@ error 42804
CREATE TABLE bad (desk int, used daterange,
    FOREIGN KEY (desk, PERIOD used) REFERENCES desks (desk, PERIOD booked));

SELECT desk, range_agg(r) AS all_booked, sum(upper(r) - lower(r)) AS days
FROM desks, unnest(booked) AS r GROUP BY desk ORDER BY desk;

------------------------------------------------------------------------------
-- Deferred checks.
------------------------------------------------------------------------------

-- A temporal key can be deferred; overlaps may exist until commit.
CREATE TABLE rates (
    code text,
    valid_at daterange,
    pct numeric(4,2),
    CONSTRAINT rates_pk PRIMARY KEY (code, valid_at WITHOUT OVERLAPS) DEFERRABLE INITIALLY DEFERRED
);
BEGIN;
INSERT INTO rates VALUES ('vat', '[2020-01-01,2021-01-01)', 19.00);
INSERT INTO rates VALUES ('vat', '[2020-07-01,2021-01-01)', 16.00);
UPDATE rates SET valid_at = '[2020-01-01,2020-07-01)' WHERE pct = 19.00;
COMMIT;
BEGIN;
INSERT INTO rates VALUES ('vat', '[2020-12-01,2021-06-01)', 19.00);
--@ error 23P01
COMMIT;
SELECT code, valid_at, pct FROM rates ORDER BY valid_at;

-- A deferrable key cannot be referenced.
--@ error 55000
CREATE TABLE bad (code text, valid_at daterange,
    FOREIGN KEY (code, PERIOD valid_at) REFERENCES rates (code, PERIOD valid_at));

-- A deferred temporal foreign key: the children first, the cover after.
CREATE TABLE price_lists (code text, valid_at daterange,
    PRIMARY KEY (code, valid_at WITHOUT OVERLAPS));
CREATE TABLE prices (code text, item text, valid_at daterange, amount int,
    CONSTRAINT prices_fk FOREIGN KEY (code, PERIOD valid_at)
        REFERENCES price_lists (code, PERIOD valid_at) DEFERRABLE INITIALLY IMMEDIATE);
BEGIN;
SET CONSTRAINTS prices_fk DEFERRED;
INSERT INTO prices VALUES ('summer', 'tea', '[2020-06-01,2020-09-01)', 3);
INSERT INTO price_lists VALUES ('summer', '[2020-06-01,2020-08-01)');
INSERT INTO price_lists VALUES ('summer', '[2020-08-01,2020-10-01)');
COMMIT;
BEGIN;
SET CONSTRAINTS prices_fk DEFERRED;
DELETE FROM price_lists WHERE lower(valid_at) = '2020-08-01';
--@ error 23503
SET CONSTRAINTS prices_fk IMMEDIATE;
ROLLBACK;
BEGIN;
SET CONSTRAINTS prices_fk DEFERRED;
DELETE FROM price_lists WHERE lower(valid_at) = '2020-08-01';
INSERT INTO price_lists VALUES ('summer', '[2020-08-01,2020-09-01)');
COMMIT;
SELECT p.item, p.valid_at, range_agg(l.valid_at) AS covered_by
FROM prices p JOIN price_lists l ON l.code = p.code AND l.valid_at && p.valid_at
GROUP BY p.item, p.valid_at;

-- Added to a table that has rows: checked then, or later with VALIDATE.
CREATE TABLE late (code text, valid_at daterange);
INSERT INTO late VALUES ('summer', '[2020-07-01,2020-08-15)'), ('winter', '[2020-12-01,2021-01-01)');
--@ error 23503
ALTER TABLE late ADD FOREIGN KEY (code, PERIOD valid_at) REFERENCES price_lists (code, PERIOD valid_at);
ALTER TABLE late ADD CONSTRAINT late_fk FOREIGN KEY (code, PERIOD valid_at)
    REFERENCES price_lists (code, PERIOD valid_at) NOT VALID;
--@ error 23503
ALTER TABLE late VALIDATE CONSTRAINT late_fk;
DELETE FROM late WHERE code = 'winter';
ALTER TABLE late VALIDATE CONSTRAINT late_fk;
INSERT INTO late VALUES ('summer', '[2020-08-01,2020-08-02)');
--@ error 23P01
ALTER TABLE late ADD PRIMARY KEY (code, valid_at WITHOUT OVERLAPS);
UPDATE late SET valid_at = '[2020-08-15,2020-08-16)' WHERE upper(valid_at) = '2020-08-02';
ALTER TABLE late ADD PRIMARY KEY (code, valid_at WITHOUT OVERLAPS);
--@ error 23P01
INSERT INTO late VALUES ('summer', '[2020-08-10,2020-08-20)');
SELECT code, valid_at FROM late ORDER BY valid_at;

------------------------------------------------------------------------------
-- ON CONFLICT.
------------------------------------------------------------------------------

INSERT INTO price_lists VALUES ('summer', '[2020-07-01,2020-07-02)') ON CONFLICT DO NOTHING;
INSERT INTO price_lists VALUES ('summer', '[2020-07-01,2020-07-02)')
ON CONFLICT ON CONSTRAINT price_lists_pkey DO NOTHING;
INSERT INTO price_lists VALUES ('autumn', '[2020-09-01,2020-12-01)')
ON CONFLICT ON CONSTRAINT price_lists_pkey DO NOTHING RETURNING *;
--@ error 42P10
INSERT INTO price_lists VALUES ('summer', '[2020-07-01,2020-07-02)')
ON CONFLICT (code, valid_at) DO NOTHING;
--@ error 42809
INSERT INTO price_lists VALUES ('summer', '[2020-07-01,2020-07-02)')
ON CONFLICT ON CONSTRAINT price_lists_pkey DO UPDATE SET valid_at = EXCLUDED.valid_at;
SELECT code, valid_at FROM price_lists ORDER BY code, valid_at;

------------------------------------------------------------------------------
-- Partitions and inheritance.
------------------------------------------------------------------------------

-- The partition key must be part of the key, and compared with equality.
--@ error 0A000
CREATE TABLE stays (guest int, valid_at daterange,
    PRIMARY KEY (guest, valid_at WITHOUT OVERLAPS)) PARTITION BY RANGE (valid_at);
CREATE TABLE stays (guest int, hotel text, valid_at daterange, room int,
    PRIMARY KEY (hotel, guest, valid_at WITHOUT OVERLAPS)) PARTITION BY LIST (hotel);
CREATE TABLE stays_north PARTITION OF stays FOR VALUES IN ('north');
CREATE TABLE stays_south (guest int NOT NULL, hotel text NOT NULL, valid_at daterange NOT NULL, room int);
INSERT INTO stays_south VALUES (1, 'south', '[2024-01-01,2024-01-05)', 10),
                               (1, 'south', '[2024-01-04,2024-01-06)', 11);
-- Attaching builds the key on the partition, and the overlap stops it.
--@ error 23P01
ALTER TABLE stays ATTACH PARTITION stays_south FOR VALUES IN ('south');
UPDATE stays_south SET valid_at = '[2024-01-05,2024-01-06)' WHERE room = 11;
ALTER TABLE stays ATTACH PARTITION stays_south FOR VALUES IN ('south');
INSERT INTO stays VALUES (1, 'north', '[2024-01-01,2024-01-05)', 1),
                         (2, 'north', '[2024-01-01,2024-01-05)', 2);
-- The same guest in two hotels at once is allowed: hotel is part of the key.
--@ error 23P01
INSERT INTO stays VALUES (2, 'north', '[2024-01-04,2024-01-08)', 3);
SELECT tableoid::regclass, guest, hotel, valid_at, room FROM stays ORDER BY hotel, guest, valid_at;

-- A temporal foreign key into and out of a partitioned table.
CREATE TABLE stay_charges (hotel text, guest int, valid_at daterange, amount int,
    FOREIGN KEY (hotel, guest, PERIOD valid_at) REFERENCES stays (hotel, guest, PERIOD valid_at))
    PARTITION BY LIST (hotel);
CREATE TABLE stay_charges_all PARTITION OF stay_charges DEFAULT;
INSERT INTO stay_charges VALUES ('south', 1, '[2024-01-02,2024-01-06)', 100);
--@ error 23503
INSERT INTO stay_charges VALUES ('north', 1, '[2024-01-02,2024-01-06)', 100);
--@ error 23503
DELETE FROM stays WHERE hotel = 'south' AND room = 11;
-- Detaching the partition that holds the cover is refused while referenced.
--@ error 23503
ALTER TABLE stays DETACH PARTITION stays_south;
DELETE FROM stay_charges;
ALTER TABLE stays DETACH PARTITION stays_south;
SELECT c.relname, x.conname, pg_get_constraintdef(x.oid)
FROM pg_constraint x JOIN pg_class c ON c.oid = x.conrelid
WHERE c.relname LIKE 'stay%' AND x.contype IN ('p', 'f')
ORDER BY c.relname, x.conname;

-- Inheritance: the key is the parent's alone; a child may overlap.
CREATE TABLE leases (unit int, valid_at daterange, tenant text,
    PRIMARY KEY (unit, valid_at WITHOUT OVERLAPS));
CREATE TABLE sub_leases (note text) INHERITS (leases);
INSERT INTO leases VALUES (1, '[2023-01-01,2024-01-01)', 'acme');
INSERT INTO sub_leases VALUES (1, '[2023-06-01,2023-09-01)', 'tiny', 'sublet');
INSERT INTO sub_leases VALUES (1, '[2023-07-01,2023-08-01)', 'tinier', 'sublet again');
SELECT tableoid::regclass, unit, valid_at, tenant FROM leases ORDER BY valid_at, tenant;
SELECT conrelid::regclass, conname, coninhcount, conislocal FROM pg_constraint
WHERE conrelid IN ('leases'::regclass, 'sub_leases'::regclass) ORDER BY 1, 2;
-- A reference to the parent sees only the parent's own rows.
CREATE TABLE lease_payments (unit int, valid_at daterange,
    FOREIGN KEY (unit, PERIOD valid_at) REFERENCES leases (unit, PERIOD valid_at));
INSERT INTO lease_payments VALUES (1, '[2023-02-01,2023-03-01)');
--@ error 23503
INSERT INTO lease_payments VALUES (1, '[2023-12-01,2024-02-01)');

------------------------------------------------------------------------------
-- The old way: EXCLUDE USING gist.
------------------------------------------------------------------------------

CREATE TABLE departments_x (
    dept_id int,
    valid_at daterange,
    name text,
    EXCLUDE USING gist (dept_id WITH =, valid_at WITH &&)
);
INSERT INTO departments_x SELECT dept_id, valid_at, name FROM departments;
--@ error 23P01
INSERT INTO departments_x VALUES (10, '[2021-06-01,2021-07-01)', 'Research');
-- The differences: an empty period overlaps nothing and is accepted, and
-- so is NULL; neither column is made NOT NULL.
INSERT INTO departments_x VALUES (10, 'empty', 'Research'), (10, 'empty', 'Research'),
                                 (10, NULL, 'Research'), (NULL, '[2020-01-01,2021-01-01)', 'x');
SELECT dept_id, valid_at, name FROM departments_x WHERE isempty(valid_at) OR valid_at IS NULL OR dept_id IS NULL
ORDER BY valid_at NULLS FIRST, dept_id NULLS FIRST;
SELECT attname, attnotnull FROM pg_attribute
WHERE attrelid = 'departments_x'::regclass AND attnum > 0 ORDER BY attnum;
-- Even so, a temporal foreign key can point at it.
CREATE TABLE projects_x (dept_id int, valid_at daterange,
    FOREIGN KEY (dept_id, PERIOD valid_at) REFERENCES departments_x (dept_id, PERIOD valid_at));
INSERT INTO projects_x VALUES (10, '[2019-01-01,2021-01-01)');
--@ error 23503
INSERT INTO projects_x VALUES (40, '[2019-01-01,2021-01-01)');

------------------------------------------------------------------------------
-- The catalog.
------------------------------------------------------------------------------

SELECT c.conrelid::regclass AS tab, c.conname, c.contype, c.conperiod, c.conkey, c.confkey,
       c.conexclop::regoper[] AS exclop, c.conpfeqop::regoper[] AS pfeqop,
       c.conppeqop::regoper[] AS ppeqop, c.conffeqop::regoper[] AS ffeqop,
       c.conindid::regclass AS index, c.confrelid::regclass AS ref,
       c.condeferrable, c.condeferred, c.convalidated
FROM pg_constraint c
WHERE c.conrelid IN ('departments'::regclass, 'employees'::regclass, 'desks'::regclass,
                     'desk_uses'::regclass, 'rates'::regclass, 'prices'::regclass,
                     'late'::regclass, 'departments_x'::regclass, 'projects_x'::regclass)
  AND c.contype <> 'n'
ORDER BY 1, 2;

SELECT conrelid::regclass, conname, pg_get_constraintdef(oid)
FROM pg_constraint
WHERE connamespace = 'public'::regnamespace AND contype IN ('p', 'u', 'f', 'x')
  AND conrelid <> 0
ORDER BY 1, 2;

SELECT i.indexrelid::regclass, a.amname, i.indisunique, i.indisprimary, i.indisexclusion,
       i.indnkeyatts, i.indkey, i.indclass::regclass[]::text, pg_get_indexdef(i.indexrelid)
FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid JOIN pg_am a ON a.oid = c.relam
WHERE i.indrelid IN ('departments'::regclass, 'employees'::regclass, 'desks'::regclass,
                     'departments_x'::regclass, 'stays'::regclass)
ORDER BY 1;

-- The triggers behind the foreign keys, named by their functions.
SELECT tgrelid::regclass, tgfoid::regproc, tgtype, tgdeferrable, tginitdeferred
FROM pg_trigger
WHERE tgconstraint IN (SELECT oid FROM pg_constraint
                       WHERE conname IN ('employees_dept_id_valid_at_fkey', 'prices_fk'))
ORDER BY tgrelid::regclass::text, tgfoid::regproc::text, tgtype;

------------------------------------------------------------------------------
-- After all of it, the facts once more.
------------------------------------------------------------------------------

SELECT dept_id, valid_at, name, budget FROM departments ORDER BY dept_id, valid_at;
SELECT emp_id, valid_at, salary, dept_id FROM employees
WHERE emp_id > 100 OR emp_id % 6 = 0 ORDER BY emp_id, valid_at;
SELECT count(*), sum(salary), md5(string_agg(emp_id || ' ' || valid_at || ' ' || salary, ',' ORDER BY emp_id, valid_at))
FROM employees;

-- Every key is still a key, and every reference is covered.
SELECT count(*) AS overlapping_pairs
FROM employees a JOIN employees b
  ON a.emp_id = b.emp_id AND a.valid_at && b.valid_at AND a.ctid <> b.ctid;
SELECT e.emp_id, e.valid_at
FROM employees e
WHERE NOT e.valid_at <@ (SELECT range_agg(d.valid_at) FROM departments d WHERE d.dept_id = e.dept_id)
ORDER BY 1, 2;

-- Rebuild every GiST index from the final rows, and ask them again.
SELECT c.relname
FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid JOIN pg_am a ON a.oid = c.relam
WHERE a.amname = 'gist' AND c.relkind = 'i'
ORDER BY c.relname;
DO $$
DECLARE
    r record;
BEGIN
    FOR r IN SELECT c.oid::regclass AS idx
             FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid JOIN pg_am a ON a.oid = c.relam
             WHERE a.amname = 'gist' AND c.relkind = 'i'
             ORDER BY c.relname
    LOOP
        EXECUTE format('REINDEX INDEX %s', r.idx);
    END LOOP;
END
$$;
SET enable_seqscan = off;
SET enable_bitmapscan = off;
EXPLAIN (COSTS OFF) SELECT emp_id, valid_at FROM employees WHERE valid_at @> date '2021-01-01' ORDER BY emp_id;
SELECT emp_id, valid_at FROM employees WHERE valid_at @> date '2021-01-01' ORDER BY emp_id;
SELECT dept_id, valid_at FROM departments WHERE dept_id = 20 AND valid_at && '[2020-12-01,2021-05-01)' ORDER BY valid_at;
--@ error 23P01
INSERT INTO employees VALUES (4, '[2030-01-01,2031-01-01)', 'emp4', 1, 10);

-- Double-entry bookkeeping where the database keeps the books honest.
--
-- Accounts form a tree; journal entries hold postings in several
-- currencies, converted to the base currency (EUR) at the rate of the day
-- with an explicit rounding rule per currency.  The database refuses an
-- entry that does not net to zero (a deferred constraint trigger, checked
-- at COMMIT), a posting into a closed period, overlapping fiscal periods
-- and overlapping rate validity (exclusion constraints, a temporal key),
-- and any change to a posted row: corrections are reversing entries.
-- Balances per account are kept in a table of their own, and an audit
-- that recomputes every balance from the postings must find nothing to
-- report, every time it is run: after the bulk load, after concurrent
-- postings done right (and once after one done wrong, to show what goes
-- wrong), after a crash with a batch in flight, and after the year-end
-- close.
--
-- Sessions: main (superuser, the controller), alice and bob (clerks),
-- auditor (read only).

CREATE EXTENSION btree_gist;

CREATE ROLE clerk NOLOGIN;
CREATE ROLE alice LOGIN IN ROLE clerk;
CREATE ROLE bob LOGIN IN ROLE clerk;
CREATE ROLE auditor LOGIN;

------------------------------------------------------------------------------
-- The schema.
------------------------------------------------------------------------------

CREATE TABLE currencies (
    code char(3) PRIMARY KEY,
    minor_units int NOT NULL CHECK (minor_units BETWEEN 0 AND 4),
    rounding text NOT NULL CHECK (rounding IN ('half_even', 'half_up'))
);
INSERT INTO currencies VALUES ('EUR', 2, 'half_even'), ('USD', 2, 'half_up'),
                              ('JPY', 0, 'half_up'), ('GBP', 2, 'half_even');

-- Banker's rounding, which round() does not do.
CREATE FUNCTION round_half_even(v numeric, places int) RETURNS numeric
IMMUTABLE STRICT LANGUAGE sql
RETURN round((SELECT CASE WHEN abs(s - trunc(s)) = 0.5 AND trunc(s) % 2 = 0 THEN trunc(s)
                          ELSE round(s) END
              FROM (SELECT v * power(10::numeric, places) AS s) x) / power(10::numeric, places), places);

CREATE FUNCTION round_money(v numeric, places int, rule text) RETURNS numeric
IMMUTABLE STRICT LANGUAGE sql
RETURN CASE rule WHEN 'half_even' THEN round_half_even(v, places) ELSE round(v, places) END;

SELECT x, round(x, 2) AS half_up, round_half_even(x, 2) AS half_even,
       round(x, 0) AS whole_up, round_half_even(x, 0) AS whole_even
FROM (VALUES (2.345), (2.355), (2.365), (-2.345), (2.3450001), (0.125), (0.5), (1.5), (2.5), (-0.5))
     v(x) ORDER BY x;

CREATE TABLE accounts (
    id int PRIMARY KEY,
    code text NOT NULL UNIQUE,
    name text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('asset', 'liability', 'equity', 'income', 'expense')),
    parent_id int REFERENCES accounts,
    currency char(3) REFERENCES currencies,
    UNIQUE (id, currency)
);
-- Only leaves have a currency, so only leaves can take postings.
INSERT INTO accounts VALUES
    (1, '1000', 'Assets', 'asset', NULL, NULL),
    (2, '1100', 'Cash and banks', 'asset', 1, NULL),
    (3, '1110', 'Bank EUR', 'asset', 2, 'EUR'),
    (4, '1120', 'Bank USD', 'asset', 2, 'USD'),
    (5, '1130', 'Bank JPY', 'asset', 2, 'JPY'),
    (6, '1200', 'Receivables', 'asset', 1, NULL),
    (7, '1201', 'Customer Aalto', 'asset', 6, 'EUR'),
    (8, '1202', 'Customer Bergman', 'asset', 6, 'EUR'),
    (9, '1203', 'Customer Curie', 'asset', 6, 'EUR'),
    (10, '1204', 'Customer Dahl', 'asset', 6, 'EUR'),
    (11, '1205', 'Customer Eames', 'asset', 6, 'EUR'),
    (12, '1206', 'Customer Fuller (US)', 'asset', 6, 'USD'),
    (13, '2000', 'Liabilities', 'liability', NULL, NULL),
    (14, '2100', 'Payables', 'liability', 13, 'EUR'),
    (15, '2200', 'VAT payable', 'liability', 13, 'EUR'),
    (16, '3000', 'Equity', 'equity', NULL, NULL),
    (17, '3100', 'Share capital', 'equity', 16, 'EUR'),
    (18, '3200', 'Retained earnings', 'equity', 16, 'EUR'),
    (19, '4000', 'Income', 'income', NULL, NULL),
    (20, '4100', 'Sales', 'income', 19, 'EUR'),
    (21, '4900', 'FX rounding', 'income', 19, 'EUR'),
    (22, '5000', 'Expenses', 'expense', NULL, NULL),
    (23, '5100', 'Rent', 'expense', 22, 'EUR'),
    (24, '5200', 'Salaries', 'expense', 22, 'EUR'),
    (25, '5300', 'Bank fees', 'expense', 22, 'EUR');
--@ error 23503
INSERT INTO accounts VALUES (26, '5400', 'Travel', 'expense', 99, 'EUR');

CREATE TABLE fiscal_periods (
    id int PRIMARY KEY,
    book text NOT NULL DEFAULT 'main',
    during daterange NOT NULL CHECK (NOT isempty(during)),
    closed boolean NOT NULL DEFAULT false,
    EXCLUDE USING gist (book WITH =, during WITH &&)
);
INSERT INTO fiscal_periods (id, during)
SELECT row_number() OVER (ORDER BY d), daterange(d::date, (d + interval '1 month')::date)
FROM generate_series('2025-01-01'::timestamp, '2026-01-01', '1 month') d;
--@ error 23P01
INSERT INTO fiscal_periods (id, during) VALUES (99, '[2025-06-15,2025-07-15)');
-- The tax book has periods of its own, which may overlap the main book's.
INSERT INTO fiscal_periods (id, book, during) VALUES (100, 'tax', '[2025-01-01,2026-01-01)');

CREATE TABLE exchange_rates (
    currency char(3) NOT NULL REFERENCES currencies,
    valid daterange NOT NULL,
    rate numeric(18,10) NOT NULL CHECK (rate > 0),
    PRIMARY KEY (currency, valid WITHOUT OVERLAPS)
);
INSERT INTO exchange_rates VALUES ('EUR', '[2000-01-01,)', 1);
INSERT INTO exchange_rates
SELECT c, daterange(d::date, (d + interval '1 month')::date),
       CASE c WHEN 'USD' THEN 0.9123456789 + (extract(month FROM d) - 1) * 0.0047
              WHEN 'JPY' THEN 0.0061234567 + (extract(month FROM d) - 1) * 0.0000123
              ELSE 1.1700000000 - (extract(month FROM d) - 1) * 0.0031 END
FROM unnest(ARRAY['USD', 'JPY', 'GBP']) c,
     generate_series('2025-01-01'::timestamp, '2026-01-01', '1 month') d
ORDER BY c, d;
--@ error 23P01
INSERT INTO exchange_rates VALUES ('USD', '[2025-03-15,2025-04-15)', 0.95);
--@ error 23P01
UPDATE exchange_rates SET valid = '[2025-02-01,2025-03-15)' WHERE currency = 'USD' AND valid @> '2025-02-01'::date;
-- A rate too small for the declared scale rounds to zero, which the CHECK refuses.
--@ error 23514
INSERT INTO exchange_rates VALUES ('GBP', '[2030-01-01,2030-02-01)', 0.00000000004);
SELECT currency, valid, rate FROM exchange_rates
WHERE valid @> '2025-05-20'::date OR valid @> '2026-01-31'::date ORDER BY currency, valid;

CREATE TABLE journal_entries (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    request_key text NOT NULL UNIQUE,
    entry_date date NOT NULL,
    period_id int REFERENCES fiscal_periods,
    kind text NOT NULL DEFAULT 'normal' CHECK (kind IN ('normal', 'reversal', 'closing')),
    description text NOT NULL,
    due_date date CHECK (due_date >= entry_date),
    settles bigint REFERENCES journal_entries,
    reverses bigint UNIQUE REFERENCES journal_entries,
    posted_by name NOT NULL DEFAULT current_user,
    CHECK ((kind = 'reversal') = (reverses IS NOT NULL))
);

CREATE TABLE postings (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    entry_id bigint NOT NULL REFERENCES journal_entries,
    line int NOT NULL,
    account_id int NOT NULL,
    currency char(3) NOT NULL,
    amount numeric(18,4) NOT NULL CONSTRAINT amount_not_zero CHECK (amount <> 0)
                                  CONSTRAINT amount_not_nan CHECK (amount <> 'NaN'),
    rate numeric(18,10) NOT NULL CHECK (rate > 0),
    base_amount numeric(18,4) NOT NULL,
    UNIQUE (entry_id, line),
    FOREIGN KEY (account_id, currency) REFERENCES accounts (id, currency)
);
CREATE INDEX postings_account ON postings (account_id, entry_id);

CREATE TABLE account_balances (
    account_id int NOT NULL,
    currency char(3) NOT NULL,
    balance numeric(18,4) NOT NULL,
    base_balance numeric(18,4) NOT NULL,
    postings int NOT NULL,
    PRIMARY KEY (account_id, currency),
    FOREIGN KEY (account_id, currency) REFERENCES accounts (id, currency)
);

-- The audit: every balance recomputed from the postings, compared with the
-- maintained one.  Nothing may come out of it.
CREATE VIEW balance_audit AS
SELECT coalesce(p.account_id, b.account_id) AS account_id, coalesce(p.currency, b.currency) AS currency,
       p.total AS from_postings, b.balance AS maintained, p.base_total, b.base_balance,
       p.n AS postings_counted, b.postings AS postings_maintained
FROM (SELECT account_id, currency, sum(amount) AS total, sum(base_amount) AS base_total, count(*)::int AS n
      FROM postings GROUP BY account_id, currency) p
     FULL JOIN account_balances b ON b.account_id = p.account_id AND b.currency = p.currency
WHERE p.total IS DISTINCT FROM b.balance OR p.base_total IS DISTINCT FROM b.base_balance
   OR p.n IS DISTINCT FROM b.postings;

-- An entry must net to zero in the base currency and have two postings at
-- least.  Checked when the transaction commits, so that the postings of
-- an entry can be written one by one.
CREATE FUNCTION check_entry_balanced() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    e bigint;
    s numeric;
    n int;
BEGIN
    IF TG_TABLE_NAME = 'postings' THEN
        e := NEW.entry_id;
    ELSE
        e := NEW.id;
    END IF;
    SELECT coalesce(sum(base_amount), 0), count(*) INTO s, n FROM postings WHERE entry_id = e;
    IF s <> 0 OR n < 2 THEN
        RAISE EXCEPTION 'journal entry % does not balance', e
            USING ERRCODE = 'integrity_constraint_violation',
                  DETAIL = format('%s postings, summing to %s EUR.', n, s);
    END IF;
    RETURN NULL;
END $$;
CREATE CONSTRAINT TRIGGER postings_balanced AFTER INSERT ON postings
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION check_entry_balanced();
CREATE CONSTRAINT TRIGGER entry_has_postings AFTER INSERT ON journal_entries
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION check_entry_balanced();

-- An entry goes into the open period of its date.
CREATE FUNCTION assign_period() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    p fiscal_periods;
BEGIN
    SELECT * INTO p FROM fiscal_periods WHERE book = 'main' AND during @> NEW.entry_date;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'no fiscal period for %', NEW.entry_date
            USING ERRCODE = 'object_not_in_prerequisite_state';
    END IF;
    IF p.closed THEN
        RAISE EXCEPTION 'fiscal period % is closed', p.during
            USING ERRCODE = 'object_not_in_prerequisite_state',
                  HINT = 'Post a correction in an open period.';
    END IF;
    NEW.period_id := p.id;
    RETURN NEW;
END $$;
CREATE TRIGGER assign_period BEFORE INSERT ON journal_entries FOR EACH ROW EXECUTE FUNCTION assign_period();

-- Posted rows never change.
CREATE FUNCTION append_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'the ledger is append-only: % on % refused', TG_OP, TG_TABLE_NAME
        USING HINT = 'Post a reversing entry instead.';
END $$;
CREATE TRIGGER append_only BEFORE UPDATE OR DELETE ON postings FOR EACH ROW EXECUTE FUNCTION append_only();
CREATE TRIGGER append_only BEFORE UPDATE OR DELETE ON journal_entries FOR EACH ROW EXECUTE FUNCTION append_only();

-- Posting.  Each line names an account by code and an amount in the
-- account's currency, and may bring its own rate.  The rounding difference
-- of a multi-currency entry goes to the FX rounding account.  A request
-- key that was posted before is not posted again.
CREATE FUNCTION post_entry(p_key text, p_date date, p_desc text, p_lines jsonb,
                           p_due date DEFAULT NULL, p_settles bigint DEFAULT NULL,
                           p_kind text DEFAULT 'normal', p_reverses bigint DEFAULT NULL)
RETURNS bigint LANGUAGE plpgsql AS $$
DECLARE
    eid bigint;
    l record;
    a accounts;
    c currencies;
    r numeric;
    base numeric;
    n int := 0;
    residual numeric;
BEGIN
    INSERT INTO journal_entries (request_key, entry_date, description, due_date, settles, kind, reverses)
    VALUES (p_key, p_date, p_desc, p_due, p_settles, p_kind, p_reverses)
    ON CONFLICT (request_key) DO NOTHING
    RETURNING id INTO eid;
    IF eid IS NULL THEN
        SELECT id INTO eid FROM journal_entries WHERE request_key = p_key;
        RAISE NOTICE 'request % was posted before, as entry %', p_key, eid;
        RETURN eid;
    END IF;
    FOR l IN SELECT e.line ->> 'acct' AS acct, (e.line ->> 'amt')::numeric AS amt,
                    (e.line ->> 'rate')::numeric AS rate
             FROM jsonb_array_elements(p_lines) WITH ORDINALITY AS e(line, ord) ORDER BY e.ord
    LOOP
        SELECT * INTO a FROM accounts WHERE code = l.acct;
        IF a.currency IS NULL THEN
            RAISE EXCEPTION 'account % does not take postings', l.acct USING ERRCODE = 'foreign_key_violation';
        END IF;
        SELECT * INTO c FROM currencies WHERE code = a.currency;
        IF l.amt <> round(l.amt, c.minor_units) THEN
            RAISE EXCEPTION '% has more decimals than % allows', l.amt, c.code
                USING ERRCODE = 'invalid_parameter_value';
        END IF;
        r := l.rate;
        IF r IS NULL THEN
            SELECT x.rate INTO r FROM exchange_rates x WHERE x.currency = a.currency AND x.valid @> p_date;
            IF r IS NULL THEN
                RAISE EXCEPTION 'no % rate on %', a.currency, p_date USING ERRCODE = 'no_data_found';
            END IF;
        END IF;
        base := round_money(l.amt * r, 2, c.rounding);
        n := n + 1;
        INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
        VALUES (eid, n, a.id, a.currency, l.amt, r, base);
        INSERT INTO account_balances VALUES (a.id, a.currency, l.amt, base, 1)
        ON CONFLICT (account_id, currency) DO UPDATE
        SET balance = account_balances.balance + excluded.balance,
            base_balance = account_balances.base_balance + excluded.base_balance,
            postings = account_balances.postings + 1;
    END LOOP;
    SELECT sum(base_amount) INTO residual FROM postings WHERE entry_id = eid;
    IF residual <> 0 THEN
        IF abs(residual) > 0.05 THEN
            RAISE EXCEPTION 'entry % is off by % EUR', p_key, residual USING ERRCODE = 'check_violation';
        END IF;
        n := n + 1;
        INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
        VALUES (eid, n, 21, 'EUR', -residual, 1, -residual);
        INSERT INTO account_balances VALUES (21, 'EUR', -residual, -residual, 1)
        ON CONFLICT (account_id, currency) DO UPDATE
        SET balance = account_balances.balance + excluded.balance,
            base_balance = account_balances.base_balance + excluded.base_balance,
            postings = account_balances.postings + 1;
    END IF;
    RETURN eid;
END $$;

-- A correction reverses a whole entry, at the original rates.
CREATE FUNCTION reverse_entry(p_entry bigint, p_date date, p_key text) RETURNS bigint
LANGUAGE sql
RETURN post_entry(p_key, p_date, 'Reversal of entry ' || p_entry,
                  (SELECT jsonb_agg(jsonb_build_object('acct', a.code, 'amt', -p.amount, 'rate', p.rate) ORDER BY p.line)
                   FROM postings p JOIN accounts a ON a.id = p.account_id
                   WHERE p.entry_id = p_entry AND p.account_id <> 21),
                  p_kind => 'reversal', p_reverses => p_entry);

GRANT SELECT ON ALL TABLES IN SCHEMA public TO clerk, auditor;
GRANT INSERT ON journal_entries, postings TO clerk;
GRANT INSERT, UPDATE ON account_balances TO clerk;
REVOKE EXECUTE ON FUNCTION post_entry, reverse_entry FROM PUBLIC;
GRANT EXECUTE ON FUNCTION post_entry, reverse_entry TO clerk;

------------------------------------------------------------------------------
-- Ten months of business, posted through post_entry.
------------------------------------------------------------------------------

SELECT post_entry('opening', '2025-01-01', 'Share capital paid in',
                  '[{"acct": "1110", "amt": 250000}, {"acct": "3100", "amt": -250000}]');

-- Invoices, every other day; the American customer is invoiced in USD.
SELECT count(post_entry(
           'inv-' || i, d, 'Invoice ' || i,
           CASE WHEN i % 6 = 5
                THEN jsonb_build_array(
                         jsonb_build_object('acct', '1206', 'amt', round(net * 1.2, 2)),
                         jsonb_build_object('acct', '4100', 'amt', -round(net * r.rate, 2)),
                         jsonb_build_object('acct', '2200', 'amt', -round(net * 0.2 * r.rate, 2)))
                ELSE jsonb_build_array(
                         jsonb_build_object('acct', '120' || (1 + i % 6), 'amt', net + round_half_even(net * 0.2, 2)),
                         jsonb_build_object('acct', '4100', 'amt', -net),
                         jsonb_build_object('acct', '2200', 'amt', -round_half_even(net * 0.2, 2)))
           END,
           p_due => d + 30))
FROM generate_series(1, 140) i,
     LATERAL (SELECT '2025-01-03'::date + i * 2 AS d, (100 + (i * 37) % 900 + (i % 4) * 0.25)::numeric(18,2) AS net) x,
     LATERAL (SELECT rate FROM exchange_rates WHERE currency = 'USD' AND valid @> x.d) r;

-- Four invoices in five are paid, some weeks later.
SELECT count(post_entry(
           'pay-' || substr(e.request_key, 5), e.entry_date + 20 + (substr(e.request_key, 5)::int % 25),
           'Payment of ' || e.description,
           jsonb_build_array(
               jsonb_build_object('acct', CASE p.currency WHEN 'USD' THEN '1120' ELSE '1110' END, 'amt', p.amount),
               jsonb_build_object('acct', a.code, 'amt', -p.amount)),
           p_settles => e.id))
FROM journal_entries e
     JOIN postings p ON p.entry_id = e.id AND p.line = 1
     JOIN accounts a ON a.id = p.account_id
WHERE e.request_key LIKE 'inv-%' AND substr(e.request_key, 5)::int % 5 <> 0
  AND e.entry_date + 20 + (substr(e.request_key, 5)::int % 25) < '2025-11-01';

-- Rent, salaries, a bank fee in dollars, dollars bought every quarter, and
-- a payment in yen.
SELECT count(post_entry('rent-' || m, make_date(2025, m, 1), 'Rent',
                        '[{"acct": "5100", "amt": 2500}, {"acct": "1110", "amt": -2500}]'))
FROM generate_series(1, 10) m;
SELECT count(post_entry('salaries-' || m, make_date(2025, m, 25), 'Salaries',
                        jsonb_build_array(jsonb_build_object('acct', '5200', 'amt', 12000 + m * 10),
                                          jsonb_build_object('acct', '1110', 'amt', -(12000 + m * 10)))))
FROM generate_series(1, 10) m;
SELECT count(post_entry('fee-' || m, make_date(2025, m, 28), 'Bank fee',
                        jsonb_build_array(jsonb_build_object('acct', '5300', 'amt', round(2.5 * r.rate, 2)),
                                          jsonb_build_object('acct', '1120', 'amt', -2.50))))
FROM generate_series(1, 10) m
     JOIN exchange_rates r ON r.currency = 'USD' AND r.valid @> make_date(2025, m, 28);
SELECT count(post_entry('fx-' || m, make_date(2025, m, 10), 'USD bought',
                        jsonb_build_array(jsonb_build_object('acct', '1120', 'amt', 10000 + m),
                                          jsonb_build_object('acct', '1110', 'amt', -round((10000 + m) * r.rate, 2)))))
FROM generate_series(1, 10, 3) m
     JOIN exchange_rates r ON r.currency = 'USD' AND r.valid @> make_date(2025, m, 10);
SELECT post_entry('jpy-1', '2025-05-15', 'Licence fee from Japan',
                  jsonb_build_array(jsonb_build_object('acct', '1130', 'amt', 1234567),
                                    jsonb_build_object('acct', '4100', 'amt', -round(1234567 * rate, 2))))
FROM exchange_rates WHERE currency = 'JPY' AND valid @> '2025-05-15'::date;
ANALYZE;

SELECT kind, count(*), min(entry_date), max(entry_date), min(id), max(id) FROM journal_entries
GROUP BY kind ORDER BY kind;
SELECT a.code, p.currency, count(*), sum(p.amount), sum(p.base_amount), min(p.rate), max(p.rate)
FROM postings p JOIN accounts a ON a.id = p.account_id GROUP BY a.code, p.currency ORDER BY a.code;
-- Entries with a rounding line, and what they were off by.
SELECT e.request_key, p.amount AS rounding, p2.amount AS usd, p2.rate, p2.base_amount
FROM postings p JOIN journal_entries e ON e.id = p.entry_id
     JOIN postings p2 ON p2.entry_id = e.id AND p2.line = 1
WHERE p.account_id = 21 ORDER BY e.id LIMIT 8;
SELECT count(*) AS entries_with_rounding, sum(amount) AS total_rounding FROM postings WHERE account_id = 21;
SELECT * FROM balance_audit ORDER BY account_id, currency;

------------------------------------------------------------------------------
-- What the database refuses.
------------------------------------------------------------------------------

-- An entry that does not balance is refused when its transaction commits,
-- not before: the postings of an entry are written one at a time.
--@ session alice user=alice
BEGIN;
INSERT INTO journal_entries (request_key, entry_date, description) VALUES ('manual-1', '2025-10-30', 'Office supplies')
RETURNING id, period_id, posted_by;
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
SELECT id, 1, 25, 'EUR', 84.10, 1, 84.10 FROM journal_entries WHERE request_key = 'manual-1';
SELECT e.id, count(p.id), sum(p.base_amount) FROM journal_entries e LEFT JOIN postings p ON p.entry_id = e.id
WHERE e.request_key = 'manual-1' GROUP BY e.id;
--@ error 23000
COMMIT;
SELECT count(*) FROM journal_entries WHERE request_key = 'manual-1';
-- Written completely, it commits.  The maintained balances are the
-- application's job when it writes postings itself.
BEGIN;
INSERT INTO journal_entries (request_key, entry_date, description) VALUES ('manual-1', '2025-10-30', 'Office supplies');
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
SELECT id, 1, 25, 'EUR', 84.10, 1, 84.10 FROM journal_entries WHERE request_key = 'manual-1';
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
SELECT id, 2, 3, 'EUR', -84.10, 1, -84.10 FROM journal_entries WHERE request_key = 'manual-1';
UPDATE account_balances SET balance = balance + 84.10, base_balance = base_balance + 84.10, postings = postings + 1
WHERE account_id = 25;
UPDATE account_balances SET balance = balance - 84.10, base_balance = base_balance - 84.10, postings = postings + 1
WHERE account_id = 3;
COMMIT;
-- Checked at once, on request.
BEGIN;
SET CONSTRAINTS postings_balanced IMMEDIATE;
INSERT INTO journal_entries (request_key, entry_date, description) VALUES ('manual-2', '2025-10-30', 'Half an entry');
--@ error 23000
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
SELECT id, 1, 25, 'EUR', 10, 1, 10 FROM journal_entries WHERE request_key = 'manual-2';
ROLLBACK;
-- A header without postings.
BEGIN;
INSERT INTO journal_entries (request_key, entry_date, description) VALUES ('manual-3', '2025-10-30', 'Empty');
--@ error 23000
SET CONSTRAINTS ALL IMMEDIATE;
ROLLBACK;
-- The posting function checks before writing.
--@ error 23514
SELECT post_entry('bad-1', '2025-10-30', 'Unbalanced', '[{"acct": "5300", "amt": 10}, {"acct": "1110", "amt": -9}]');
--@ error 23503
SELECT post_entry('bad-2', '2025-10-30', 'Header account', '[{"acct": "1100", "amt": 10}, {"acct": "1110", "amt": -10}]');
--@ error 22023
SELECT post_entry('bad-3', '2025-10-30', 'Half a yen', '[{"acct": "1130", "amt": 100.5}, {"acct": "4100", "amt": -0.62}]');
--@ error 55000
SELECT post_entry('bad-4', '2026-03-01', 'Too far ahead', '[{"acct": "5300", "amt": 10}, {"acct": "1110", "amt": -10}]');
-- A posting must match its account's currency.
--@ error 23503
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount) VALUES (1, 9, 3, 'USD', 1, 1, 1);
SELECT count(*) FROM journal_entries WHERE request_key LIKE 'bad-%';

-- Posting twice is harmless: the request key makes it idempotent.
--@ bind pay-55 2025-10-31
SELECT post_entry($1, $2::date, 'Payment, sent twice', '[{"acct": "1110", "amt": 1}, {"acct": "1202", "amt": -1}]');
--@ bind pay-55 2025-10-31
SELECT post_entry($1, $2::date, 'Payment, sent twice', '[{"acct": "1110", "amt": 1}, {"acct": "1202", "amt": -1}]');
INSERT INTO journal_entries (request_key, entry_date, description) VALUES ('pay-55', '2025-10-31', 'again')
ON CONFLICT (request_key) DO NOTHING RETURNING id;

-- Posted rows cannot be changed, by a clerk for want of the privilege, by
-- the superuser because of the trigger.
--@ error 42501
UPDATE postings SET amount = 0 WHERE id = 1;
--@ error 42501
DELETE FROM journal_entries WHERE request_key = 'manual-1';
--@ session main
--@ error P0001
UPDATE postings SET amount = amount + 1 WHERE entry_id = 1;
--@ error P0001
DELETE FROM journal_entries WHERE request_key = 'manual-1';
--@ error 23514
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount) VALUES (1, 9, 3, 'EUR', 'NaN', 1, 0);
--@ error 22003
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
VALUES (1, 9, 3, 'EUR', 123456789012345.5, 1, 0);
--@ error 22003
SELECT post_entry('bad-5', '2025-10-30', 'Too much', '[{"acct": "5300", "amt": 99999999999999.99}, {"acct": "1110", "amt": -99999999999999.99}, {"acct": "1110", "amt": -1}]');

-- A correction: invoice 7 was wrong; it is reversed and invoiced again.
--@ session alice user=alice
SELECT e.id, e.request_key, p.line, a.code, p.amount, p.rate, p.base_amount
FROM journal_entries e JOIN postings p ON p.entry_id = e.id JOIN accounts a ON a.id = p.account_id
WHERE e.request_key IN ('inv-5', 'inv-7') ORDER BY e.id, p.line;
SELECT reverse_entry((SELECT id FROM journal_entries WHERE request_key = 'inv-7'), '2025-10-31', 'rev-inv-7');
SELECT reverse_entry((SELECT id FROM journal_entries WHERE request_key = 'inv-5'), '2025-10-31', 'rev-inv-5');
--@ error 23505
SELECT reverse_entry((SELECT id FROM journal_entries WHERE request_key = 'inv-7'), '2025-10-31', 'rev-inv-7-again');
SELECT post_entry('inv-7b', '2025-10-31', 'Invoice 7, corrected',
                  '[{"acct": "1202", "amt": 400.20}, {"acct": "4100", "amt": -333.50}, {"acct": "2200", "amt": -66.70}]',
                  p_due => '2025-11-30');
SELECT e.request_key, e.kind, e.reverses, a.code, p.amount, p.rate, p.base_amount
FROM journal_entries e JOIN postings p ON p.entry_id = e.id JOIN accounts a ON a.id = p.account_id
WHERE e.request_key IN ('inv-7', 'rev-inv-7', 'inv-7b', 'inv-5', 'rev-inv-5') ORDER BY e.id, p.line;
SELECT sum(base_amount) FILTER (WHERE e.request_key IN ('inv-5', 'rev-inv-5')) AS inv5_net,
       sum(base_amount) FILTER (WHERE e.request_key IN ('inv-7', 'rev-inv-7')) AS inv7_net
FROM postings p JOIN journal_entries e ON e.id = p.entry_id WHERE p.account_id = 21 OR p.line < 9;

-- The first half-year is closed.
--@ session main
UPDATE fiscal_periods SET closed = true WHERE book = 'main' AND upper(during) <= '2025-07-01'
RETURNING id, during;
--@ session alice user=alice
--@ error 55000
SELECT post_entry('late-1', '2025-06-30', 'Late invoice', '[{"acct": "1201", "amt": 12}, {"acct": "4100", "amt": -12}]');
SELECT post_entry('late-1', '2025-07-01', 'Late invoice', '[{"acct": "1201", "amt": 12}, {"acct": "4100", "amt": -12}]')
    IS NOT NULL AS posted;
--@ error 42501
UPDATE fiscal_periods SET closed = false;

SELECT * FROM balance_audit ORDER BY account_id, currency;

------------------------------------------------------------------------------
-- Two clerks, one bank account.
------------------------------------------------------------------------------

-- Each clerk records a cash sale by hand: the entry, its postings, and the
-- new balances.  The application reads the bank balance, adds, and writes
-- the sum back; what it read is kept in a session setting, as a client
-- would keep it in a variable.
-- First, at READ COMMITTED with nothing else: an update is lost.
--@ session alice
BEGIN;
INSERT INTO journal_entries (request_key, entry_date, description) VALUES ('cash-a1', '2025-11-03', 'Cash sale');
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
SELECT id, l, acct, 'EUR', amt, 1, amt FROM journal_entries,
       (VALUES (1, 3, 40.00), (2, 20, -40.00)) v(l, acct, amt) WHERE request_key = 'cash-a1';
SELECT set_config('app.bank', balance::text, false), postings FROM account_balances WHERE account_id = 3;
--@ session bob user=bob
BEGIN;
INSERT INTO journal_entries (request_key, entry_date, description) VALUES ('cash-b1', '2025-11-03', 'Cash sale');
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
SELECT id, l, acct, 'EUR', amt, 1, amt FROM journal_entries,
       (VALUES (1, 3, 25.00), (2, 20, -25.00)) v(l, acct, amt) WHERE request_key = 'cash-b1';
SELECT set_config('app.bank', balance::text, false), postings FROM account_balances WHERE account_id = 3;
--@ session alice
UPDATE account_balances SET balance = current_setting('app.bank')::numeric + 40,
       base_balance = current_setting('app.bank')::numeric + 40, postings = postings + 1
WHERE account_id = 3 RETURNING balance;
UPDATE account_balances SET balance = balance - 40, base_balance = base_balance - 40, postings = postings + 1
WHERE account_id = 20;
COMMIT;
--@ session bob
UPDATE account_balances SET balance = current_setting('app.bank')::numeric + 25,
       base_balance = current_setting('app.bank')::numeric + 25, postings = postings + 1
WHERE account_id = 3 RETURNING balance;
UPDATE account_balances SET balance = balance - 25, base_balance = base_balance - 25, postings = postings + 1
WHERE account_id = 20;
COMMIT;
-- Alice's 40 are gone from the balance, though not from the postings.
--@ session auditor user=auditor
SELECT * FROM balance_audit ORDER BY account_id, currency;
--@ session main
UPDATE account_balances b SET balance = p.total, base_balance = p.base_total, postings = p.n
FROM (SELECT account_id, currency, sum(amount) AS total, sum(base_amount) AS base_total, count(*) AS n
      FROM postings GROUP BY 1, 2) p
WHERE p.account_id = b.account_id AND p.currency = b.currency
  AND (b.balance, b.postings) IS DISTINCT FROM (p.total, p.n)
RETURNING b.account_id, b.balance, b.postings;
SELECT * FROM balance_audit ORDER BY account_id, currency;

-- SELECT ... FOR UPDATE: the second reader waits for the first writer.
--@ session alice
BEGIN;
INSERT INTO journal_entries (request_key, entry_date, description) VALUES ('cash-a2', '2025-11-04', 'Cash sale');
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
SELECT id, l, acct, 'EUR', amt, 1, amt FROM journal_entries,
       (VALUES (1, 3, 41.00), (2, 20, -41.00)) v(l, acct, amt) WHERE request_key = 'cash-a2';
SELECT set_config('app.bank', balance::text, false), postings FROM account_balances WHERE account_id = 3 FOR UPDATE;
--@ session bob
BEGIN;
INSERT INTO journal_entries (request_key, entry_date, description) VALUES ('cash-b2', '2025-11-04', 'Cash sale');
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
SELECT id, l, acct, 'EUR', amt, 1, amt FROM journal_entries,
       (VALUES (1, 3, 26.00), (2, 20, -26.00)) v(l, acct, amt) WHERE request_key = 'cash-b2';
--@ async
SELECT set_config('app.bank', balance::text, false), postings FROM account_balances WHERE account_id = 3 FOR UPDATE;
--@ session main
SELECT a.application_name, l.locktype, l.mode, l.granted
FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
WHERE a.application_name IN ('alice', 'bob') AND l.locktype = 'transactionid' AND NOT l.granted;
--@ session alice
UPDATE account_balances SET balance = current_setting('app.bank')::numeric + 41,
       base_balance = current_setting('app.bank')::numeric + 41, postings = postings + 1
WHERE account_id = 3;
UPDATE account_balances SET balance = balance - 41, base_balance = base_balance - 41, postings = postings + 1
WHERE account_id = 20;
COMMIT;
--@ await bob
--@ session bob
UPDATE account_balances SET balance = current_setting('app.bank')::numeric + 26,
       base_balance = current_setting('app.bank')::numeric + 26, postings = postings + 1
WHERE account_id = 3 RETURNING balance;
UPDATE account_balances SET balance = balance - 26, base_balance = base_balance - 26, postings = postings + 1
WHERE account_id = 20;
COMMIT;
--@ session auditor
SELECT * FROM balance_audit ORDER BY account_id, currency;

-- SERIALIZABLE: both read; the second writer fails and retries.
--@ session alice
BEGIN ISOLATION LEVEL SERIALIZABLE;
INSERT INTO journal_entries (request_key, entry_date, description) VALUES ('cash-a3', '2025-11-05', 'Cash sale');
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
SELECT id, l, acct, 'EUR', amt, 1, amt FROM journal_entries,
       (VALUES (1, 3, 42.00), (2, 20, -42.00)) v(l, acct, amt) WHERE request_key = 'cash-a3';
SELECT set_config('app.bank', balance::text, false), postings FROM account_balances WHERE account_id = 3;
--@ session bob
BEGIN ISOLATION LEVEL SERIALIZABLE;
INSERT INTO journal_entries (request_key, entry_date, description) VALUES ('cash-b3', '2025-11-05', 'Cash sale');
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
SELECT id, l, acct, 'EUR', amt, 1, amt FROM journal_entries,
       (VALUES (1, 3, 27.00), (2, 20, -27.00)) v(l, acct, amt) WHERE request_key = 'cash-b3';
SELECT set_config('app.bank', balance::text, false), postings FROM account_balances WHERE account_id = 3;
--@ session alice
UPDATE account_balances SET balance = current_setting('app.bank')::numeric + 42,
       base_balance = current_setting('app.bank')::numeric + 42, postings = postings + 1
WHERE account_id = 3;
UPDATE account_balances SET balance = balance - 42, base_balance = base_balance - 42, postings = postings + 1
WHERE account_id = 20;
--@ session bob
--@ async
--@ error 40001
UPDATE account_balances SET balance = current_setting('app.bank')::numeric + 27,
       base_balance = current_setting('app.bank')::numeric + 27, postings = postings + 1
WHERE account_id = 3;
--@ session alice
COMMIT;
--@ await bob
--@ session bob
ROLLBACK;
BEGIN ISOLATION LEVEL SERIALIZABLE;
INSERT INTO journal_entries (request_key, entry_date, description) VALUES ('cash-b3', '2025-11-05', 'Cash sale');
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
SELECT id, l, acct, 'EUR', amt, 1, amt FROM journal_entries,
       (VALUES (1, 3, 27.00), (2, 20, -27.00)) v(l, acct, amt) WHERE request_key = 'cash-b3';
SELECT set_config('app.bank', balance::text, false), postings FROM account_balances WHERE account_id = 3;
UPDATE account_balances SET balance = current_setting('app.bank')::numeric + 27,
       base_balance = current_setting('app.bank')::numeric + 27, postings = postings + 1
WHERE account_id = 3;
UPDATE account_balances SET balance = balance - 27, base_balance = base_balance - 27, postings = postings + 1
WHERE account_id = 20;
COMMIT;
--@ session auditor
SELECT * FROM balance_audit ORDER BY account_id, currency;

-- Advisory locks: the clerks agree to take the account's lock first.
--@ session alice
BEGIN;
SELECT pg_advisory_xact_lock(3);
INSERT INTO journal_entries (request_key, entry_date, description) VALUES ('cash-a4', '2025-11-06', 'Cash sale');
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
SELECT id, l, acct, 'EUR', amt, 1, amt FROM journal_entries,
       (VALUES (1, 3, 43.00), (2, 20, -43.00)) v(l, acct, amt) WHERE request_key = 'cash-a4';
SELECT set_config('app.bank', balance::text, false), postings FROM account_balances WHERE account_id = 3;
--@ session bob
BEGIN;
--@ async
SELECT pg_advisory_xact_lock(3);
--@ session main
SELECT a.application_name, l.locktype, l.objid, l.mode, l.granted
FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
WHERE a.application_name IN ('alice', 'bob') AND l.locktype = 'advisory'
ORDER BY a.application_name;
--@ session alice
UPDATE account_balances SET balance = current_setting('app.bank')::numeric + 43,
       base_balance = current_setting('app.bank')::numeric + 43, postings = postings + 1
WHERE account_id = 3;
UPDATE account_balances SET balance = balance - 43, base_balance = base_balance - 43, postings = postings + 1
WHERE account_id = 20;
COMMIT;
--@ await bob
--@ session bob
INSERT INTO journal_entries (request_key, entry_date, description) VALUES ('cash-b4', '2025-11-06', 'Cash sale');
INSERT INTO postings (entry_id, line, account_id, currency, amount, rate, base_amount)
SELECT id, l, acct, 'EUR', amt, 1, amt FROM journal_entries,
       (VALUES (1, 3, 28.00), (2, 20, -28.00)) v(l, acct, amt) WHERE request_key = 'cash-b4';
SELECT set_config('app.bank', balance::text, false), postings FROM account_balances WHERE account_id = 3;
UPDATE account_balances SET balance = current_setting('app.bank')::numeric + 28,
       base_balance = current_setting('app.bank')::numeric + 28, postings = postings + 1
WHERE account_id = 3 RETURNING balance;
UPDATE account_balances SET balance = balance - 28, base_balance = base_balance - 28, postings = postings + 1
WHERE account_id = 20;
COMMIT;
--@ session auditor
SELECT * FROM balance_audit ORDER BY account_id, currency;
SELECT request_key, posted_by, p.amount FROM journal_entries e JOIN postings p ON p.entry_id = e.id AND p.line = 1
WHERE request_key LIKE 'cash-%' ORDER BY e.id;

------------------------------------------------------------------------------
-- Batches: a procedure that commits after each batch, with a savepoint
-- around each transfer so that one bad transfer does not spoil its batch.
------------------------------------------------------------------------------

--@ session main
CREATE TABLE staged_transfers (
    id int PRIMARY KEY,
    batch int NOT NULL,
    request_key text NOT NULL,
    entry_date date NOT NULL,
    debit text NOT NULL,
    credit text NOT NULL,
    amount numeric NOT NULL,
    status text NOT NULL DEFAULT 'new',
    error text
);
CREATE TABLE batch_log (batch int PRIMARY KEY, posted int, rejected int, duplicates int);
GRANT SELECT, UPDATE ON staged_transfers TO clerk;
GRANT SELECT, INSERT ON batch_log TO clerk;
GRANT SELECT ON staged_transfers, batch_log TO auditor;
COPY staged_transfers (id, batch, request_key, entry_date, debit, credit, amount) FROM STDIN;
1	1	tr-1	2025-11-10	5100	1110	2500
2	1	tr-2	2025-11-10	5300	1110	12.75
3	1	tr-3	2025-03-10	5300	1110	1.00
4	1	tr-4	2025-11-10	5300	9999	3.00
5	2	tr-5	2025-11-11	1110	1201	800
6	2	tr-1	2025-11-11	5100	1110	2500
7	2	tr-7	2025-11-11	1130	4100	0.5
8	2	tr-8	2025-11-11	5300	1110	1e15
9	3	tr-9	2025-11-12	1110	1203	123.45
10	3	tr-10	2025-11-12	5200	1110	0
\.

CREATE PROCEDURE run_batches() LANGUAGE plpgsql AS $$
DECLARE
    b int;
    t record;
BEGIN
    FOR b IN SELECT DISTINCT batch FROM staged_transfers WHERE status = 'new' ORDER BY batch LOOP
        FOR t IN SELECT * FROM staged_transfers WHERE batch = b AND status = 'new' ORDER BY id LOOP
            IF EXISTS (SELECT 1 FROM journal_entries WHERE request_key = t.request_key) THEN
                UPDATE staged_transfers SET status = 'duplicate' WHERE id = t.id;
                CONTINUE;
            END IF;
            BEGIN
                PERFORM post_entry(t.request_key, t.entry_date, 'Transfer ' || t.id,
                                   jsonb_build_array(jsonb_build_object('acct', t.debit, 'amt', t.amount),
                                                     jsonb_build_object('acct', t.credit, 'amt', -t.amount)));
                UPDATE staged_transfers SET status = 'posted' WHERE id = t.id;
            EXCEPTION WHEN OTHERS THEN
                UPDATE staged_transfers SET status = 'rejected', error = SQLSTATE || ' ' || SQLERRM WHERE id = t.id;
            END;
        END LOOP;
        INSERT INTO batch_log
        SELECT b, count(*) FILTER (WHERE status = 'posted'), count(*) FILTER (WHERE status = 'rejected'),
               count(*) FILTER (WHERE status = 'duplicate')
        FROM staged_transfers WHERE batch = b;
        COMMIT;
    END LOOP;
END $$;
GRANT EXECUTE ON PROCEDURE run_batches TO clerk;

--@ session alice
BEGIN;
--@ error 2D000
CALL run_batches();
ROLLBACK;
CALL run_batches();
SELECT id, batch, request_key, status, error FROM staged_transfers ORDER BY id;
SELECT * FROM batch_log ORDER BY batch;
CALL run_batches();
SELECT xmin = (SELECT xmin FROM batch_log WHERE batch = 1) AS same_transaction, batch
FROM batch_log ORDER BY batch;
--@ session auditor
SELECT * FROM balance_audit ORDER BY account_id, currency;

------------------------------------------------------------------------------
-- A crash with a batch in flight.
------------------------------------------------------------------------------

--@ session alice
BEGIN;
SELECT post_entry('nov-' || g, '2025-11-14', 'Supplier invoice ' || g,
                  jsonb_build_array(jsonb_build_object('acct', '5300', 'amt', 10 * g),
                                    jsonb_build_object('acct', '2100', 'amt', -10 * g)))
FROM generate_series(1, 3) g;
SELECT count(*), sum(balance) FROM account_balances WHERE account_id IN (14, 25);
--@ session bob
SELECT post_entry('restart-b', '2025-11-14', 'Cash received before the crash',
                  '[{"acct": "1110", "amt": 100}, {"acct": "4100", "amt": -100}]');
--@ restart immediate
--@ session auditor
SELECT * FROM balance_audit ORDER BY account_id, currency;
SELECT request_key, entry_date FROM journal_entries WHERE request_key LIKE 'nov-%' OR request_key = 'restart-b' ORDER BY id;
SELECT account_id, currency, balance, postings FROM account_balances WHERE account_id IN (14, 25) ORDER BY 1;
-- The batch is posted again from the start.
--@ session alice
SELECT post_entry('nov-' || g, '2025-11-14', 'Supplier invoice ' || g,
                  jsonb_build_array(jsonb_build_object('acct', '5300', 'amt', 10 * g),
                                    jsonb_build_object('acct', '2100', 'amt', -10 * g)))
FROM generate_series(1, 3) g;
SELECT post_entry('restart-b', '2025-11-14', 'Cash received before the crash',
                  '[{"acct": "1110", "amt": 100}, {"acct": "4100", "amt": -100}]');
SELECT * FROM balance_audit ORDER BY account_id, currency;

------------------------------------------------------------------------------
-- Reports.
------------------------------------------------------------------------------

--@ session auditor
-- Trial balance, by kind and in total.
SELECT a.kind, a.code, a.name,
       sum(p.base_amount) FILTER (WHERE p.base_amount > 0) AS debit,
       -sum(p.base_amount) FILTER (WHERE p.base_amount < 0) AS credit,
       sum(p.base_amount) AS net, count(*) AS postings, GROUPING(a.kind, a.code, a.name) AS level
FROM postings p JOIN accounts a ON a.id = p.account_id
GROUP BY GROUPING SETS ((a.kind, a.code, a.name), (a.kind), ())
ORDER BY a.kind NULLS LAST, a.code NULLS FIRST;

-- The account tree with each node's total, rolled up from the leaves.
WITH RECURSIVE tree AS (
    SELECT id, code, name, parent_id, code AS path, 0 AS depth FROM accounts WHERE parent_id IS NULL
    UNION ALL
    SELECT a.id, a.code, a.name, a.parent_id, t.path || '/' || a.code, t.depth + 1
    FROM accounts a JOIN tree t ON a.parent_id = t.id
), leaf_totals AS (
    SELECT account_id, sum(base_balance) AS total FROM account_balances GROUP BY account_id
), ancestry AS (
    SELECT id AS leaf, id AS node FROM accounts
    UNION ALL
    SELECT an.leaf, a.parent_id FROM ancestry an JOIN accounts a ON a.id = an.node WHERE a.parent_id IS NOT NULL
)
SELECT repeat('  ', t.depth) || t.code || ' ' || t.name AS account, coalesce(sum(l.total), 0) AS total
FROM tree t LEFT JOIN ancestry an ON an.node = t.id LEFT JOIN leaf_totals l ON l.account_id = an.leaf
GROUP BY t.path, t.depth, t.code, t.name ORDER BY t.path;

-- The books balance: assets = liabilities + equity + (income - expenses).
SELECT sum(base_balance) FILTER (WHERE a.kind = 'asset') AS assets,
       -sum(base_balance) FILTER (WHERE a.kind = 'liability') AS liabilities,
       -sum(base_balance) FILTER (WHERE a.kind = 'equity') AS equity,
       -sum(base_balance) FILTER (WHERE a.kind IN ('income', 'expense')) AS result,
       sum(base_balance) AS must_be_zero
FROM account_balances b JOIN accounts a ON a.id = b.account_id;

-- Income and expenses by quarter, a crosstab made of FILTER clauses.
SELECT a.code, a.name,
       -sum(p.base_amount) FILTER (WHERE e.entry_date < '2025-04-01') AS q1,
       -sum(p.base_amount) FILTER (WHERE e.entry_date >= '2025-04-01' AND e.entry_date < '2025-07-01') AS q2,
       -sum(p.base_amount) FILTER (WHERE e.entry_date >= '2025-07-01' AND e.entry_date < '2025-10-01') AS q3,
       -sum(p.base_amount) FILTER (WHERE e.entry_date >= '2025-10-01') AS q4,
       -sum(p.base_amount) AS year
FROM postings p JOIN journal_entries e ON e.id = p.entry_id JOIN accounts a ON a.id = p.account_id
WHERE a.kind IN ('income', 'expense')
GROUP BY ROLLUP ((a.code, a.name)) ORDER BY a.code NULLS LAST;

-- Aged receivables on 30 November: what is still open of each invoice,
-- by days past due.
WITH open_items AS (
    SELECT i.id, i.request_key, a.code, a.currency, i.due_date,
           sum(p.amount) AS open_amount, '2025-11-30'::date - i.due_date AS days_late
    FROM journal_entries i
         JOIN postings p ON p.entry_id = i.id OR p.entry_id IN (SELECT s.id FROM journal_entries s WHERE s.settles = i.id)
         JOIN accounts a ON a.id = p.account_id
    WHERE i.request_key LIKE 'inv-%' AND a.parent_id = 6 AND i.kind = 'normal'
      AND NOT EXISTS (SELECT 1 FROM journal_entries r WHERE r.reverses = i.id)
    GROUP BY i.id, i.request_key, a.code, a.currency, i.due_date
    HAVING sum(p.amount) <> 0
)
SELECT code, currency, count(*) AS invoices,
       sum(open_amount) FILTER (WHERE days_late <= 0) AS not_due,
       sum(open_amount) FILTER (WHERE days_late BETWEEN 1 AND 30) AS d1_30,
       sum(open_amount) FILTER (WHERE days_late BETWEEN 31 AND 90) AS d31_90,
       sum(open_amount) FILTER (WHERE days_late > 90) AS over_90,
       max(days_late) AS oldest
FROM open_items GROUP BY ROLLUP ((code, currency)) ORDER BY code NULLS LAST;

-- Running balance of the bank account in October, by window functions,
-- checked against the maintained balance at the end.
SELECT e.entry_date, e.request_key, p.amount,
       sum(p.amount) OVER (ORDER BY e.entry_date, e.id ROWS UNBOUNDED PRECEDING) AS running,
       sum(p.amount) OVER (PARTITION BY date_trunc('week', e.entry_date)) AS week_total,
       rank() OVER (PARTITION BY e.entry_date ORDER BY abs(p.amount) DESC) AS rank_in_day
FROM postings p JOIN journal_entries e ON e.id = p.entry_id
WHERE p.account_id = 3
ORDER BY e.entry_date, e.id LIMIT 12;
SELECT (SELECT sum(amount) FROM postings WHERE account_id = 3) AS recomputed,
       (SELECT balance FROM account_balances WHERE account_id = 3) AS maintained,
       (SELECT last_value(r) OVER () FROM (SELECT sum(p.amount) OVER (ORDER BY p.entry_id, p.line) AS r
                                          FROM postings p WHERE p.account_id = 3) s LIMIT 1) AS by_window;

------------------------------------------------------------------------------
-- Reconciliation with the bank's statement for October.
------------------------------------------------------------------------------

--@ session main
CREATE TABLE bank_statement (line int PRIMARY KEY, booked date NOT NULL, amount numeric(18,2) NOT NULL, reference text);
-- The bank saw what the books saw, except that one payment arrived a day
-- later and one was short by a cent ...
INSERT INTO bank_statement
SELECT row_number() OVER (ORDER BY e.entry_date, e.id),
       e.entry_date + CASE WHEN e.request_key = 'pay-118' THEN 1 ELSE 0 END,
       p.amount - CASE WHEN e.request_key = 'rent-10' THEN 0.01 ELSE 0 END,
       e.request_key
FROM postings p JOIN journal_entries e ON e.id = p.entry_id
WHERE p.account_id = 3 AND e.entry_date >= '2025-10-01' AND e.entry_date < '2025-11-01'
  AND e.request_key <> 'salaries-10';
-- ... and it has lines of its own.
COPY bank_statement FROM STDIN (FORMAT csv);
901,2025-10-31,-4.20,BANK CHARGES OCT
902,2025-10-31,0.37,INTEREST
903,2025-10-27,-12100.00,
\.
SELECT count(*), sum(amount) FROM bank_statement;
SELECT coalesce(b.reference, e.request_key) AS reference, b.booked, e.entry_date, b.amount AS bank, p.amount AS books,
       CASE WHEN b.line IS NULL THEN 'only in books' WHEN e.id IS NULL THEN 'only at bank'
            WHEN b.amount <> p.amount THEN 'amount differs' ELSE 'date differs' END AS issue
FROM (SELECT * FROM postings WHERE account_id = 3) p
     JOIN journal_entries e ON e.id = p.entry_id AND e.entry_date >= '2025-10-01' AND e.entry_date < '2025-11-01'
     FULL JOIN bank_statement b ON b.reference = e.request_key
WHERE b.line IS NULL OR e.id IS NULL OR b.amount <> p.amount OR b.booked <> e.entry_date
ORDER BY 1 NULLS LAST, b.line;
SELECT booked, amount FROM bank_statement
EXCEPT
SELECT e.entry_date, p.amount FROM postings p JOIN journal_entries e ON e.id = p.entry_id WHERE p.account_id = 3
ORDER BY booked, amount;

------------------------------------------------------------------------------
-- Numbers at the edges.
------------------------------------------------------------------------------

SELECT 1 / 3::numeric AS third, 1000.0000::numeric(18,4) / 3 AS split3,
       round(1000.0000::numeric(18,4) / 3, 2) * 3 AS rejoined,
       1000 - round(1000.0000::numeric(18,4) / 3, 2) * 2 AS last_share,
       0.0061234567::numeric(18,10) * 1234567 AS yen_in_eur,
       power(1.0001::numeric, 10000) AS compounding;
--@ error 22012
SELECT sum(amount) / count(*) FILTER (WHERE amount > 1e12) FROM postings;
--@ error 22003
SELECT (99999999999999.9999::numeric(18,4) + 1)::numeric(18,4);
SELECT 99999999999999.9999::numeric(18,4) + 1 AS widened, 'NaN'::numeric > 1e300 AS nan_is_largest,
       'NaN'::numeric = 'NaN'::numeric AS nan_equals_itself, 'Infinity'::numeric > 'NaN' AS inf_below_nan;
--@ error 22003
SELECT 'Infinity'::numeric(18,4);
-- Money: rounded to cents and shown in the server's monetary locale.
SELECT 1234.565::money AS m1, 1234.575::numeric::money AS m2, '$1,000.50'::money::numeric AS back,
       (100::money / 3) AS third, 100::money / 3::money AS ratio,
       sum(base_amount)::money = sum(base_amount)::numeric(18,2)::money AS same_cents
FROM postings WHERE account_id = 25;
SELECT a.code, b.base_balance, b.base_balance::money, b.base_balance::money::numeric = round(b.base_balance, 2) AS agrees
FROM account_balances b JOIN accounts a ON a.id = b.account_id WHERE a.kind = 'expense' ORDER BY a.code;
--@ error 22003
SELECT 92233720368547758.08::money;

------------------------------------------------------------------------------
-- Year-end.
------------------------------------------------------------------------------

-- December, then the close: income and expenses are carried to retained
-- earnings, and 2025 is closed for good.
--@ session alice
SELECT post_entry('rent-12', '2025-12-01', 'Rent', '[{"acct": "5100", "amt": 2500}, {"acct": "1110", "amt": -2500}]');
SELECT post_entry('inv-dec', '2025-12-15', 'Year-end invoice',
                  '[{"acct": "1205", "amt": 1200}, {"acct": "4100", "amt": -1000}, {"acct": "2200", "amt": -200}]',
                  p_due => '2026-01-14');
--@ session main
SELECT post_entry('close-2025', '2025-12-31', 'Year-end close',
                  (SELECT jsonb_agg(l ORDER BY l ->> 'acct')
                   FROM (SELECT jsonb_build_object('acct', a.code, 'amt', -b.balance) AS l
                         FROM account_balances b JOIN accounts a ON a.id = b.account_id
                         WHERE a.kind IN ('income', 'expense') AND b.balance <> 0
                         UNION ALL
                         SELECT jsonb_build_object('acct', '3200', 'amt', sum(b.balance))
                         FROM account_balances b JOIN accounts a ON a.id = b.account_id
                         WHERE a.kind IN ('income', 'expense')) x),
                  p_kind => 'closing');
UPDATE fiscal_periods SET closed = true WHERE book = 'main' AND upper(during) <= '2026-01-01' AND NOT closed
RETURNING id, during;
SELECT a.kind, sum(b.base_balance) FROM account_balances b JOIN accounts a ON a.id = b.account_id
GROUP BY a.kind ORDER BY a.kind;
SELECT a.code, b.balance FROM account_balances b JOIN accounts a ON a.id = b.account_id
WHERE a.kind = 'equity' ORDER BY a.code;
--@ session alice
--@ error 55000
SELECT post_entry('late-2', '2025-12-31', 'Too late', '[{"acct": "5300", "amt": 1}, {"acct": "1110", "amt": -1}]');
SELECT post_entry('jan-1', '2026-01-02', 'First of the new year', '[{"acct": "5300", "amt": 1}, {"acct": "1110", "amt": -1}]');
-- The opening balances of 2026 are the closing balances of 2025.
CREATE TEMP TABLE opening_2026 AS
SELECT p.account_id, p.currency, sum(p.amount) AS balance
FROM postings p JOIN journal_entries e ON e.id = p.entry_id
WHERE e.entry_date < '2026-01-01' GROUP BY 1, 2;
SELECT a.kind, count(*) FILTER (WHERE o.balance <> 0) AS accounts, sum(o.balance) FILTER (WHERE o.currency = 'EUR') AS eur
FROM opening_2026 o JOIN accounts a ON a.id = o.account_id GROUP BY a.kind ORDER BY a.kind;
--@ session auditor
SELECT * FROM balance_audit ORDER BY account_id, currency;
SELECT kind, count(*), min(entry_date), max(entry_date) FROM journal_entries GROUP BY kind ORDER BY kind;
SELECT currency, sum(amount), sum(base_amount), count(*) FROM postings GROUP BY currency ORDER BY currency;

--@ session main
REINDEX TABLE fiscal_periods;
REINDEX TABLE exchange_rates;

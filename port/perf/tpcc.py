#!/usr/bin/env python3
"""TPC-C on two installs: the five transactions, driven by pgbench, B against A.

    port/perf/tpcc.py prepare --install A --template TDIR [--warehouses 30]
    port/perf/tpcc.py run     --a A --b B --template TDIR [--rounds 3] [--seconds 60]
                              [--clients 4] [--shared-buffers 1GB] [--no-check]
                              [--out FILE.tsv] [--label L] [--workdir DIR]

prepare  builds a data directory with install A: the nine tables filled as
         the specification's clause 4.3 describes (random strings are hex
         digits), primary keys and the two secondary indexes, VACUUM
         (FREEZE, ANALYZE), CHECKPOINT.  About 100 MB per warehouse, and
         a minute for the default 30.
run      Every run starts from a copy of the template (a clone on APFS), so
         both sides always start from the very same pages.  One server runs
         at a time.  A run: start the server, read the copy's files once so
         that they are in the kernel's cache, 10 seconds untimed, then
         --seconds timed, then four of the specification's consistency
         conditions (3.3.2.1 to 3.3.2.4) on what the run left.  The rounds
         alternate which side goes first.  Prints the median transactions
         per second, in total and per transaction type, and B/A (above 1 =
         B is faster).
         Unless --no-check, each side also runs the same 3000 transactions
         (one client, a fixed seed) from a fresh copy, and the tables they
         leave are compared: they have to be the same on both sides.

The client is A's pgbench for both sides, with one script per transaction
type, weighted 45 new-order, 43 payment, 4 order-status, 4 delivery, 4
stock-level, over prepared statements.  All decisions the specification
gives to the terminal are taken in the script (pgbench's \\set, \\if and
\\gset): the 1% of new-orders that roll back on an unknown item, the 1% of
order lines supplied by another warehouse, the 15% of payments by a
customer of another warehouse, the 60% of customers chosen by last name,
the non-uniform random customer and item numbers.  Deadlocks (two
new-orders taking the same stock rows in opposite order) are retried.

The server has its default settings except shared_buffers (1GB, a third of
the default database, so the buffer pool turns over) and max_wal_size.

This is not an audited TPC-C result: no keying or think time, so each
client sends its next transaction as soon as the last one returned and the
warehouse count does not bound the throughput; each client picks a
warehouse per transaction; no foreign keys; one-minute runs.
"""
import argparse, os, re, shutil, statistics, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from tpch import clone, need_space, pg, psql, start, stop

SYL = "(array['BAR','OUGHT','ABLE','PRI','PRES','ESE','ANTI','CALLY','ATION','EING'])"

SCHEMA = f"""
create function tpcc_last(n integer) returns text language sql immutable as
$$ select {SYL}[n / 100 + 1] || {SYL}[n / 10 % 10 + 1] || {SYL}[n % 10 + 1] $$;
"""


def rs(lo, hi):
    """SQL: a random string of lo to hi hex digits."""
    src = " || ".join(["md5(random()::text)"] * ((hi + 31) // 32))
    return f"substr({src}, 1, {lo})" if lo == hi else f"substr({src}, 1, random({lo}, {hi}))"


ZIP = "lpad(random(0, 9999)::text, 4, '0') || '11111'"
ADDRESS = f"{rs(10, 20)}, {rs(10, 20)}, {rs(10, 20)}, upper({rs(2, 2)}), {ZIP}"
# 10% of item and stock rows carry the word the new-order terminal looks for
DATA = f"case when random() < 0.1 then {rs(9, 21)} || 'ORIGINAL' || {rs(9, 21)} else {rs(26, 50)} end"

# One transaction per table: with wal_level = minimal a table filled in the
# transaction that creates it writes no WAL.  {w} is the number of warehouses.
LOAD = [
    ("item", f"""
create table item (i_id integer not null, i_im_id integer not null, i_name varchar(24) not null,
    i_price numeric(5,2) not null, i_data varchar(50) not null);
insert into item select i, random(1, 10000), {rs(14, 24)}, random(100, 10000) / 100.0, {DATA}
    from generate_series(1, 100000) i;
"""),
    ("warehouse", f"""
create table warehouse (w_id integer not null, w_ytd numeric(12,2) not null, w_tax numeric(4,4) not null,
    w_name varchar(10) not null, w_street_1 varchar(20) not null, w_street_2 varchar(20) not null,
    w_city varchar(20) not null, w_state char(2) not null, w_zip char(9) not null);
insert into warehouse select w, 300000.00, random(0, 2000) / 10000.0, {rs(6, 10)}, {ADDRESS}
    from generate_series(1, {{w}}) w;
"""),
    ("district", f"""
create table district (d_w_id integer not null, d_id integer not null, d_ytd numeric(12,2) not null,
    d_tax numeric(4,4) not null, d_next_o_id integer not null, d_name varchar(10) not null,
    d_street_1 varchar(20) not null, d_street_2 varchar(20) not null, d_city varchar(20) not null,
    d_state char(2) not null, d_zip char(9) not null);
insert into district select w, d, 30000.00, random(0, 2000) / 10000.0, 3001, {rs(6, 10)}, {ADDRESS}
    from generate_series(1, {{w}}) w, generate_series(1, 10) d order by w, d;
"""),
    ("customer", f"""
create table customer (c_w_id integer not null, c_d_id integer not null, c_id integer not null,
    c_discount numeric(4,4) not null, c_credit char(2) not null, c_last varchar(16) not null,
    c_first varchar(16) not null, c_credit_lim numeric(12,2) not null, c_balance numeric(12,2) not null,
    c_ytd_payment numeric(12,2) not null, c_payment_cnt integer not null, c_delivery_cnt integer not null,
    c_street_1 varchar(20) not null, c_street_2 varchar(20) not null, c_city varchar(20) not null,
    c_state char(2) not null, c_zip char(9) not null, c_phone char(16) not null,
    c_since timestamp not null, c_middle char(2) not null, c_data varchar(500) not null);
insert into customer select w, d, c, random(0, 5000) / 10000.0,
        case when random() < 0.1 then 'BC' else 'GC' end,
        tpcc_last(case when c <= 1000 then c - 1 else ((random(0, 255) | random(0, 999)) + 157) % 1000 end),
        {rs(8, 16)}, 50000.00, -10.00, 10.00, 1, 0, {ADDRESS},
        lpad(random(0, 99999999)::text, 8, '0') || lpad(random(0, 99999999)::text, 8, '0'),
        now(), 'OE', substr(repeat(md5(random()::text), 16), 1, random(300, 500))
    from generate_series(1, {{w}}) w, generate_series(1, 10) d, generate_series(1, 3000) c order by w, d, c;
"""),
    ("history", f"""
create table history (h_c_id integer not null, h_c_d_id integer not null, h_c_w_id integer not null,
    h_d_id integer not null, h_w_id integer not null, h_date timestamp not null,
    h_amount numeric(6,2) not null, h_data varchar(24) not null);
insert into history select c_id, c_d_id, c_w_id, c_d_id, c_w_id, now(), 10.00, {rs(12, 24)} from customer;
"""),
    ("orders", """
create table orders (o_w_id integer not null, o_d_id integer not null, o_id integer not null,
    o_c_id integer not null, o_carrier_id integer, o_ol_cnt integer not null, o_all_local integer not null,
    o_entry_d timestamp not null);
insert into orders select w, d, o, c, case when o < 2101 then random(1, 10) end, random(5, 15), 1, now()
    from (select w, d, c, row_number() over (partition by w, d order by random()) as o
          from generate_series(1, {w}) w, generate_series(1, 10) d, generate_series(1, 3000) c) s
    order by w, d, o;
"""),
    ("new_order", """
create table new_order (no_w_id integer not null, no_d_id integer not null, no_o_id integer not null);
insert into new_order select o_w_id, o_d_id, o_id from orders where o_id >= 2101 order by 1, 2, 3;
"""),
    ("order_line", f"""
create table order_line (ol_w_id integer not null, ol_d_id integer not null, ol_o_id integer not null,
    ol_number integer not null, ol_i_id integer not null, ol_delivery_d timestamp,
    ol_amount numeric(6,2) not null, ol_supply_w_id integer not null, ol_quantity integer not null,
    ol_dist_info char(24) not null);
insert into order_line select o_w_id, o_d_id, o_id, n, random(1, 100000),
        case when o_id < 2101 then o_entry_d end,
        case when o_id < 2101 then 0.00 else random(1, 999999) / 100.0 end, o_w_id, 5, {rs(24, 24)}
    from orders, generate_series(1, o_ol_cnt) n;
"""),
    ("stock", f"""
create table stock (s_w_id integer not null, s_i_id integer not null, s_quantity integer not null,
    s_ytd integer not null, s_order_cnt integer not null, s_remote_cnt integer not null,
    s_data varchar(50) not null, {", ".join(f"s_dist_{d:02d} char(24) not null" for d in range(1, 11))});
insert into stock select w, i, random(10, 100), 0, 0, 0, {DATA}, {", ".join([rs(24, 24)] * 10)}
    from generate_series(1, {{w}}) w, generate_series(1, 100000) i order by w, i;
"""),
]

INDEXES = """
alter table item add primary key (i_id);
alter table warehouse add primary key (w_id);
alter table district add primary key (d_w_id, d_id);
alter table customer add primary key (c_w_id, c_d_id, c_id);
alter table orders add primary key (o_w_id, o_d_id, o_id);
alter table new_order add primary key (no_w_id, no_d_id, no_o_id);
alter table order_line add primary key (ol_w_id, ol_d_id, ol_o_id, ol_number);
alter table stock add primary key (s_w_id, s_i_id);
create index customer_name on customer (c_w_id, c_d_id, c_last, c_first);
create unique index orders_customer on orders (o_w_id, o_d_id, o_c_id, o_id);
"""

SETTINGS = """
listen_addresses = ''
shared_buffers = {shared_buffers}
max_wal_size = 16GB
"""


def nurand(a, x, y, c):
    """pgbench: the specification's NURand(A, x, y) with the constant C."""
    return f"((random(0, {a}) | random({x}, {y})) + {c}) % ({y} - {x} + 1) + {x}"


OTHER_W = "(:w_id + random(0, :warehouses - 2)) % :warehouses + 1"

# The customer of a payment or an order-status: 60% by last name, and then
# the one in the middle of those who share it, ordered by first name.
# Every last name the scripts can ask for exists in every district.
CUSTOMER = f"""\\set by_name random(1, 100)
\\set c_id {nurand(1023, 1, 3000, 259)}
\\if :by_name <= 60
\\set name {nurand(255, 0, 999, 223)}
select count(*) as name_cnt from customer
 where c_w_id = :c_w_id and c_d_id = :c_d_id and c_last = tpcc_last(:name) \\gset
\\set name_off (:name_cnt - 1) / 2
select c_id from customer
 where c_w_id = :c_w_id and c_d_id = :c_d_id and c_last = tpcc_last(:name)
 order by c_first limit 1 offset :name_off \\gset
\\endif
"""


def new_order():
    s = f"""\\set w_id random(1, :warehouses)
\\set d_id random(1, 10)
\\set c_id {nurand(1023, 1, 3000, 259)}
\\set ol_cnt random(5, 15)
\\set rbk random(1, 100)
\\set rolled 0
\\set remote 0
"""
    for i in range(1, 16):
        s += f"""\\set i_id{i} {nurand(8191, 1, 100000, 7911)}
\\set rem{i} case when random(1, 100) = 1 then 1 else 0 end
\\set sw{i} case when :rem{i} = 1 then {OTHER_W} else :w_id end
\\set qty{i} random(1, 10)
\\set remote :remote + case when :ol_cnt >= {i} then :rem{i} else 0 end
"""
    dist = " ".join(f"when {d} then s_dist_{d:02d}" for d in range(1, 11))
    s += """\\set all_local case when :remote = 0 then 1 else 0 end
begin;
select c_discount, c_last, c_credit, w_tax from customer, warehouse
 where w_id = :w_id and c_w_id = w_id and c_d_id = :d_id and c_id = :c_id;
update district set d_next_o_id = d_next_o_id + 1 where d_w_id = :w_id and d_id = :d_id
 returning d_next_o_id - 1 as o_id, d_tax \\gset
insert into orders (o_w_id, o_d_id, o_id, o_c_id, o_carrier_id, o_ol_cnt, o_all_local, o_entry_d)
 values (:w_id, :d_id, :o_id, :c_id, null, :ol_cnt, :all_local, now());
insert into new_order (no_w_id, no_d_id, no_o_id) values (:w_id, :d_id, :o_id);
"""
    for i in range(1, 16):
        s += f"""\\if :ol_cnt >= {i}
\\if :rbk = 1 and :ol_cnt = {i}
select i_price, i_name, i_data from item where i_id = 0;
\\set rolled 1
\\else
select i_price, i_name, i_data from item where i_id = :i_id{i} \\gset
select s_quantity, s_data, case :d_id::integer {dist} end as s_dist from stock
 where s_w_id = :sw{i} and s_i_id = :i_id{i} for update \\gset
\\set s_new case when :s_quantity >= :qty{i} + 10 then :s_quantity - :qty{i} else :s_quantity - :qty{i} + 91 end
update stock set s_quantity = :s_new, s_ytd = s_ytd + :qty{i}, s_order_cnt = s_order_cnt + 1,
 s_remote_cnt = s_remote_cnt + :rem{i} where s_w_id = :sw{i} and s_i_id = :i_id{i};
insert into order_line (ol_w_id, ol_d_id, ol_o_id, ol_number, ol_i_id, ol_delivery_d, ol_amount,
 ol_supply_w_id, ol_quantity, ol_dist_info)
 values (:w_id, :d_id, :o_id, {i}, :i_id{i}, null, :qty{i} * :i_price::numeric, :sw{i}, :qty{i}, :s_dist);
\\endif
\\endif
"""
    return s + "\\if :rolled = 1\nrollback;\n\\else\ncommit;\n\\endif\n"


PAYMENT = f"""\\set w_id random(1, :warehouses)
\\set d_id random(1, 10)
\\set x random(1, 100)
\\set c_d_id case when :x <= 85 then :d_id else random(1, 10) end
\\set c_w_id case when :x <= 85 then :w_id else {OTHER_W} end
\\set h_amount random(100, 500000) / 100.0
begin;
update warehouse set w_ytd = w_ytd + :h_amount where w_id = :w_id;
select w_name, w_street_1, w_street_2, w_city, w_state, w_zip from warehouse where w_id = :w_id \\gset
update district set d_ytd = d_ytd + :h_amount where d_w_id = :w_id and d_id = :d_id;
select d_name, d_street_1, d_street_2, d_city, d_state, d_zip from district
 where d_w_id = :w_id and d_id = :d_id \\gset
{CUSTOMER}select c_first, c_middle, c_last, c_street_1, c_street_2, c_city, c_state, c_zip, c_phone, c_since,
 c_credit, c_credit_lim, c_discount, c_balance from customer
 where c_w_id = :c_w_id and c_d_id = :c_d_id and c_id = :c_id for update;
update customer set c_balance = c_balance - :h_amount, c_ytd_payment = c_ytd_payment + :h_amount,
 c_payment_cnt = c_payment_cnt + 1,
 c_data = case when c_credit = 'BC' then left(c_id::text || ' ' || c_d_id::text || ' ' || c_w_id::text || ' '
  || :d_id::text || ' ' || :w_id::text || ' ' || :h_amount::text || ' ' || c_data, 500) else c_data end
 where c_w_id = :c_w_id and c_d_id = :c_d_id and c_id = :c_id;
insert into history (h_c_id, h_c_d_id, h_c_w_id, h_d_id, h_w_id, h_date, h_amount, h_data)
 values (:c_id, :c_d_id, :c_w_id, :d_id, :w_id, now(), :h_amount, :w_name::text || '    ' || :d_name::text);
commit;
"""

ORDER_STATUS = f"""\\set c_w_id random(1, :warehouses)
\\set c_d_id random(1, 10)
begin;
{CUSTOMER}select c_balance, c_first, c_middle, c_last from customer
 where c_w_id = :c_w_id and c_d_id = :c_d_id and c_id = :c_id;
select o_id, o_entry_d, o_carrier_id from orders
 where o_w_id = :c_w_id and o_d_id = :c_d_id and o_c_id = :c_id order by o_id desc limit 1 \\gset
select ol_i_id, ol_supply_w_id, ol_quantity, ol_amount, ol_delivery_d from order_line
 where ol_w_id = :c_w_id and ol_d_id = :c_d_id and ol_o_id = :o_id;
commit;
"""


def delivery():
    s = "\\set w_id random(1, :warehouses)\n\\set carrier random(1, 10)\nbegin;\n"
    for d in range(1, 11):
        # a district without an undelivered order is skipped, as the specification allows
        s += f"""\\set d_id {d}
\\set no_o_id -1
delete from new_order where no_w_id = :w_id and no_d_id = :d_id and no_o_id =
 (select no_o_id from new_order where no_w_id = :w_id and no_d_id = :d_id order by no_o_id limit 1)
 returning no_o_id \\aset
\\if :no_o_id > 0
select o_c_id from orders where o_w_id = :w_id and o_d_id = :d_id and o_id = :no_o_id \\gset
update orders set o_carrier_id = :carrier where o_w_id = :w_id and o_d_id = :d_id and o_id = :no_o_id;
update order_line set ol_delivery_d = now() where ol_w_id = :w_id and ol_d_id = :d_id and ol_o_id = :no_o_id;
select sum(ol_amount) as ol_total from order_line
 where ol_w_id = :w_id and ol_d_id = :d_id and ol_o_id = :no_o_id \\gset
update customer set c_balance = c_balance + :ol_total, c_delivery_cnt = c_delivery_cnt + 1
 where c_w_id = :w_id and c_d_id = :d_id and c_id = :o_c_id;
\\endif
"""
    return s + "commit;\n"


STOCK_LEVEL = """\\set w_id random(1, :warehouses)
\\set d_id random(1, 10)
\\set threshold random(10, 20)
select d_next_o_id from district where d_w_id = :w_id and d_id = :d_id \\gset
select count(distinct s_i_id) from order_line, stock
 where ol_w_id = :w_id and ol_d_id = :d_id and ol_o_id < :d_next_o_id and ol_o_id >= :d_next_o_id - 20
 and s_w_id = :w_id and s_i_id = ol_i_id and s_quantity < :threshold;
"""

# name, weight, script
MIX = [("new-order", 45, new_order()), ("payment", 43, PAYMENT), ("order-status", 4, ORDER_STATUS),
       ("delivery", 4, delivery()), ("stock-level", 4, STOCK_LEVEL)]

# Consistency conditions 1 to 4 of the specification, each the number of violations.
CONSISTENT = """
select (select count(*) from warehouse where w_ytd <> (select sum(d_ytd) from district where d_w_id = w_id)),
 (select count(*) from district where d_next_o_id - 1 is distinct from
   (select max(o_id) from orders where o_w_id = d_w_id and o_d_id = d_id)
  or d_next_o_id - 1 is distinct from
   (select max(no_o_id) from new_order where no_w_id = d_w_id and no_d_id = d_id)),
 (select count(*) from (select 1 from new_order group by no_w_id, no_d_id
   having max(no_o_id) - min(no_o_id) + 1 <> count(*)) s),
 (select sum(o_ol_cnt) from orders) - (select count(*) from order_line);
"""

# What the tables hold, without the columns that carry the time of the run.
STATE = """
select 'warehouse', count(*), sum(hashtextextended(t::text, 0)) from warehouse t
union all select 'district', count(*), sum(hashtextextended(t::text, 0)) from district t
union all select 'customer', count(*), sum(hashtextextended(t::text, 0)) from customer t
union all select 'stock', count(*), sum(hashtextextended(t::text, 0)) from stock t
union all select 'new_order', count(*), sum(hashtextextended(t::text, 0)) from new_order t
union all select 'history', count(*), sum(hashtextextended(
    row(h_c_id, h_c_d_id, h_c_w_id, h_d_id, h_w_id, h_amount, h_data)::text, 0)) from history
union all select 'orders', count(*), sum(hashtextextended(
    row(o_w_id, o_d_id, o_id, o_c_id, o_carrier_id, o_ol_cnt, o_all_local)::text, 0)) from orders
union all select 'order_line', count(*), sum(hashtextextended(
    row(ol_w_id, ol_d_id, ol_o_id, ol_number, ol_i_id, ol_delivery_d is null, ol_amount, ol_supply_w_id,
        ol_quantity, ol_dist_info)::text, 0)) from order_line;
"""


def prepare(args):
    data = os.path.abspath(args.template)
    if os.path.exists(data):
        sys.exit(f"{data} exists: remove it to prepare again")
    if args.warehouses < 2:
        sys.exit("at least 2 warehouses: some transactions involve a second one")
    need_space(data, 0.15 * args.warehouses + 1, "the template data directory")
    sock = tempfile.mkdtemp(prefix="rstc.", dir="/tmp")
    pg(args.install, "initdb", "-D", data, "--auth", "trust", "--no-sync", "--no-instructions",
       "--encoding=UTF8", "--locale=C", check=True, stdout=subprocess.DEVNULL)
    conf = ("listen_addresses = ''\nshared_buffers = 2GB\nwork_mem = 256MB\nmaintenance_work_mem = 1GB\n"
            "fsync = off\nwal_level = minimal\nmax_wal_senders = 0\nmax_wal_size = 8GB\nautovacuum = off\n"
            "max_parallel_workers_per_gather = 0\n")
    start(args.install, data, sock, 55474, conf)
    try:
        psql(args.install, sock, 55474, "-c", SCHEMA, check=True)
        for n, (t, sql) in enumerate(LOAD):
            t0 = time.time()
            psql(args.install, sock, 55474, "-c",
                 f"begin; select setseed(0.{n + 1}); {sql.format(w=args.warehouses)} commit;",
                 check=True, stdout=subprocess.DEVNULL)
            print(f"load {t:10s} {time.time() - t0:7.1f} s", flush=True)
        t0 = time.time()
        psql(args.install, sock, 55474, "-c", INDEXES, check=True)
        print(f"indexes         {time.time() - t0:7.1f} s", flush=True)
        t0 = time.time()
        psql(args.install, sock, 55474, "-c", "VACUUM (FREEZE, ANALYZE)", check=True)
        psql(args.install, sock, 55474, "-c", "CHECKPOINT", check=True)
        print(f"vacuum analyze  {time.time() - t0:7.1f} s", flush=True)
        size = psql(args.install, sock, 55474, "-A", "-t", "-c",
                    "SELECT pg_size_pretty(pg_database_size('postgres')), pg_database_size('postgres')",
                    check=True, stdout=subprocess.PIPE).stdout.decode().strip()
        print("database size", size)
        with open(os.path.join(data, "tpcc-size"), "w") as f:
            f.write(size + "\n")
    finally:
        stop(args.install, data)
        shutil.rmtree(sock, ignore_errors=True)
    os.remove(os.path.join(data, "postgresql.auto.conf"))
    with open(os.path.join(data, "tpcc-warehouses"), "w") as f:
        f.write(f"{args.warehouses}\n")


def read_files(data):
    """Bring a data directory's relation files into the kernel's cache."""
    for root, _, files in os.walk(os.path.join(data, "base")):
        for name in files:
            with open(os.path.join(root, name), "rb") as f:
                while f.read(1 << 24):
                    pass


def pgbench(prefix, sock, port, scripts, warehouses, *opts):
    cmd = ["-h", sock, "-p", str(port), "-n", "-M", "prepared", "-D", f"warehouses={warehouses}",
           "--max-tries=10", *opts]
    for path, weight in scripts:
        cmd += ["-f", f"{path}@{weight}"]
    p = pg(prefix, "pgbench", *cmd, "postgres", stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    out = p.stdout.decode()
    if p.returncode != 0 or "tps = " not in out:
        sys.exit(f"pgbench failed:\n{p.stderr.decode()[-3000:]}\n{out[-2000:]}")
    return out


def run(args):
    warehouses = int(open(os.path.join(args.template, "tpcc-warehouses")).read())
    work = tempfile.mkdtemp(prefix="rstc.", dir=args.workdir)
    socks = tempfile.mkdtemp(prefix="rstc.", dir="/tmp")  # a socket's path must be short
    prefix = {"a": args.a, "b": args.b}
    port = {"a": 55475, "b": 55476}
    conf = SETTINGS.format(shared_buffers=args.shared_buffers)
    scripts = []
    for name, weight, text in MIX:
        path = os.path.join(socks, name + ".sql")
        with open(path, "w") as f:
            f.write(text)
        scripts.append((path, weight))
    names = ["all"] + [name for name, _, _ in MIX]
    tps = {(s, n): [] for s in "ab" for n in names}
    failed = {"a": 0, "b": 0}
    violations = {"a": 0, "b": 0}
    state = {}

    def with_server(s, body):
        data = f"{work}/{s}"
        clone(os.path.abspath(args.template), data)
        os.makedirs(f"{socks}/{s}", exist_ok=True)
        try:
            start(prefix[s], data, f"{socks}/{s}", port[s], conf)
            read_files(data)
            return body(f"{socks}/{s}", port[s])
        finally:
            # the copy is thrown away: no need for a shutdown checkpoint
            if os.path.exists(os.path.join(data, "postmaster.pid")):
                pg(prefix[s], "pg_ctl", "-D", data, "-w", "-m", "immediate", "stop", stdout=subprocess.DEVNULL)
            shutil.rmtree(data, ignore_errors=True)

    def query(s, sock, p, sql):
        return psql(prefix[s], sock, p, "-A", "-t", "-c", sql, check=True, stdout=subprocess.PIPE).stdout.decode()

    def timed(s):
        def body(sock, p):
            c = ["-c", str(args.clients), "-j", str(args.clients)]
            pgbench(args.a, sock, p, scripts, warehouses, *c, "-T", "10")
            out = pgbench(args.a, sock, p, scripts, warehouses, *c, "-T", str(args.seconds))
            tps[s, "all"].append(float(re.search(r"^tps = ([\d.]+)", out, re.M).group(1)))
            per = re.findall(r"^ - number of transactions actually processed: \d+ \(tps = ([\d.]+)\)", out, re.M)
            if len(per) != len(MIX):
                sys.exit(f"pgbench's report is not the one expected:\n{out}")
            for (name, _, _), v in zip(MIX, per):
                tps[s, name].append(float(v))
            failed[s] += int(re.search(r"^number of failed transactions: (\d+)", out, re.M).group(1))
            bad = query(s, sock, p, CONSISTENT).strip()
            if bad != "0|0|0|0":
                violations[s] += 1
                print(f"side {s}: consistency conditions violated: {bad}", file=sys.stderr)
            print(f"{s} {tps[s, 'all'][-1]:9.1f} tps", file=sys.stderr, flush=True)
        with_server(s, body)

    def seeded(s):
        def body(sock, p):
            pgbench(args.a, sock, p, scripts, warehouses, "-c", "1", "-t", "3000", "--random-seed=20261214")
            state[s] = query(s, sock, p, STATE) + query(s, sock, p, CONSISTENT)
        with_server(s, body)

    try:
        for r in range(args.rounds):
            for s in ("ab" if r % 2 == 0 else "ba"):
                timed(s)
            print(f"round {r + 1} done", file=sys.stderr, flush=True)
        if args.check:
            for s in "ab":
                seeded(s)
    finally:
        shutil.rmtree(work, ignore_errors=True)
        shutil.rmtree(socks, ignore_errors=True)

    size = open(os.path.join(args.template, "tpcc-size")).read().split("|")[0]
    print(f"# TPC-C, {warehouses} warehouses, database {size}, shared_buffers {args.shared_buffers}, "
          f"{args.clients} clients without think time, {args.rounds} rounds of {args.seconds} s")
    print(f"{'transactions per second':24s} {'A':>9s} {'B':>9s} {'B/A':>7s}")
    med = {k: statistics.median(v) for k, v in tps.items()}
    for n in names:
        print(f"{n:24s} {med['a', n]:9.1f} {med['b', n]:9.1f} {med['b', n] / med['a', n]:7.4f}")
    a, b = med["a", "new-order"] * 60, med["b", "new-order"] * 60
    print(f"new-order transactions per minute: A {a:.0f}, B {b:.0f}, B/A {b / a:.4f}")
    print(f"transactions that failed after 10 tries: A {failed['a']}, B {failed['b']}; "
          f"runs that broke a consistency condition: A {violations['a']}, B {violations['b']}")
    if args.check:
        same = state["a"] == state["b"]
        print("the same 3000 transactions leave " + ("the same tables on both sides" if same else "DIFFERENT tables"))
        if not same:
            print(f"A:\n{state['a']}B:\n{state['b']}")
    if args.out:
        with open(args.out, "w") as f:
            f.write(f"# {args.label or ''} warehouses={warehouses} shared_buffers={args.shared_buffers} "
                    f"clients={args.clients} seconds={args.seconds}\n")
            f.write("transaction\ta_tps\tb_tps\tb_over_a\ta_runs\tb_runs\n")
            for n in names:
                f.write(f"{n}\t{med['a', n]:.2f}\t{med['b', n]:.2f}\t{med['b', n] / med['a', n]:.4f}\t"
                        f"{','.join('%.2f' % x for x in tps['a', n])}\t{','.join('%.2f' % x for x in tps['b', n])}\n")


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("prepare")
    p.add_argument("--install", required=True)
    p.add_argument("--template", required=True)
    p.add_argument("--warehouses", type=int, default=30)
    r = sub.add_parser("run")
    r.add_argument("--a", required=True)
    r.add_argument("--b", required=True)
    r.add_argument("--template", required=True)
    r.add_argument("--rounds", type=int, default=3)
    r.add_argument("--seconds", type=int, default=60)
    r.add_argument("--clients", type=int, default=4)
    r.add_argument("--shared-buffers", default="1GB")
    r.add_argument("--no-check", dest="check", action="store_false", help="skip the seeded run and its comparison")
    r.add_argument("--out")
    r.add_argument("--label")
    r.add_argument("--workdir", default="/tmp", help="where the copies live; same volume as the template")
    args = ap.parse_args()
    {"prepare": prepare, "run": run}[args.cmd](args)


if __name__ == "__main__":
    main()
